//! Sends the notes `shared/crash.rs` left behind, and keeps this computer's switch for them.
//! The switch is a file beside the notes, so the server this app runs reads the same one.
use std::{fs, io, path::Path, time::Duration};

#[path = "../../shared/crash.rs"]
mod notes;
pub use notes::{default_enabled, dir, enabled, install, set_default_enabled, today};

pub const REPORTS: &str = "https://report.genmubot.com";
/// The receiver lets one address post thirty times a minute; a start stays well under it.
const AT_ONCE: usize = 10;

pub fn report_url() -> String {
    std::env::var("GENMUBOT_REPORT_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| REPORTS.to_owned())
}

/// Off also drops what was waiting, so nothing written before goes out later.
pub fn set_enabled(dir: &Path, on: bool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    if on {
        if let Err(error) = fs::remove_file(dir.join("off"))
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        return fs::write(dir.join("on"), "");
    }
    if let Err(error) = fs::remove_file(dir.join("on"))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    for (path, _, _) in waiting(dir) {
        let _ = fs::remove_file(path);
    }
    fs::write(dir.join("off"), "")
}

/// The switch in settings and at first setup.
pub fn toggle(s: &mut crate::model::State) {
    let Some(dir) = s.crash_dir.clone() else {
        return;
    };
    if set_enabled(&dir, !s.crash_reports).is_ok() {
        s.crash_reports = !s.crash_reports;
    }
}

/// Every `<day>-<place>.json` (waiting) and `.sent` (already gone today) in `dir`.
fn waiting(dir: &Path) -> Vec<(std::path::PathBuf, u64, bool)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let sent = match path.extension()?.to_str()? {
                "json" => false,
                "sent" => true,
                _ => return None,
            };
            let day = path
                .file_stem()?
                .to_str()?
                .split('-')
                .next()?
                .parse()
                .ok()?;
            Some((path, day, sent))
        })
        .collect()
}

/// Run once at start, off the main thread. A note that went stays as a marker until its day
/// is over, so the same place isn't written and sent twice in a day.
pub fn upload(dir: &Path, base: &str) {
    let today = notes::today();
    let on = enabled(dir);
    let mut client = None;
    let mut posted = 0;
    for (path, day, sent) in waiting(dir) {
        if sent || !on || day + 7 < today {
            if !sent || day != today {
                let _ = fs::remove_file(path);
            }
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        if posted == AT_ONCE {
            continue;
        }
        posted += 1;
        let client = client.get_or_insert_with(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default()
        });
        #[cfg(test)]
        tests::before_send();
        if !enabled(dir) {
            return;
        }
        let answer = client
            .post(format!("{base}/crash"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send();
        // Taken, or refused for good as misshapen: either way it isn't tried again. Offline,
        // limited or down, it waits for the next start.
        if answer.is_ok_and(|answer| answer.status().is_success() || answer.status() == 400) {
            let _ = fs::rename(&path, path.with_extension("sent"));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
    };

    thread_local! {
        static BEFORE_SEND: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const {
            std::cell::RefCell::new(None)
        };
    }

    pub(super) fn before_send() {
        let hook = BEFORE_SEND.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Answers every request with `status` and hands back what was asked.
    pub(crate) fn receiver(status: u16) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                loop {
                    let read = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")?
                                    .parse()
                                    .ok()
                            })
                            .unwrap_or(0);
                        body.len() >= length
                    });
                    if whole || read == 0 {
                        break;
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&request).into_owned());
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        (base, rx)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_note_says_where_and_nothing_about_who() {
        // The server's home is the app's profile; the owner's own home comes beside it.
        let homes = ["/Users/alice".into(), "/Users/alice/.genmubot-rune".into()];
        let ours = notes::note(
            "rune",
            "0.6.12",
            "src\\view\\mail.rs",
            412,
            "no /Users/alice/信.txt\nnor /Users/alice/.genmubot-rune/.genmubot/data",
            &homes,
        );
        assert_eq!(ours["location"], "src/view/mail.rs:412");
        assert_eq!(
            ours["message"],
            "no ~/信.txt nor ~/.genmubot-rune/.genmubot/data"
        );
        let windows = notes::note(
            "server",
            "0.6.12",
            "server\\src\\main.rs",
            1,
            r"C:\Users\alice\a.txt and \\?\C:\Users\alice\b.txt",
            &[r"\\?\C:\Users\alice".into()],
        );
        assert_eq!(windows["message"], r"~\a.txt and \\?\~\b.txt");
        assert_eq!(ours["app"], "rune");
        assert_eq!(
            ours["os"],
            format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
        );
        // The build machine's own folders don't travel with a dependency's path.
        let theirs = notes::note(
            "server",
            "0.6.12",
            "/Users/builder/cargo/registry/src/index.crates.io-1949cf8c6b5b557f/tokio-1.40.0/src/runtime/task.rs",
            7,
            "",
            &[],
        );
        assert_eq!(theirs["location"], "tokio-1.40.0/src/runtime/task.rs:7");
        let theirs = notes::note(
            "rune",
            "0.6.12",
            "/Users/builder/cargo/git/checkouts/rune-c9b805e9ed8a3730/ba5b054/crates/rune/src/el.rs",
            7,
            "",
            &[],
        );
        assert_eq!(
            theirs["location"],
            "rune-c9b805e9ed8a3730/ba5b054/crates/rune/src/el.rs:7"
        );
        // Within what the receiver takes: 200 UTF-16 units, a place of at most 190 characters.
        let long = notes::note(
            "rune",
            "0.6.12",
            &"d/".repeat(200),
            1,
            &"😀".repeat(150),
            &[],
        );
        assert_eq!(
            long["message"].as_str().unwrap().encode_utf16().count(),
            200
        );
        assert_eq!(long["location"].as_str().unwrap().chars().count(), 182);
        assert_eq!(ours.as_object().unwrap().len(), 5);
    }

    fn note_names(dir: &Path) -> Vec<String> {
        names(dir)
            .into_iter()
            .filter(|name| name != "on" && name != "off")
            .collect()
    }

    #[test]
    fn default_off_in_oss_writes_nothing_and_sends_nothing_until_opted_in() {
        if default_enabled() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        assert!(!enabled(&dir));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}-01.json", notes::today())), "{}").unwrap();
        let (base, asked) = receiver(204);
        upload(&dir, &base);
        assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(note_names(&dir).is_empty());
    }

    #[test]
    fn a_real_panic_leaves_a_note() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        // The test runner's own hook goes back afterwards, so it is shared rather than moved in.
        let runner: std::sync::Arc<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync> =
            std::panic::take_hook().into();
        let shared = runner.clone();
        std::panic::set_hook(Box::new(move |info| shared(info)));
        install("rune", "0.6.12", dir.clone());
        let line = line!() + 1;
        let fell = std::panic::catch_unwind(|| panic!("fell over"));
        let typed = String::from("what the owner typed");
        let quoting = std::panic::catch_unwind(|| panic!("lost {typed}"));
        std::panic::set_hook(Box::new(move |info| runner(info)));
        assert!(fell.is_err() && quoting.is_err());
        let here = format!("{}:{line}", file!());
        let there = format!("{}:{}", file!(), line + 2);
        let notes: Vec<serde_json::Value> = note_names(&dir)
            .iter()
            .map(|name| serde_json::from_str(&fs::read_to_string(dir.join(name)).unwrap()).unwrap())
            .collect();
        assert!(
            notes
                .iter()
                .any(|note| note["location"] == here.as_str() && note["message"] == "fell over"),
            "{notes:?}"
        );
        // A message built at run time is left out: the place is noted, its words are not.
        assert!(
            notes
                .iter()
                .any(|note| note["location"] == there.as_str() && note["message"] == ""),
            "{notes:?}"
        );
    }

    #[test]
    fn one_place_is_noted_once_a_day_and_sent_once() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        let note = notes::note("server", "0.6.12", "server/src/mail.rs", 88, "boom", &[]);
        notes::save(&dir, &note).unwrap();
        notes::save(&dir, &note).unwrap();
        notes::save(
            &dir,
            &notes::note("server", "0.6.12", "server/src/mail.rs", 89, "", &[]),
        )
        .unwrap();
        assert_eq!(note_names(&dir).len(), 2);

        let (base, asked) = receiver(204);
        upload(&dir, &base);
        let first = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(first.starts_with("POST /crash HTTP/1.1"), "{first}");
        assert!(
            [&first, &second]
                .iter()
                .any(|request| request.ends_with(&note.to_string()))
        );
        assert!(note_names(&dir).iter().all(|name| name.ends_with(".sent")));

        // Falling over at the same line again today writes nothing and sends nothing.
        notes::save(&dir, &note).unwrap();
        upload(&dir, &base);
        assert_eq!(note_names(&dir).len(), 2);
        assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn a_note_waits_while_the_receiver_is_away_and_goes_for_good_when_refused() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        notes::save(&dir, &notes::note("rune", "0.6.12", "src/a.rs", 1, "", &[])).unwrap();
        let gone = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        upload(&dir, &format!("http://{gone}"));
        assert!(note_names(&dir)[0].ends_with(".json"));
        let (limited, _asked) = receiver(429);
        upload(&dir, &limited);
        assert!(note_names(&dir)[0].ends_with(".json"));
        let (refused, _asked) = receiver(400);
        upload(&dir, &refused);
        assert!(note_names(&dir)[0].ends_with(".sent"));
    }

    #[test]
    fn old_markers_and_stale_notes_are_cleared() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        let today = notes::today();
        fs::write(dir.join(format!("{}-00.sent", today - 1)), "").unwrap();
        fs::write(dir.join(format!("{today}-01.sent")), "").unwrap();
        fs::write(dir.join(format!("{}-02.json", today - 8)), "{}").unwrap();
        let (base, asked) = receiver(204);
        upload(&dir, &base);
        assert_eq!(note_names(&dir), [format!("{today}-01.sent")]);
        assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn switched_off_nothing_is_written_kept_or_sent() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        notes::save(&dir, &notes::note("rune", "0.6.12", "src/a.rs", 1, "", &[])).unwrap();
        assert!(enabled(&dir));
        set_enabled(&dir, false).unwrap();
        assert!(!enabled(&dir));
        assert_eq!(names(&dir), ["off"]);

        // Something written by an older program while off still doesn't leave.
        fs::write(dir.join(format!("{}-03.json", notes::today())), "{}").unwrap();
        let (base, asked) = receiver(204);
        upload(&dir, &base);
        assert_eq!(names(&dir), ["off"]);
        assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());

        set_enabled(&dir, true).unwrap();
        set_enabled(&dir, true).unwrap();
        assert!(enabled(&dir) && names(&dir) == ["on"]);
    }

    #[test]
    fn switching_off_after_reading_a_note_prevents_the_request() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        set_enabled(&dir, true).unwrap();
        notes::save(&dir, &notes::note("rune", "0.6.12", "src/a.rs", 1, "", &[])).unwrap();
        let (base, asked) = receiver(204);
        let (ready, paused) = mpsc::channel();
        let (resume, proceed) = mpsc::channel();
        let uploading_dir = dir.clone();
        let uploader = std::thread::spawn(move || {
            BEFORE_SEND.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    ready.send(()).unwrap();
                    proceed.recv_timeout(Duration::from_secs(5)).unwrap();
                }));
            });
            upload(&uploading_dir, &base);
        });

        // The note is in memory, but no request has started yet.
        paused.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(enabled(&dir));
        set_enabled(&dir, false).unwrap();
        assert!(!enabled(&dir));
        assert_eq!(names(&dir), ["off"]);
        resume.send(()).unwrap();
        uploader.join().unwrap();

        // The receiver records requests before replying, so completion needs no extra wait.
        assert!(matches!(asked.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert_eq!(names(&dir), ["off"]);
    }

    #[test]
    fn the_switch_follows_the_file_and_stays_put_when_it_cannot_be_written() {
        let home = tempfile::tempdir().unwrap();
        let initial = default_enabled();
        let mut s = crate::model::State {
            crash_dir: Some(dir(home.path())),
            crash_reports: initial,
            ..Default::default()
        };
        toggle(&mut s);
        assert_eq!(s.crash_reports, !initial);
        assert_eq!(enabled(&dir(home.path())), !initial);
        toggle(&mut s);
        assert_eq!(s.crash_reports, initial);
        assert_eq!(enabled(&dir(home.path())), initial);
        // A folder that can't be made: the switch doesn't claim to have changed.
        fs::write(home.path().join("blocked"), "").unwrap();
        s.crash_dir = Some(home.path().join("blocked/crashes"));
        toggle(&mut s);
        assert_eq!(s.crash_reports, initial);
        s.crash_dir = None;
        toggle(&mut s);
        assert_eq!(s.crash_reports, initial);
    }
}
