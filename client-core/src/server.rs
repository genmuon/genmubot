//! The local server this app starts and keeps alive. Only that child is ever trusted: its own
//! stdout says when it is ready (after an exclusive bind), and EOF on its stdin stops it.
//! Nothing here touches a process the app did not spawn.
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const READY: &[u8] = b"GENMUBOT_DESKTOP_READY\n";
const PORT_IN_USE: &[u8] = b"GENMUBOT_DESKTOP_PORT_IN_USE\n";
const DATA_IN_USE: &[u8] = b"GENMUBOT_DESKTOP_DATA_IN_USE\n";
/// Still busy before it can be ready, e.g. moving the space to another disk; the limit starts over.
const WAIT: &[u8] = b"GENMUBOT_DESKTOP_WAIT\n";
const RESTARTS: u32 = 5;
/// A child that stayed up this long did not crash on start: its exit starts a new count.
const STABLE: Duration = Duration::from_secs(60);

fn crashes(previous: u32, lived: Duration) -> u32 {
    if lived >= STABLE {
        1
    } else {
        previous + 1
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Starting,
    Ready(u32),
    Failed(String),
    Maintenance(String),
}

pub struct Server {
    state: Arc<Mutex<State>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    quitting: Arc<Mutex<bool>>,
    generation: Arc<AtomicU32>,
    requested_restart: Arc<AtomicBool>,
    /// A hot-updated backend to run instead of the one beside the app, and the one that was
    /// tried and did not start.
    hot: Arc<Mutex<Hot>>,
    /// Handed to the backend at start; it gives the desktop session only to requests with it.
    pub(crate) launch: String,
    /// Optional in-process transport answering requests instead of a spawned local server child.
    transport: Option<Arc<dyn crate::transport::TransportBackend>>,
}

/// Next to the app when installed (bin/ keeps it apart from Genmubot.exe on a case-blind
/// disk); in a checkout, prefer the matching build profile (`debug` or `release`) and fall back
/// to the other if only it was built. GENMUBOT_SERVER points anywhere else.
pub fn executable() -> PathBuf {
    if let Some(path) = std::env::var_os("GENMUBOT_SERVER") {
        return path.into();
    }
    bundled_executable().unwrap_or_else(|| {
        workspace_executable(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../target"),
            cfg!(debug_assertions),
        )
    })
}

fn workspace_executable(target_dir: &Path, debug_build: bool) -> PathBuf {
    let (preferred, fallback) = if debug_build {
        ("debug", "release")
    } else {
        ("release", "debug")
    };
    let primary = target_dir.join(preferred).join(executable_name());
    if primary.is_file() {
        return primary;
    }
    let alt = target_dir.join(fallback).join(executable_name());
    if alt.is_file() {
        return alt;
    }
    primary
}

/// Installed Rune previews use the backend beside the app even if a developer override is set.
pub fn bundled_executable() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.join("bin").join(executable_name());
    path.is_file().then_some(path)
}

#[cfg(target_os = "macos")]
fn desktop_process_token() -> Option<[u8; 32]> {
    extern "C" {
        static mach_task_self_: u32;
        fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
    }
    const TASK_AUDIT_TOKEN: u32 = 15;
    let mut words = [0u32; 8];
    let mut count = words.len() as u32;
    // The kernel token includes the desktop's PID and process generation.
    // SAFETY: `words` is an 8-word buffer, the size of audit_token_t, and `count` tells the
    // kernel that capacity in natural_t units; both are live locals for the call.
    let result = unsafe {
        task_info(
            mach_task_self_,
            TASK_AUDIT_TOKEN,
            words.as_mut_ptr().cast(),
            &mut count,
        )
    };
    (result == 0 && count as usize == words.len()).then(|| {
        let mut token = [0u8; 32];
        for (bytes, word) in token.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            bytes.copy_from_slice(&word.to_ne_bytes());
        }
        token
    })
}

#[cfg(target_os = "macos")]
fn bind_desktop_process(command: &mut Command, selected: Option<&Path>) {
    command
        .env_remove("GENMUBOT_DESKTOP_PROCESS")
        .env_remove("GENMUBOT_DESKTOP_BACKEND");
    if let Some((file, token)) = selected
        .and_then(|file| file.canonicalize().ok())
        .zip(desktop_process_token())
    {
        command.env("GENMUBOT_DESKTOP_BACKEND", file).env(
            "GENMUBOT_DESKTOP_PROCESS",
            token
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        );
    }
}

fn executable_name() -> &'static str {
    if cfg!(windows) {
        "genmubot.exe"
    } else {
        "genmubot"
    }
}

#[derive(Default)]
struct Hot {
    run: Option<PathBuf>,
    refused: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Startup {
    Wait,
    Ready,
    PortInUse,
    DataInUse,
    Failed,
}

/// Read one bounded line from the managed child's stdout. Nothing from the port grants readiness.
/// The hot update that could not run is given up; the next start is the bundled backend.
fn refuse(hot: &Mutex<Hot>, requested_restart: &AtomicBool, refused: PathBuf) {
    requested_restart.store(false, Ordering::SeqCst);
    let mut hot = hot.lock().unwrap();
    if hot.run.as_ref() == Some(&refused) {
        hot.run = None;
    }
    hot.refused = Some(refused);
}

fn wait_ready(out: &mut impl BufRead) -> Startup {
    let mut line = Vec::new();
    if out.take(64).read_until(b'\n', &mut line).is_err() {
        return Startup::Failed;
    }
    match line.as_slice() {
        WAIT => Startup::Wait,
        READY => Startup::Ready,
        PORT_IN_USE => Startup::PortInUse,
        DATA_IN_USE => Startup::DataInUse,
        _ => Startup::Failed,
    }
}

impl Server {
    pub fn start(exe: PathBuf, port: u16, home: PathBuf, log: PathBuf, failed: String) -> Self {
        Self::start_with_local_chat_home(exe, port, home, log, failed, None, None)
    }

    /// The optional path is for owner-initiated local chat import. App data and CLI execution
    /// still use the separate managed home. `hot` is a verified hot-updated backend to run
    /// instead of `exe`; one that does not start is dropped and `exe` runs again.
    pub fn start_with_local_chat_home(
        exe: PathBuf,
        port: u16,
        home: PathBuf,
        log: PathBuf,
        failed: String,
        local_chat_home: Option<PathBuf>,
        hot: Option<PathBuf>,
    ) -> Self {
        if port == 0 || !home.is_absolute() || !home.is_dir() {
            return Self::failed(
                "A valid explicit home directory and nonzero port are required".into(),
            );
        }
        let server = Self {
            state: Arc::new(Mutex::new(State::Starting)),
            stdin: Arc::default(),
            child: Arc::default(),
            quitting: Arc::default(),
            generation: Arc::default(),
            requested_restart: Arc::default(),
            hot: Arc::new(Mutex::new(Hot {
                run: hot,
                refused: None,
            })),
            launch: uuid::Uuid::new_v4().simple().to_string(),
            transport: None,
        };
        let hot = server.hot.clone();
        let launch = server.launch.clone();
        let generation = server.generation.clone();
        let requested_restart = server.requested_restart.clone();
        let (state, stdin, child, quitting) = (
            server.state.clone(),
            server.stdin.clone(),
            server.child.clone(),
            server.quitting.clone(),
        );
        thread::spawn(move || {
            let failed = format!("{failed} {}", log.display());
            let mut restarts = 0;
            loop {
                // Quit must either stop this child or prevent it from being started.
                let shutdown = quitting.lock().unwrap();
                if *shutdown {
                    return;
                }
                let running = hot.lock().unwrap().run.clone();
                let spawned = fs::create_dir_all(log.parent().unwrap_or(&home))
                    .and_then(|_| OpenOptions::new().create(true).append(true).open(&log))
                    .and_then(|log| {
                        let mut command = Command::new(running.as_ref().unwrap_or(&exe));
                        command
                            .arg("--desktop")
                            .env("GENMUBOT_PORT", port.to_string())
                            .env("GENMUBOT_DESKTOP_TOKEN", &launch)
                            // What ships beside the backend stays in the app when the backend
                            // itself runs from a hot update.
                            .env("GENMUBOT_BUNDLE_BIN", exe.parent().unwrap_or(&home))
                            // Set only this child's environment. The caller's explicit home is
                            // also used on Unix, so an isolated trial cannot open the real data.
                            .env("HOME", &home)
                            .env("USERPROFILE", &home)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .stderr(log);
                        #[cfg(target_os = "macos")]
                        bind_desktop_process(&mut command, running.as_deref());
                        if let Some(source) = &local_chat_home {
                            command.env("GENMUBOT_LOCAL_CHATS_HOME", source);
                        }
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            command.creation_flags(0x0800_0000);
                            // CREATE_NO_WINDOW
                        }
                        command.spawn()
                    });
                let mut spawned = match spawned {
                    Ok(c) => c,
                    Err(error) => {
                        drop(shutdown);
                        // A hot update the system will not run at all gives way like one that
                        // starts and fails.
                        if let Some(refused) = running {
                            refuse(&hot, &requested_restart, refused);
                            restarts = 0;
                            continue;
                        }
                        *state.lock().unwrap() = State::Failed(format!("{failed}\n{error}"));
                        if !wait_for_retry(&quitting, &requested_restart, &state) {
                            return;
                        }
                        restarts = 0;
                        continue;
                    }
                };
                let out = spawned.stdout.take().unwrap();
                *stdin.lock().unwrap() = spawned.stdin.take();
                *child.lock().unwrap() = Some(spawned);
                drop(shutdown);
                // The read blocks, so the limit runs beside it. Before it says ready the child may
                // wait on the network and a login shell (up to 22 s between them) and copy the
                // databases ahead of an upgrade.
                // Known limit: a fixed two minutes; have the child report progress if a larger copy
                // shows up.
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let mut out = BufReader::new(out);
                    let mut startup = wait_ready(&mut out);
                    while startup == Startup::Wait && tx.send(Startup::Wait).is_ok() {
                        startup = wait_ready(&mut out);
                    }
                    let _ = tx.send(startup);
                    // Keep the pipe open and empty, so a later print never fails in the child.
                    let _ = std::io::copy(&mut out, &mut std::io::sink());
                });
                let startup = loop {
                    match rx.recv_timeout(Duration::from_secs(120)) {
                        Ok(Startup::Wait) => continue,
                        Ok(startup) => break startup,
                        Err(_) => break Startup::Failed,
                    }
                };
                let ready_at = Instant::now();
                if startup == Startup::Ready {
                    *state.lock().unwrap() =
                        State::Ready(generation.fetch_add(1, Ordering::SeqCst));
                } else {
                    stop(&stdin, &child);
                }
                // Wait for it to end, polling so stop() can take the child from the other side.
                loop {
                    let ended = match child.lock().unwrap().as_mut() {
                        Some(c) => !matches!(c.try_wait(), Ok(None)),
                        None => true,
                    };
                    if ended {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                *state.lock().unwrap() = State::Starting;
                child.lock().unwrap().take();
                stdin.lock().unwrap().take();
                if *quitting.lock().unwrap() {
                    return;
                }
                // Asked for while starting too: the stop it sent is why that start failed.
                if requested_restart.swap(false, Ordering::SeqCst) {
                    restarts = 0;
                    continue;
                }
                if startup == Startup::Ready {
                    restarts = crashes(restarts, ready_at.elapsed());
                    if restarts <= RESTARTS {
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                }
                // A hot update that cannot start or keeps crashing gives way to the backend
                // that came with the app.
                if let Some(refused) = running {
                    refuse(&hot, &requested_restart, refused);
                    restarts = 0;
                    continue;
                }
                let message = match startup {
                    Startup::PortInUse => crate::i18n::t(
                        "端口 {0} 已被占用，Genmubot 无法启动自己的服务。请退出占用它的程序（可能是另一个正在运行的 Genmubot），再点重试。",
                        &[&port.to_string()],
                    ),
                    Startup::DataInUse => crate::i18n::t(
                        "另一个 Genmubot 正在使用这份数据。请先退出它，再点重试。",
                        &[],
                    ),
                    _ => failed.clone(),
                };
                *state.lock().unwrap() = State::Failed(message);
                if !wait_for_retry(&quitting, &requested_restart, &state) {
                    return;
                }
                restarts = 0;
            }
        });
        server
    }

    /// Nothing to start: the window says why.
    pub fn failed(message: String) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::Failed(message))),
            stdin: Arc::default(),
            child: Arc::default(),
            quitting: Arc::default(),
            generation: Arc::default(),
            requested_restart: Arc::default(),
            hot: Arc::default(),
            launch: String::new(),
            transport: None,
        }
    }

    /// Ready at once; requests route through `transport` instead of a spawned local backend.
    pub fn with_transport(transport: Arc<dyn crate::transport::TransportBackend>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::Ready(0))),
            stdin: Arc::default(),
            child: Arc::default(),
            quitting: Arc::default(),
            generation: Arc::new(AtomicU32::new(1)),
            requested_restart: Arc::default(),
            hot: Arc::default(),
            launch: String::new(),
            transport: Some(transport),
        }
    }

    pub(crate) fn transport(&self) -> Option<&Arc<dyn crate::transport::TransportBackend>> {
        self.transport.as_ref()
    }

    pub fn state(&self) -> State {
        if let Some(transport) = &self.transport {
            if *self.quitting.lock().unwrap() {
                return State::Starting;
            }
            if let Some(message) = transport.maintenance_block() {
                return State::Maintenance(message);
            }
            let mut state = self.state.lock().unwrap();
            self.sync_transport_session(transport.as_ref(), &mut state);
            return state.clone();
        }
        let state = self.state.lock().unwrap();
        if matches!(*state, State::Ready(_))
            && (*self.quitting.lock().unwrap()
                || !matches!(
                    self.child.lock().unwrap().as_mut().map(Child::try_wait),
                    Some(Ok(None))
                ))
        {
            State::Starting
        } else {
            state.clone()
        }
    }

    fn sync_transport_session(
        &self,
        transport: &dyn crate::transport::TransportBackend,
        state: &mut State,
    ) {
        if transport.take_session_change() {
            self.next_session(state);
        }
    }

    fn next_session(&self, state: &mut State) -> u32 {
        let session = self.generation.fetch_add(1, Ordering::SeqCst);
        *state = State::Ready(session);
        session
    }

    /// A newly selected primary/account must invalidate every Api clone and UI receipt.
    #[cfg(any(test, feature = "test-support"))]
    pub fn advance_session(&self) -> Option<u32> {
        self.advance_session_from(None)
    }

    pub(crate) fn advance_session_from(&self, expected: Option<u32>) -> Option<u32> {
        let mut state = self.state.lock().unwrap();
        if let Some(transport) = &self.transport {
            self.sync_transport_session(transport.as_ref(), &mut state);
        }
        match *state {
            State::Ready(session) if expected.is_none_or(|expected| expected == session) => {
                Some(self.next_session(&mut state))
            }
            _ => None,
        }
    }

    /// A phone came back from the background, where its tunnel may have died without closing.
    pub fn resume(&self) {
        if let Some(transport) = &self.transport {
            transport.resume();
        }
    }

    pub fn resume_pending(&self) -> bool {
        if let Some(transport) = &self.transport {
            return transport.resume_pending();
        }
        false
    }

    /// The worker is ready to start a fresh round of reads.
    pub fn finish_resume(&self) -> bool {
        if let Some(transport) = &self.transport {
            let resumed = transport.finish_resume();
            if resumed && transport.maintenance_block().is_some() {
                self.restart();
            }
            return resumed;
        }
        false
    }

    /// Explicit local-primary activation reuses the owned child's existing restart lifecycle.
    /// A backend that failed to start is started again; one with nothing to start stays failed.
    pub fn restart(&self) {
        if let Some(transport) = &self.transport {
            let mut state = self.state.lock().unwrap();
            transport.take_session_change();
            self.next_session(&mut state);
            transport.clear_maintenance_block();
            return;
        }
        // `failed()` has no child and nothing watching for a restart.
        if self.launch.is_empty() {
            return;
        }
        self.requested_restart.store(true, Ordering::SeqCst);
        *self.state.lock().unwrap() = State::Starting;
        stop(&self.stdin, &self.child);
    }

    /// Runs this verified backend from now on. Call it while nothing runs: the restart ends
    /// the session like any other.
    pub fn swap(&self, exe: PathBuf) {
        self.hot.lock().unwrap().run = Some(exe);
        self.restart();
    }

    /// The hot update that was tried and given up on, once.
    pub fn take_refused(&self) -> Option<PathBuf> {
        self.hot.lock().unwrap().refused.take()
    }

    /// Asks the child to stop and gives it five seconds before killing it.
    pub fn quit(&self) {
        *self.quitting.lock().unwrap() = true;
        if let Some(transport) = &self.transport {
            transport.stop();
        }
        stop(&self.stdin, &self.child);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.quit();
    }
}

/// The backend failed to start and nothing is running. Waits for `restart` (the window's
/// Retry) to ask again; false when the app quits instead.
fn wait_for_retry(
    quitting: &Mutex<bool>,
    requested_restart: &AtomicBool,
    state: &Mutex<State>,
) -> bool {
    loop {
        if *quitting.lock().unwrap() {
            return false;
        }
        if requested_restart.swap(false, Ordering::SeqCst) {
            *state.lock().unwrap() = State::Starting;
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn stop(stdin: &Mutex<Option<ChildStdin>>, child: &Mutex<Option<Child>>) {
    // Only the child running now: after a restart the slot soon holds the next one, which
    // must not be waited on and killed in its place.
    let asked = child.lock().unwrap().as_ref().map(Child::id);
    stdin.lock().unwrap().take();
    for _ in 0..25 {
        match child
            .lock()
            .unwrap()
            .as_mut()
            .filter(|c| Some(c.id()) == asked)
            .map(|c| c.try_wait())
        {
            Some(Ok(None)) => {}
            _ => return,
        }
        thread::sleep(Duration::from_millis(200));
    }
    if let Some(c) = child
        .lock()
        .unwrap()
        .as_mut()
        .filter(|c| Some(c.id()) == asked)
    {
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_ready_line_counts() {
        assert_eq!(wait_ready(&mut &READY[..]), Startup::Ready);
        let mut waiting = &b"GENMUBOT_DESKTOP_WAIT\nGENMUBOT_DESKTOP_READY\n"[..];
        assert_eq!(wait_ready(&mut waiting), Startup::Wait);
        assert_eq!(wait_ready(&mut waiting), Startup::Ready);
        assert_eq!(
            wait_ready(&mut &b"GENMUBOT_DESKTOP_READY\nmore"[..]),
            Startup::Ready
        );
        assert_eq!(wait_ready(&mut &PORT_IN_USE[..]), Startup::PortInUse);
        assert_eq!(wait_ready(&mut &DATA_IN_USE[..]), Startup::DataInUse);
        assert_eq!(
            wait_ready(&mut &b"GENMUBOT_DESKTOP_READ"[..]),
            Startup::Failed
        );
        assert_eq!(wait_ready(&mut &b"hello\n"[..]), Startup::Failed);
        assert_eq!(wait_ready(&mut &b""[..]), Startup::Failed);
    }

    #[test]
    fn only_quick_crashes_use_up_the_restart_allowance() {
        assert_eq!(crashes(0, Duration::ZERO), 1);
        assert_eq!(
            crashes(RESTARTS, STABLE - Duration::from_secs(1)),
            RESTARTS + 1
        );
        assert_eq!(crashes(RESTARTS, STABLE), 1);
    }

    #[cfg(unix)]
    #[test]
    fn local_chat_source_and_managed_home_are_distinct_in_the_child() {
        use std::os::unix::fs::PermissionsExt;

        let managed = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let script = managed.path().join("child");
        fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n%s\\n%s\\n' \"$HOME\" \"$USERPROFILE\" \"$GENMUBOT_LOCAL_CHATS_HOME\" > \"$HOME/paths\"\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::start_with_local_chat_home(
            script,
            52929,
            managed.path().into(),
            managed.path().join("log"),
            "fixture".into(),
            Some(source.path().into()),
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !matches!(server.state(), State::Ready(_)) {
            assert!(Instant::now() < deadline, "{:?}", server.state());
            thread::sleep(Duration::from_millis(5));
        }
        let paths = fs::read_to_string(managed.path().join("paths")).unwrap();
        let expected = [
            managed.path().to_str().unwrap(),
            managed.path().to_str().unwrap(),
            source.path().to_str().unwrap(),
        ];
        assert!(paths.lines().eq(expected));
        let server = Arc::new(server);
        let original = match server.state() {
            State::Ready(session) => session,
            _ => unreachable!(),
        };
        let old = crate::Api::new(52929, server.clone(), Some(original));
        let renewed = old.renew_session().unwrap();
        assert!(!old.is_current());
        assert!(renewed.is_current());
        let mut previous = renewed.session().unwrap();
        // Explicit role activation/sign-out may happen more often than the crash allowance.
        for _ in 0..(RESTARTS + 2) {
            server.restart();
            assert!(!renewed.is_current());
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match server.state() {
                    State::Ready(session) if session > previous => {
                        previous = session;
                        break;
                    }
                    State::Failed(message) => {
                        panic!("explicit restart exhausted crash allowance: {message}")
                    }
                    _ => assert!(Instant::now() < deadline),
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        server.quit();
    }

    #[cfg(unix)]
    #[test]
    fn a_restart_asked_for_while_starting_starts_again() {
        use std::os::unix::fs::PermissionsExt;

        let managed = tempfile::tempdir().unwrap();
        let script = managed.path().join("child");
        // The first start never gets ready on its own; the next says ready at once.
        fs::write(
            &script,
            "#!/bin/sh\nif [ ! -e \"$HOME/started\" ]; then touch \"$HOME/started\"; cat >/dev/null; exit 1; fi\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::start(
            script,
            52931,
            managed.path().into(),
            managed.path().join("log"),
            "fixture".into(),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !managed.path().join("started").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        server.restart();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match server.state() {
                State::Ready(_) => break,
                State::Failed(message) => panic!("stopped for good: {message}"),
                _ => assert!(Instant::now() < deadline),
            }
            thread::sleep(Duration::from_millis(5));
        }
        server.quit();
    }

    /// However many starts in a row fail, the next Retry starts the backend again.
    #[cfg(unix)]
    #[test]
    fn a_restart_asked_for_after_it_failed_starts_again() {
        use std::os::unix::fs::PermissionsExt;

        const FAILURES: usize = 3;
        let managed = tempfile::tempdir().unwrap();
        let script = managed.path().join("child");
        // Each of the first starts ends at once without saying ready; the next is ready.
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nn=$(cat \"$HOME/n\" 2>/dev/null || echo 0)\necho $((n + 1)) > \"$HOME/n\"\nif [ \"$n\" -lt {FAILURES} ]; then exit 1; fi\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let server = Server::start(
            script,
            52933,
            managed.path().into(),
            managed.path().join("log"),
            "fixture".into(),
        );
        let wait = |wanted: fn(&State) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !wanted(&server.state()) {
                assert!(Instant::now() < deadline, "{:?}", server.state());
                thread::sleep(Duration::from_millis(5));
            }
        };
        for _ in 0..FAILURES {
            wait(|state| matches!(state, State::Failed(_)));
            server.restart();
            assert_eq!(server.state(), State::Starting);
        }
        wait(|state| matches!(state, State::Ready(_)));
        server.quit();

        // Nothing to start: the reason stays.
        let nothing = Server::failed("reason".into());
        nothing.restart();
        assert_eq!(nothing.state(), State::Failed("reason".into()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_process_token_names_this_process() {
        let token = desktop_process_token().unwrap();
        assert_eq!(
            u32::from_ne_bytes(token[20..24].try_into().unwrap()),
            std::process::id()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_selection_clears_inherited_values_without_an_approved_file() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("missing");
        for selected in [None, Some(missing.as_path())] {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", "printf '%s\\n%s\\n' \"${GENMUBOT_DESKTOP_PROCESS-absent}\" \"${GENMUBOT_DESKTOP_BACKEND-absent}\""])
                .env("HOME", home.path())
                .env("USERPROFILE", home.path())
                .env("GENMUBOT_DESKTOP_PROCESS", "inherited-process")
                .env("GENMUBOT_DESKTOP_BACKEND", "inherited-backend");
            bind_desktop_process(&mut command, selected);
            let output = command.output().unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, b"absent\nabsent\n");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn one_desktop_selection_is_bound_to_each_accounts_own_home() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let selected = root
            .path()
            .join("profile/updates/backend-0.6.64-2/genmubot");
        fs::create_dir_all(selected.parent().unwrap()).unwrap();
        fs::write(
            &selected,
            "#!/bin/sh\nprintf '%s\\n%s\\n%s\\n' \"$HOME\" \"$GENMUBOT_DESKTOP_PROCESS\" \"$GENMUBOT_DESKTOP_BACKEND\" > \"$HOME/selection\"\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
        ).unwrap();
        fs::set_permissions(&selected, fs::Permissions::from_mode(0o700)).unwrap();
        let token = desktop_process_token()
            .unwrap()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        for account in ["first", "second"] {
            let home = root.path().join(account);
            fs::create_dir(&home).unwrap();
            let server = Server::start_with_local_chat_home(
                root.path().join("bundled"),
                52930,
                home.clone(),
                home.join("log"),
                "fixture".into(),
                None,
                Some(selected.clone()),
            );
            let deadline = Instant::now() + Duration::from_secs(3);
            while !matches!(server.state(), State::Ready(_)) {
                assert!(Instant::now() < deadline, "{:?}", server.state());
                thread::sleep(Duration::from_millis(5));
            }
            let values = fs::read_to_string(home.join("selection")).unwrap();
            assert_eq!(
                values,
                format!(
                    "{}\n{token}\n{}\n",
                    home.display(),
                    selected.canonicalize().unwrap().display()
                )
            );
            server.quit();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hot_backend_replaces_the_bundled_one_and_gives_way_when_it_cannot_start() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let dir = home.path().join(name);
            fs::create_dir(&dir).unwrap();
            let path = dir.join("genmubot");
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let says = |name: &str| {
            let selection = if cfg!(target_os = "macos") {
                "printf '%s\\n%s\\n' \"${GENMUBOT_DESKTOP_PROCESS-absent}\" \"${GENMUBOT_DESKTOP_BACKEND-absent}\" >> \"$HOME/selection\"\n"
            } else {
                ""
            };
            format!("printf '{name} %s\\n' \"$GENMUBOT_BUNDLE_BIN\" >> \"$HOME/ran\"\n{selection}printf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null")
        };
        let bundled = script("bundled", &says("bundled"));
        let broken = script("broken", "exit 1");
        let newer = script("newer", &says("newer"));
        let server = Server::start_with_local_chat_home(
            bundled.clone(),
            52930,
            home.path().into(),
            home.path().join("log"),
            "fixture".into(),
            None,
            Some(broken.clone()),
        );
        let ran = || fs::read_to_string(home.path().join("ran")).unwrap_or_default();
        let ready_after = |lines: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while ran().lines().count() < lines || !matches!(server.state(), State::Ready(_)) {
                assert!(Instant::now() < deadline, "{:?} {}", server.state(), ran());
                thread::sleep(Duration::from_millis(5));
            }
        };
        ready_after(1);
        assert_eq!(server.take_refused(), Some(broken));
        assert_eq!(server.take_refused(), None);
        server.swap(newer.clone());
        ready_after(2);
        assert_eq!(server.take_refused(), None);
        // One the system refuses to run at all gives way the same.
        let unrunnable = home.path().join("unrunnable");
        fs::write(&unrunnable, "not a program").unwrap();
        server.swap(unrunnable.clone());
        ready_after(3);
        assert_eq!(server.take_refused(), Some(unrunnable));
        // All ran with the app's own bin directory, where the helper stays.
        let beside = bundled.parent().unwrap().to_str().unwrap();
        assert_eq!(
            ran(),
            format!("bundled {beside}\nnewer {beside}\nbundled {beside}\n")
        );
        #[cfg(target_os = "macos")]
        {
            let token = desktop_process_token()
                .unwrap()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(
                fs::read_to_string(home.path().join("selection")).unwrap(),
                format!(
                    "absent\nabsent\n{token}\n{}\nabsent\nabsent\n",
                    newer.canonicalize().unwrap().display()
                )
            );
        }
        server.quit();
    }

    #[test]
    fn workspace_executable_prefers_matching_profile_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let debug = dir.path().join("debug").join(executable_name());
        let release = dir.path().join("release").join(executable_name());
        // Neither exists yet: return the matching profile's path.
        assert_eq!(workspace_executable(dir.path(), true), debug);
        assert_eq!(workspace_executable(dir.path(), false), release);
        // Only release built: both debug and release clients find release.
        fs::create_dir_all(release.parent().unwrap()).unwrap();
        fs::write(&release, "").unwrap();
        assert_eq!(workspace_executable(dir.path(), false), release);
        assert_eq!(workspace_executable(dir.path(), true), release);
        // Both built: each profile picks its matching server binary.
        fs::create_dir_all(debug.parent().unwrap()).unwrap();
        fs::write(&debug, "").unwrap();
        assert_eq!(workspace_executable(dir.path(), true), debug);
        assert_eq!(workspace_executable(dir.path(), false), release);
    }
}
