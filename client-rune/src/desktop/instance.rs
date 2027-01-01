//! A profile owns one UI process. This protocol can only request that its window opens.
//! It never attaches to, starts, or authenticates to the application's backend.
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const VERSION: &str = "GENMUBOT-RUNE-WAKE-1";
const ACK: &[u8] = b"GENMUBOT-RUNE-AWAKE-1\n";
const TIMEOUT: Duration = Duration::from_millis(250);
const MAX_RECORD: u64 = 512;
/// How long a launch keeps trying a holder that it has no process to watch for.
const PATIENCE: Duration = Duration::from_millis(500);
/// A holder still holding the lock and unanswered for this long has stopped running.
/// Sleep, swapping or a busy window never keeps the holder's own answer away this long.
const STUCK_AFTER: Duration = Duration::from_secs(5);

/// The holding process: its pid and when it started, so a reused pid never matches.
type Owner = (u32, u64);

pub enum Claim {
    Primary(Instance),
    /// The profile's existing, authenticated UI acknowledged a wake request.
    Existing,
}

/// Keep this guard until Rune's event loop returns. Dropping it stops only its own listener.
pub struct Instance {
    lock: File,
    record: File,
    stop: Arc<AtomicBool>,
    port: u16,
    listener: Option<JoinHandle<()>>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            // The listener blocks in accept: one local connection lets it see the stop.
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
            if TcpStream::connect_timeout(&address, TIMEOUT).is_ok() {
                let _ = listener.join();
            }
        }
        // Do not unlink the lock: another process might already have this inode open.
        let _ = self.record.set_len(0);
        let _ = self.lock.unlock();
    }
}

/// Choose a hot UI library only when no running UI owns this profile.
#[cfg(target_os = "macos")]
pub fn before_claim<T>(profile: &Path, prepare: impl FnOnce() -> Option<T>) -> Option<T> {
    let file = open_lock(&lock_path(profile).ok()?).ok()?;
    file.try_lock().ok()?;
    // Dropping the file releases the same lock the UI then takes for its lifetime.
    prepare()
}

pub fn claim(profile: &Path, wake: impl Fn() + Send + 'static) -> Result<Claim, String> {
    let path = lock_path(profile).map_err(|e| e.to_string())?;
    let lock = open_lock(&path).map_err(|e| e.to_string())?;
    // LockFileEx is mandatory on Windows: the endpoint must be a separate file so
    // a secondary process can read it while the primary's lifetime lock is held.
    let record_path = path.with_file_name("rune-instance.json");
    match lock.try_lock() {
        Ok(()) => primary(lock, &record_path, wake),
        Err(TryLockError::WouldBlock) => {
            // A simultaneous first launch can hold the lock before publishing its endpoint, and
            // a quitting one stops answering before it unlocks: keep trying both the lock and
            // the wake. Never create a second instance on failed authentication.
            let started = Instant::now();
            let mut last_seen = started;
            let mut silent: Option<(Owner, Instant)> = None;
            loop {
                if lock.try_lock().is_ok() {
                    return primary(lock, &record_path, wake);
                }
                match open_lock(&record_path).and_then(|mut file| read_record(&mut file)) {
                    Ok((port, token, owner)) => {
                        if wake_existing(port, &token).is_ok() {
                            return Ok(Claim::Existing);
                        }
                        if owner.is_some() {
                            last_seen = Instant::now();
                        }
                        silent = match silent {
                            Some((known, since)) if Some(known) == owner => Some((known, since)),
                            _ => owner.map(|owner| (owner, Instant::now())),
                        };
                    }
                    Err(_) => silent = None,
                }
                // The holder's own thread answers before it wakes anything, so seconds of
                // silence mean the whole process stopped running: one left behind by a logout
                // or a WindowServer restart keeps the profile and never shows a window again.
                if let Some((owner, since)) = silent
                    && since.elapsed() >= STUCK_AFTER
                {
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    if end_stuck(owner, &lock, &record_path) {
                        return primary(lock, &record_path, wake);
                    }
                    let _ = owner;
                    break;
                }
                if started.elapsed() >= STUCK_AFTER * 2
                    || (silent.is_none() && last_seen.elapsed() >= PATIENCE)
                {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err("Genmubot 已经打开，但没有回应。请先退出它，再重新打开。".into())
        }
        Err(TryLockError::Error(error)) => Err(error.to_string()),
    }
}

/// Publishes this process's endpoint for a profile whose lock it already holds.
fn primary(
    lock: File,
    record_path: &Path,
    wake: impl Fn() + Send + 'static,
) -> Result<Claim, String> {
    let mut endpoint = open_lock(record_path).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let token = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let record = serde_json::json!({
        "version": 1, "port": port, "token": token, "pid": std::process::id(),
        "start": started_at(std::process::id()),
    });
    endpoint.set_len(0).map_err(|e| e.to_string())?;
    endpoint
        .seek(SeekFrom::Start(0))
        .map_err(|e| e.to_string())?;
    endpoint
        .write_all(record.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    // Waking runs on its own thread: the answer only says this process is alive, and a wake
    // that waits on a busy window never keeps the next launch from hearing it.
    let (woken, wakes) = std::sync::mpsc::channel::<()>();
    thread::Builder::new()
        .name("rune-wake".into())
        .spawn(move || {
            while wakes.recv().is_ok() {
                wake();
            }
        })
        .map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let expected = Arc::new(format!("{VERSION} {token}\n").into_bytes());
    let thread = thread::Builder::new()
        .name("rune-instance".into())
        .spawn(move || {
            loop {
                let accepted = listener.accept();
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                match accepted {
                    Ok((mut stream, peer)) if peer.ip().is_loopback() => {
                        // Each request gets its own short-lived thread: a slow local client
                        // never keeps the next launch from being answered.
                        let (expected, stopping, woken) =
                            (expected.clone(), stopping.clone(), woken.clone());
                        let _ = thread::Builder::new()
                            .name("rune-wake-request".into())
                            .spawn(move || {
                                let _ = stream.set_write_timeout(Some(TIMEOUT));
                                if read_request(&mut stream)
                                    .is_ok_and(|request| request == *expected)
                                    && !stopping.load(Ordering::Acquire)
                                {
                                    let _ = stream.write_all(ACK);
                                    let _ = woken.send(());
                                }
                            });
                    }
                    Ok(_) => {}
                    // A passing accept error (too many open files) must not leave a live
                    // window that no later launch can reach.
                    Err(_) => thread::sleep(TIMEOUT),
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Claim::Primary(Instance {
        lock,
        record: endpoint,
        stop,
        port,
        listener: Some(thread),
    }))
}

/// Ends the profile's holder when it is still the very process its record names and another
/// copy of this program (a reused pid is someone else's and is left alone), and reports
/// whether its lock is now this process's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn end_stuck(owner: Owner, lock: &File, record_path: &Path) -> bool {
    let (pid, start) = owner;
    let Ok(id) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // A stopped process keeps SIGTERM pending; SIGKILL still ends it.
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        let still_holder = pid != std::process::id()
            && open_lock(record_path)
                .and_then(|mut file| read_record(&mut file))
                .is_ok_and(|(.., now)| now == Some(owner))
            && started_at(pid) == Some(start)
            && same_program(pid);
        // SAFETY: `kill` takes plain integers; the pid was just confirmed to be another live
        // copy of this program that still holds the lock.
        if !still_holder || unsafe { libc::kill(id, signal) } != 0 {
            return false;
        }
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if lock.try_lock().is_ok() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    false
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn same_program(pid: u32) -> bool {
    let own = std::env::current_exe().and_then(fs::canonicalize);
    let theirs = program_path(pid).and_then(|path| fs::canonicalize(path).ok());
    matches!((own, theirs), (Ok(own), Some(theirs)) if own == theirs)
}

/// When the process started, in an opaque unit that only ever compares with itself.
#[cfg(target_os = "macos")]
fn started_at(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is a live, writable `proc_bsdinfo` and `size` is exactly its size.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: it started zeroed (a valid plain-C bit pattern) and the kernel filled all `size`
    // bytes, as `written == size` confirmed.
    let info = unsafe { info.assume_init() };
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
}

#[cfg(target_os = "linux")]
fn started_at(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 2 is the command in parentheses and may itself hold spaces or parentheses;
    // field 22, the start time, is the 20th after it.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
}

/// Takeover is compiled out here, so a record never names a process to end.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn started_at(_: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
fn program_path(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is a live buffer of `PROC_PIDPATHINFO_MAXSIZE` bytes and that length is
    // passed with it; the result is clamped to it before truncating.
    let length = unsafe {
        libc::proc_pidpath(
            libc::c_int::try_from(pid).ok()?,
            path.as_mut_ptr().cast(),
            u32::try_from(path.len()).ok()?,
        )
    };
    path.truncate(usize::try_from(length).ok().filter(|n| *n > 0)?);
    Some(std::ffi::OsString::from_vec(path).into())
}

#[cfg(target_os = "linux")]
fn program_path(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/exe")).ok()
}

fn lock_path(profile: &Path) -> io::Result<PathBuf> {
    if !profile.is_absolute() || !profile.is_dir() {
        return Err(io::Error::other(
            "single instance needs an existing absolute profile",
        ));
    }
    let profile = profile.canonicalize()?;
    let mut parent = profile.clone();
    for part in [".genmubot", "app"] {
        parent.push(part);
        let metadata = match fs::symlink_metadata(&parent) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                #[cfg(unix)]
                let result = {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(&parent)
                };
                #[cfg(not(unix))]
                let result = fs::create_dir(&parent);
                if let Err(e) = result
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(e);
                }
                // A concurrent launch may have created this component. Inspect it either way.
                fs::symlink_metadata(&parent)?
            }
            result => result?,
        };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(io::Error::other("instance directory must not be a link"));
        }
        if !parent.canonicalize()?.starts_with(&profile) {
            return Err(io::Error::other("instance directory escaped its profile"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: `geteuid` takes no arguments and cannot fail.
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
                return Err(io::Error::other(
                    "instance directory must be owned by this user and not writable by others",
                ));
            }
        }
    }
    Ok(parent.join("rune-instance.lock"))
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: inspect the link itself rather than its target.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("instance lock is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        if metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(io::Error::other(
                "instance lock must be a private file owned by this user",
            ));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::other(
                "instance lock must not be a reparse point",
            ));
        }
    }
    Ok(file)
}

fn read_record(file: &mut File) -> io::Result<(u16, String, Option<Owner>)> {
    if file.metadata()?.len() > MAX_RECORD {
        return Err(io::Error::other("invalid instance record"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let port = value["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0);
    let token = value["token"]
        .as_str()
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()));
    // Records from earlier clients carry no start time; such a holder is only ever woken.
    let pid = value["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
    let owner = pid.zip(value["start"].as_u64());
    match (value["version"].as_u64(), port, token) {
        (Some(1), Some(port), Some(token)) => Ok((port, token.into(), owner)),
        _ => Err(io::Error::other("invalid instance record")),
    }
}

/// Reads one request line, all of it within `TIMEOUT`.
fn read_request(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + TIMEOUT;
    let mut result = Vec::new();
    while result.len() <= 128 {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left))?;
        let mut byte = [0];
        if stream.read(&mut byte)? == 0 {
            break;
        }
        result.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(result);
        }
    }
    Err(io::Error::other("invalid wake request"))
}

fn wake_existing(port: u16, token: &str) -> io::Result<()> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.write_all(format!("{VERSION} {token}\n").as_bytes())?;
    let mut response = [0u8; ACK.len()];
    stream.read_exact(&mut response)?;
    if response == ACK {
        Ok(())
    } else {
        Err(io::Error::other("instance did not authenticate wake"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    #[cfg(target_os = "macos")]
    fn a_running_instance_keeps_other_launchers_out_of_hot_ui_state() {
        let home = tempfile::tempdir().unwrap();
        let Claim::Primary(instance) = claim(home.path(), || {}).unwrap() else {
            panic!("first app owns the profile");
        };
        assert_eq!(
            before_claim(home.path(), || panic!("existing app owns the profile")),
            None::<()>
        );
        drop(instance);
        assert_eq!(before_claim(home.path(), || Some(())), Some(()));
    }

    #[test]
    fn simultaneous_first_launches_share_the_lock_path() {
        for _ in 0..8 {
            let home = tempfile::tempdir().unwrap();
            let start = std::sync::Barrier::new(2);
            let launch = || {
                start.wait();
                lock_path(home.path()).unwrap()
            };
            thread::scope(|scope| {
                let other = scope.spawn(launch);
                assert_eq!(launch(), other.join().unwrap());
            });
        }
    }

    #[cfg(unix)]
    #[test]
    fn instance_directories_cannot_be_links_or_writable_by_others() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("target");
        fs::create_dir(&target).unwrap();
        for dir in [
            home.path().join(".genmubot"),
            home.path().join(".genmubot/app"),
        ] {
            symlink(&target, &dir).unwrap();
            assert!(lock_path(home.path()).is_err());
            fs::remove_file(&dir).unwrap();
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
            assert!(lock_path(home.path()).is_err());
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(lock_path(home.path()).is_ok());
    }

    #[test]
    fn second_launch_wakes_only_the_same_profile() {
        let first_home = tempfile::tempdir().unwrap();
        let other_home = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let Claim::Primary(first) = claim(first_home.path(), move || {
            let _ = tx.send(());
        })
        .unwrap() else {
            panic!()
        };
        assert!(matches!(
            claim(first_home.path(), || {}).unwrap(),
            Claim::Existing
        ));
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let Claim::Primary(other) = claim(other_home.path(), || {}).unwrap() else {
            panic!()
        };
        assert!(rx.try_recv().is_err());
        drop(other);
        drop(first);
        assert!(matches!(
            claim(first_home.path(), || {}).unwrap(),
            Claim::Primary(_)
        ));
    }

    #[test]
    fn commands_and_wrong_nonce_do_not_wake() {
        let home = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let Claim::Primary(_guard) = claim(home.path(), move || {
            let _ = tx.send(());
        })
        .unwrap() else {
            panic!()
        };
        let mut file = open_lock(
            &lock_path(home.path())
                .unwrap()
                .with_file_name("rune-instance.json"),
        )
        .unwrap();
        let (port, token, owner) = read_record(&mut file).unwrap();
        let id = std::process::id();
        assert_eq!(owner, started_at(id).map(|start| (id, start)));
        for request in [
            format!("{VERSION} {}\n", "0".repeat(64)),
            format!("DELETE {token}\n"),
            format!("{VERSION} {token} extra\n"),
        ] {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut bytes = [0; 32];
            assert_eq!(stream.read(&mut bytes).unwrap(), 0);
        }
        assert!(rx.try_recv().is_err());
        wake_existing(port, &token).unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn stale_record_is_replaced_only_when_lock_is_free() {
        let home = tempfile::tempdir().unwrap();
        let path = lock_path(home.path()).unwrap();
        let mut file = open_lock(&path).unwrap();
        file.write_all(b"old truncated endpoint").unwrap();
        assert!(matches!(
            claim(home.path(), || {}).unwrap(),
            Claim::Primary(_)
        ));
    }

    #[test]
    fn long_profile_path_does_not_depend_on_unix_socket_path_limits() {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("long-profile-name".repeat(12));
        fs::create_dir(&profile).unwrap();
        assert!(profile.as_os_str().len() > 108);
        let Claim::Primary(_guard) = claim(&profile, || {}).unwrap() else {
            panic!()
        };
        assert!(matches!(claim(&profile, || {}).unwrap(), Claim::Existing));
    }

    #[test]
    fn held_profile_with_invalid_record_cannot_start_another_instance() {
        let home = tempfile::tempdir().unwrap();
        let path = lock_path(home.path()).unwrap();
        let lock = open_lock(&path).unwrap();
        lock.try_lock().unwrap();
        let mut record = open_lock(&path.with_file_name("rune-instance.json")).unwrap();
        record
            .write_all(b"{\"version\":1,\"port\":4317,\"token\":\"not-a-token\"}")
            .unwrap();
        let error = match claim(home.path(), || panic!("untrusted record must not wake")) {
            Err(error) => error,
            Ok(_) => panic!("a held profile must not create a second UI"),
        };
        assert!(error.contains("没有回应"));
        assert!(matches!(
            open_lock(&path).unwrap().try_lock(),
            Err(TryLockError::WouldBlock)
        ));
    }

    #[test]
    fn a_wake_that_waits_on_the_window_is_still_answered_at_once() {
        let home = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let Claim::Primary(_guard) = claim(home.path(), move || {
            thread::sleep(Duration::from_secs(2));
            let _ = tx.send(());
        })
        .unwrap() else {
            panic!()
        };
        let started = Instant::now();
        for _ in 0..2 {
            assert!(matches!(
                claim(home.path(), || {}).unwrap(),
                Claim::Existing
            ));
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_slow_client_does_not_keep_the_next_launch_from_an_answer() {
        let home = tempfile::tempdir().unwrap();
        let Claim::Primary(_guard) = claim(home.path(), || {}).unwrap() else {
            panic!()
        };
        let (port, ..) = read_record(
            &mut open_lock(
                &lock_path(home.path())
                    .unwrap()
                    .with_file_name("rune-instance.json"),
            )
            .unwrap(),
        )
        .unwrap();
        // Clients that trickle a byte at a time once held the only listener for seconds.
        let mut slow: Vec<_> = (0..3)
            .map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap())
            .collect();
        let trickle = thread::spawn(move || {
            for _ in 0..20 {
                for stream in &mut slow {
                    let _ = stream.write_all(b"G");
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        assert!(matches!(
            claim(home.path(), || {}).unwrap(),
            Claim::Existing
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
        trickle.join().unwrap();
    }

    const HOLD: &str = "GENMUBOT_TEST_HOLD_PROFILE";

    /// The holder the takeover tests start. Creating `quit` in its profile makes it do what
    /// quitting does: stop answering at once, then unlock a moment later and live on.
    #[test]
    #[ignore = "started by the takeover tests"]
    fn hold_profile() {
        let Some(home) = std::env::var_os(HOLD).map(PathBuf::from) else {
            return;
        };
        let Claim::Primary(guard) = claim(&home, || {}).unwrap() else {
            panic!("the holder owns the profile")
        };
        let until = Instant::now() + Duration::from_secs(60);
        while !home.join("quit").exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
        guard.stop.store(true, Ordering::Release);
        fs::write(home.join("stopped"), b"").unwrap();
        thread::sleep(Duration::from_millis(1500));
        drop(guard);
        thread::sleep(Duration::from_secs(30));
    }

    /// Starts `hold_profile` and returns once the profile's record names it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn spawn_holder(home: &Path) -> std::process::Child {
        let holder = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--ignored",
                "desktop::instance::tests::hold_profile",
            ])
            .env(HOLD, home)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let record = lock_path(home)
            .unwrap()
            .with_file_name("rune-instance.json");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !open_lock(&record)
            .and_then(|mut file| read_record(&mut file))
            .is_ok_and(|(.., owner)| owner.is_some_and(|(pid, _)| pid == holder.id()))
        {
            assert!(
                Instant::now() < deadline,
                "the holder never claimed the profile"
            );
            thread::sleep(Duration::from_millis(20));
        }
        holder
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn signal(child: &std::process::Child, signal: libc::c_int) {
        // SAFETY: `kill` takes plain integers; the pid is our own child, not yet reaped.
        assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, signal) }, 0);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_frozen_holder_is_ended_and_its_profile_taken_over() {
        let home = tempfile::tempdir().unwrap();
        let mut holder = spawn_holder(home.path());
        // What a logout leaves behind: the process exists, holds the lock and never answers.
        signal(&holder, libc::SIGSTOP);
        assert!(matches!(
            claim(home.path(), || {}).unwrap(),
            Claim::Primary(_)
        ));
        assert!(!holder.wait().unwrap().success());
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_holder_that_pauses_for_seconds_is_woken_not_ended() {
        let home = tempfile::tempdir().unwrap();
        let mut holder = spawn_holder(home.path());
        // A machine waking from sleep or swapping hard: silent for a while, then fine.
        signal(&holder, libc::SIGSTOP);
        let id = holder.id();
        let resume = thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            // SAFETY: `kill` takes plain integers; `id` is the test's child, reaped only later.
            assert_eq!(unsafe { libc::kill(id as libc::pid_t, libc::SIGCONT) }, 0);
        });
        assert!(matches!(
            claim(home.path(), || {}).unwrap(),
            Claim::Existing
        ));
        resume.join().unwrap();
        assert!(
            holder.try_wait().unwrap().is_none(),
            "a paused holder was ended"
        );
        holder.kill().unwrap();
        let _ = holder.wait();
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_relaunch_while_the_holder_quits_waits_for_its_lock_and_never_ends_it() {
        let home = tempfile::tempdir().unwrap();
        let mut holder = spawn_holder(home.path());
        fs::write(home.path().join("quit"), b"").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !home.path().join("stopped").exists() {
            assert!(Instant::now() < deadline, "the holder never began to quit");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            claim(home.path(), || {}).unwrap(),
            Claim::Primary(_)
        ));
        assert!(
            holder.try_wait().unwrap().is_none(),
            "a quitting holder was ended"
        );
        holder.kill().unwrap();
        let _ = holder.wait();
    }

    /// Writes a record for a holder whose listener is gone, under a lock this test holds.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn silent_record(home: &Path, pid: u32, start: Option<u64>) -> File {
        let path = lock_path(home).unwrap();
        let lock = open_lock(&path).unwrap();
        lock.try_lock().unwrap();
        let mut record = open_lock(&path.with_file_name("rune-instance.json")).unwrap();
        // A port nobody answers on.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let token = "a".repeat(64);
        record
            .write_all(
                serde_json::json!({
                    "version": 1, "port": port, "token": token, "pid": pid, "start": start,
                })
                .to_string()
                .as_bytes(),
            )
            .unwrap();
        lock
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_silent_holder_that_is_another_program_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let _lock = silent_record(home.path(), other.id(), started_at(other.id()));
        assert!(claim(home.path(), || {}).is_err());
        assert!(
            other.try_wait().unwrap().is_none(),
            "another program was ended"
        );
        other.kill().unwrap();
        let _ = other.wait();
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_reused_pid_with_another_start_time_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let other_home = tempfile::tempdir().unwrap();
        // The pid now belongs to this same program running another profile.
        let mut other = spawn_holder(other_home.path());
        let start = started_at(other.id()).unwrap();
        let _lock = silent_record(home.path(), other.id(), Some(start + 1));
        assert!(claim(home.path(), || {}).is_err());
        assert!(
            other.try_wait().unwrap().is_none(),
            "another profile's copy was ended"
        );
        other.kill().unwrap();
        let _ = other.wait();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_hardlinks_and_public_lock_files_are_rejected_without_modifying_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = tempfile::tempdir().unwrap();
        let target = tempfile::NamedTempFile::new().unwrap();
        fs::write(target.path(), b"untouched").unwrap();
        let path = lock_path(home.path()).unwrap();
        symlink(target.path(), &path).unwrap();
        assert!(claim(home.path(), || {}).is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(target.path(), &path).unwrap();
        assert!(claim(home.path(), || {}).is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"untrusted").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(claim(home.path(), || {}).is_err());
        assert_eq!(fs::read(target.path()).unwrap(), b"untouched");
    }
}
