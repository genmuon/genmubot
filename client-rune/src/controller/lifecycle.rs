//! Lifecycle signals separate from the worker's command queue. An in-flight request must not
//! prevent explicit Quit or keep a phone waiting on a suspended tunnel.
use genmubot_client_core::{Server, State};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct Inner {
    quitting: AtomicBool,
    /// The window moved to another account; this one's backend runs on.
    released: AtomicBool,
    server: Mutex<Option<Arc<Server>>>,
    server_taken: Condvar,
    /// A verified hot-updated backend the worker switches to once nothing runs.
    hot: Mutex<Option<std::path::PathBuf>>,
    /// A full update waits to install; the worker retires the backend once nothing runs.
    install: AtomicBool,
    /// The backend has retired for that install.
    install_retired: Mutex<Option<(u32, bool)>>,
    /// A payment is under way: neither a swap nor an install starts under it.
    paying: AtomicBool,
}

/// Clone one into the worker and retain one in Bridge. Only explicit Quit stops the child.
/// `stop` can wait for the core's bounded graceful child shutdown; do not call it
/// from an ordinary close-window handler, where the worker must keep running.
#[derive(Clone, Default)]
pub(super) struct Control {
    inner: Arc<Inner>,
    /// Longer than a person is made to wait: a busy machine must not decide a test.
    #[cfg(test)]
    pub(super) flush_wait: Option<std::time::Duration>,
}

impl Control {
    pub(super) fn is_quitting(&self) -> bool {
        self.inner.quitting.load(Ordering::Acquire)
    }

    pub(super) fn is_released(&self) -> bool {
        self.inner.released.load(Ordering::Acquire)
    }

    /// Ends the worker and leaves its backend running for whoever else holds it.
    pub(super) fn release(&self) {
        self.inner.released.store(true, Ordering::Release);
        self.inner.quitting.store(true, Ordering::Release);
        self.inner
            .server
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub(super) fn offer_backend(&self, file: std::path::PathBuf) {
        *self.inner.hot.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }

    pub(super) fn offered_backend(&self) -> Option<std::path::PathBuf> {
        self.inner
            .hot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether this file was still the one on offer; it no longer is.
    pub(super) fn backend_taken(&self, file: &std::path::Path) -> bool {
        let mut hot = self.inner.hot.lock().unwrap_or_else(|e| e.into_inner());
        let offered = hot.as_deref() == Some(file);
        if offered {
            *hot = None;
        }
        offered
    }

    /// The release was taken down before the worker switched: it no longer will.
    pub(super) fn withdraw_backend(&self) {
        *self.inner.hot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn hold_for_payment(&self, paying: bool) {
        self.inner.paying.store(paying, Ordering::Release);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn held_for_payment(&self) -> bool {
        self.inner.paying.load(Ordering::Acquire)
    }

    pub(super) fn want_install(&self, wanted: bool) {
        self.inner.install.store(wanted, Ordering::Release);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn install_wanted(&self) -> bool {
        self.inner.install.load(Ordering::Acquire)
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(super) fn install_retired(&self, session: u32, wanted: bool) {
        *self.inner.install_retired.lock().unwrap() = Some((session, wanted));
    }

    pub(super) fn take_install_retired(&self) -> Option<(u32, bool)> {
        self.inner.install_retired.lock().unwrap().take()
    }

    pub(super) fn session_current(&self, session: u32) -> bool {
        self.inner
            .server
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|server| server.state() == State::Ready(session))
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(super) fn resume(&self) {
        let server = self
            .inner
            .server
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(server) = server {
            server.resume();
        }
    }

    /// Install exactly the owned Server returned by this worker's Server::start.
    /// An early Quit is remembered, including before child creation/installation.
    /// A second distinct child is stopped and rejected instead of replacing the first.
    pub(super) fn install(&self, server: Arc<Server>) -> Result<(), String> {
        let (stop, conflict) = {
            let mut current = self
                .inner
                .server
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if self.is_quitting() {
                (!self.is_released(), false)
            } else if let Some(existing) = current.as_ref() {
                if Arc::ptr_eq(existing, &server) {
                    (false, false)
                } else {
                    (true, true)
                }
            } else {
                *current = Some(server.clone());
                (false, false)
            }
        };
        // Never hold our mutex while the server waits for its child.
        if stop && !conflict {
            server.leave();
        }
        if conflict {
            server.quit();
            Err("后台退出控制已经绑定其他进程。".into())
        } else {
            Ok(())
        }
    }

    pub(super) fn request_quit(&self) {
        self.inner.quitting.store(true, Ordering::Release);
    }

    /// A responsive worker saves the final preferences and takes the child itself.
    /// A stuck request must still be interrupted by the UI's call to stop.
    pub(super) fn wait_for_flush(&self) {
        let limit = std::time::Duration::from_millis(500);
        #[cfg(test)]
        let limit = self.flush_wait.unwrap_or(limit);
        let server = self.inner.server.lock().unwrap_or_else(|e| e.into_inner());
        drop(
            self.inner
                .server_taken
                .wait_timeout_while(server, limit, |server| server.is_some()),
        );
    }

    /// The app quits: the installed child stops, or finishes its work first. Idempotent, and safe
    /// before install or while a blocking API call owns another Arc to the same Server.
    pub(super) fn stop(&self) {
        self.request_quit();
        let server = self
            .inner
            .server
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        self.inner.server_taken.notify_all();
        if let Some(server) = server {
            server.leave();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.quitting.store(true, Ordering::Release);
        if let Some(server) = self
            .server
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            server.leave();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };

    struct Fixture {
        home: tempfile::TempDir,
        server: Arc<Server>,
        pid: u32,
    }

    impl Fixture {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let script = home.path().join("owned-test-child");
            fs::write(&script,"#!/bin/sh\nprintf '%s' \"$$\" > \"$HOME/pid\"\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n").unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let server = Arc::new(Server::start(
                script,
                52929,
                home.path().to_owned(),
                home.path().join("test-child.log"),
                "fixture".into(),
            ));
            let deadline = Instant::now() + Duration::from_secs(3);
            while !matches!(server.state(), State::Ready(_)) {
                assert!(
                    Instant::now() < deadline,
                    "fixture readiness: {:?}",
                    server.state()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let pid = fs::read_to_string(home.path().join("pid"))
                .unwrap()
                .parse()
                .unwrap();
            Self { home, server, pid }
        }
        fn alive(&self) -> bool {
            // SAFETY: signal 0 only probes the PID; kill takes no pointers.
            unsafe { libc::kill(self.pid as i32, 0) == 0 }
        }
        fn assert_stopped(&self) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while self.alive() {
                assert!(
                    Instant::now() < deadline,
                    "owned child still alive; home {:?}",
                    self.home.path()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    fn control_free_alive(fixture: &Fixture) -> bool {
        std::thread::sleep(Duration::from_millis(50));
        fixture.alive() && matches!(fixture.server.state(), State::Ready(_))
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.quit();
        }
    }

    #[test]
    fn a_withdrawn_backend_is_no_longer_the_one_to_switch_to() {
        let control = Control::default();
        let file = std::path::Path::new("backend-1/genmubot");
        control.offer_backend(file.into());
        assert!(control.backend_taken(file));
        assert!(!control.backend_taken(file));
        control.offer_backend(file.into());
        control.withdraw_backend();
        assert_eq!(control.offered_backend(), None);
        assert!(!control.backend_taken(file));
    }

    #[test]
    fn quit_before_install_stops_later_child_without_losing_the_request() {
        let control = Control::default();
        control.stop();
        let fixture = Fixture::new();
        assert!(fixture.alive());
        control.install(fixture.server.clone()).unwrap();
        fixture.assert_stopped();
        assert!(control.is_quitting());
    }

    #[test]
    fn a_released_backend_runs_on_whether_or_not_the_worker_had_taken_it() {
        for installed in [true, false] {
            let fixture = Fixture::new();
            let control = Control::default();
            if installed {
                control.install(fixture.server.clone()).unwrap();
            }
            control.release();
            control.install(fixture.server.clone()).unwrap();
            control.stop();
            drop(control);
            assert!(control_free_alive(&fixture), "installed: {installed}");
        }
    }

    #[test]
    fn a_window_leaving_an_account_ends_its_worker_and_the_next_one_finds_the_backend_running() {
        let fixture = Fixture::new();
        for _ in 0..2 {
            let bridge = super::super::start(
                fixture.home.path().to_owned(),
                52929,
                fixture.server.clone(),
                crate::hooks::default_hooks(),
                || {},
            )
            .unwrap();
            // The worker has taken the backend once it reports on it.
            bridge
                .events
                .recv_timeout(Duration::from_secs(3))
                .expect("the worker reports on its backend");
            bridge.release().unwrap().join().unwrap();
            assert!(control_free_alive(&fixture));
        }
    }

    #[test]
    fn quit_still_interrupts_a_worker_blocked_on_the_owned_child() {
        let fixture = Fixture::new();
        let server = fixture.server.clone();
        let (ready, waiting) = std::sync::mpsc::channel();
        let mut bridge = super::super::spawn(
            None,
            move |_, _, control, _| {
                control.install(server).unwrap();
                ready.send(()).unwrap();
                // Emulate a request that only returns once its backend is stopped.
                let deadline = Instant::now() + Duration::from_secs(5);
                while control.inner.server.lock().unwrap().is_some() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
            },
            || {},
        )
        .unwrap();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        bridge.preferences_loaded = true;
        let start = Instant::now();
        drop(bridge);
        assert!(start.elapsed() < Duration::from_secs(4));
        fixture.assert_stopped();
    }

    #[test]
    fn quit_after_install_stops_only_its_own_child_and_is_idempotent() {
        let owned = Fixture::new();
        let unrelated = Fixture::new();
        let control = Control::default();
        control.install(owned.server.clone()).unwrap();
        control.clone().stop();
        owned.assert_stopped();
        assert!(unrelated.alive());
        control.stop();
        assert!(control.is_quitting());
    }

    #[test]
    fn duplicate_install_cannot_replace_or_leak_either_child() {
        let original = Fixture::new();
        let duplicate = Fixture::new();
        let control = Control::default();
        control.install(original.server.clone()).unwrap();
        control.install(original.server.clone()).unwrap();
        assert!(control.install(duplicate.server.clone()).is_err());
        duplicate.assert_stopped();
        assert!(original.alive());
        control.stop();
        original.assert_stopped();
    }

    #[test]
    fn concurrent_install_and_quit_cannot_lose_the_owned_child() {
        let fixture = Fixture::new();
        let control = Control::default();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let thread_control = control.clone();
        let thread_barrier = barrier.clone();
        let server = fixture.server.clone();
        let installer = std::thread::spawn(move || {
            thread_barrier.wait();
            thread_control.install(server).unwrap();
        });
        barrier.wait();
        control.stop();
        installer.join().unwrap();
        fixture.assert_stopped();
        assert!(control.is_quitting());
    }
}
