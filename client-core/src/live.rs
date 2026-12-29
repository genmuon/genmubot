//! A Space page or table kept open with the server so several people can type at once
//! (docs/space.md). Two threads: one asks the server for news again and again, the
//! other posts what was typed here. The view reads and changes `Shared::replica` under the lock,
//! then calls [`Link::changed`]; [`Link::news`] says whether something arrived since it last asked.
use crate::{api::Coded, Api};
use genmubot_collab::live::Replica;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
pub struct Shared {
    /// `None` until joined.
    pub replica: Option<Replica>,
    /// Where the document is; changes when someone renames or moves it.
    pub path: String,
    /// Deleted on the server.
    pub gone: bool,
    /// The last thing that went wrong, in a sentence, for the view to show.
    pub error: Option<String>,
    // What the last poll said about saving. A post that goes through says nothing about that.
    unsaved: Option<String>,
    cursor: Option<Value>,
    dirty: bool,
    reset: bool,
    closing: bool,
    // A join already in flight must finish before the sender can leave.
    joining: bool,
    finished: bool,
    /// What the next link took over from this one ([`Link::keep`]), should it get lost.
    taken: Option<Value>,
}

impl Shared {
    /// A delayed edit can still be applied while this document is joined and writable.
    pub fn writable_replica(&mut self) -> Option<&mut Replica> {
        if self.gone || self.reset {
            return None;
        }
        self.replica.as_mut().filter(|replica| replica.writable)
    }
}

pub struct Link {
    pub shared: Arc<Mutex<Shared>>,
    wake: Arc<Condvar>,
    news: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    on_news: Option<Arc<dyn Fn() + Send + Sync>>,
    client: String,
    /// `None` for a detached one, which has no session to end.
    api: Option<Api>,
    /// As the app left it when it quit, not opened in this run yet.
    restored: bool,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("client", &self.client)
            .finish()
    }
}

/// Company space documents are kept by the team entry (docs/space.md): `company/…`
/// goes to `/team/space` without its first part.
fn route(path: &str) -> (&'static str, &str) {
    match path.strip_prefix("company/") {
        Some(rest) => ("/team/space", rest),
        None => ("/space", path),
    }
}

fn query(pairs: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://local/").expect("a fixed url");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().to_owned()
}

const CLOSE_RETRIES: u32 = 3;

/// The server answered and will not take it, unlike one out of reach or only busy.
fn refused(status: u16) -> bool {
    (400..500).contains(&status) && !matches!(status, 408 | 409 | 429)
}

fn backoff_delay(failures: u32) -> Duration {
    Duration::from_secs(1 << failures.saturating_sub(1).min(3))
}

/// Waits a little longer after each failure, up to 8 seconds.
fn backoff(failures: &mut u32) {
    *failures += 1;
    std::thread::sleep(backoff_delay(*failures));
}

/// Tolerate one transient poll glitch before surfacing `Shared::error`, retrying after 1 second.
/// Returns `None` without recording an error or sleeping when the link is closing or finished.
fn record_poll_error(
    shared: &Mutex<Shared>,
    error: String,
    failures: &mut u32,
) -> Option<(bool, Duration)> {
    let mut s = shared.lock().unwrap();
    if s.closing || s.finished {
        return None;
    }
    *failures = failures.saturating_add(1);
    let delay = backoff_delay(*failures);
    if *failures >= 2 {
        s.error = Some(error);
        Some((true, delay))
    } else {
        Some((false, delay))
    }
}

fn moved_path(path: &str, moved: &str) -> String {
    if path.starts_with("company/") {
        format!("company/{moved}")
    } else {
        moved.to_owned()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PostOutcome {
    Done { wake_all: bool, notify_ui: bool },
    RetryBackoff,
}

fn apply_post_reply(
    s: &mut Shared,
    sent_gen: &str,
    reply: Coded,
    retries: &mut SendRetries,
) -> PostOutcome {
    let Some(replica) = s.replica.as_mut() else {
        return PostOutcome::Done {
            wake_all: false,
            notify_ui: false,
        };
    };
    if replica.cursor().0 != sent_gen {
        return PostOutcome::Done {
            wake_all: false,
            notify_ui: false,
        };
    }
    match reply {
        Ok(reply) if reply["reset"].as_bool() == Some(true) => {
            replica.unposted();
            s.reset = true;
            s.dirty = retries.after_refusal(s.closing);
            PostOutcome::Done {
                wake_all: true,
                notify_ui: false,
            }
        }
        Ok(_) => {
            replica.posted();
            retries.network_failures = 0;
            let notify_ui = s.error != s.unsaved;
            s.error = s.unsaved.clone();
            PostOutcome::Done {
                wake_all: false,
                notify_ui,
            }
        }
        Err(refusal) => {
            replica.unposted();
            // Closed while the server is out of reach, what was typed waits for it; what the
            // server refuses gets a few more tries.
            s.dirty = !refused(refusal.status) || retries.after_refusal(s.closing);
            s.error = Some(refusal.said);
            PostOutcome::RetryBackoff
        }
    }
}

/// Clear any prior transport error on a clean poll reply, or update to a document-level error.
fn update_poll_error(shared: &mut Shared, news_error: Option<String>) -> bool {
    shared.unsaved = news_error.clone();
    if shared.error != news_error {
        shared.error = news_error;
        true
    } else {
        false
    }
}

#[derive(Default)]
struct SendRetries {
    network_failures: u32,
    close_refusals: u32,
}

impl SendRetries {
    fn after_refusal(&mut self, closing: bool) -> bool {
        if !closing {
            return true;
        }
        if self.close_refusals >= CLOSE_RETRIES {
            return false;
        }
        self.close_refusals += 1;
        true
    }
}

impl Link {
    /// A document only this client has, already joined: for scenes and tests.
    pub fn detached(path: &str, replica: Replica) -> Link {
        Link {
            shared: Arc::new(Mutex::new(Shared {
                path: path.to_owned(),
                replica: Some(replica),
                ..Shared::default()
            })),
            wake: Arc::new(Condvar::new()),
            news: Arc::new(AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            on_news: None,
            client: "here".into(),
            api: None,
            restored: false,
        }
    }

    /// The document at `path` with what was typed in it, as [`Link::keep`] left it when the app
    /// quit: to be opened again like one whose session ended.
    pub fn restored(path: &str, kept: &Value) -> Result<Link, String> {
        let mut link = Link::detached(path, Replica::restore(kept)?);
        link.restored = true;
        Ok(link)
    }

    /// A detached document with a wake callback invoked by [`Link::notify_news`]: for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn detached_with_wake(
        path: &str,
        replica: Replica,
        on_news: Arc<dyn Fn() + Send + Sync>,
    ) -> Link {
        Link {
            shared: Arc::new(Mutex::new(Shared {
                path: path.to_owned(),
                replica: Some(replica),
                ..Shared::default()
            })),
            wake: Arc::new(Condvar::new()),
            news: Arc::new(AtomicBool::new(false)),
            on_news: Some(on_news),
            client: "here".into(),
            api: None,
            restored: false,
        }
    }

    /// Signals that news arrived and invokes any registered wake callback: for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn notify_news(&self) {
        self.news.store(true, Ordering::Relaxed);
        if let Some(wake) = &self.on_news {
            wake();
        }
    }

    /// Opens `path` (a page or table in the space) as `name`, the name shown by this caret,
    /// invoking `on_news` whenever remote changes or document state transitions arrive. When the
    /// session of `before` ended, this link goes on with what it had not sent.
    pub fn open_with_wake(
        api: Api,
        path: &str,
        name: &str,
        on_news: Arc<dyn Fn() + Send + Sync>,
        before: Option<&Link>,
    ) -> Link {
        // Joined again as after the server started again, which sends what was typed.
        let replica = before.and_then(|link| {
            let mut s = link.shared.lock().unwrap();
            if let Some(replica) = &s.replica {
                s.taken = replica.keep(None);
                return s.replica.take();
            }
            Replica::restore(s.taken.as_ref()?).ok()
        });
        let again = replica.is_some();
        let link = Link {
            shared: Arc::new(Mutex::new(Shared {
                path: path.to_owned(),
                replica,
                reset: again,
                dirty: again,
                ..Shared::default()
            })),
            wake: Arc::new(Condvar::new()),
            news: Arc::new(AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            on_news: Some(on_news.clone()),
            client: uuid::Uuid::new_v4().to_string(),
            api: Some(api.clone()),
            restored: false,
        };
        let news = link.news.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            news.store(true, Ordering::Relaxed);
            on_news();
        });
        let (shared, poller, client, name) = (
            link.shared.clone(),
            api.for_poll(),
            link.client.clone(),
            name.to_owned(),
        );
        let wake = link.wake.clone();
        let told = notify.clone();
        std::thread::spawn(move || {
            let mut failures = 0;
            let mut join_failures = 0;
            let mut join_refusals = 0;
            loop {
                let (path, after) = {
                    let mut s = shared.lock().unwrap();
                    loop {
                        if s.gone || s.finished {
                            return;
                        }
                        let needs_rejoin = s.reset && s.replica.is_some() && s.dirty;
                        // The closing sender can still get a reset from its final post.
                        if s.closing && !needs_rejoin {
                            s = wake.wait(s).unwrap();
                            continue;
                        }
                        if s.closing && join_refusals >= CLOSE_RETRIES {
                            s.dirty = false;
                            wake.notify_all();
                            continue;
                        }
                        let after = s
                            .replica
                            .as_ref()
                            .filter(|_| !s.reset)
                            .map(Replica::poll_query);
                        s.joining = after.is_none();
                        break (s.path.clone(), after);
                    }
                };
                let (root, at) = route(&path);
                let base = [("path", at), ("client", &client), ("name", &name)];
                let Some(after) = after else {
                    // Joining again, this finds it wherever it was moved meanwhile.
                    let last = shared
                        .lock()
                        .unwrap()
                        .replica
                        .as_ref()
                        .map(|r| r.at.clone());
                    let body = json!({"path": at, "client": client, "name": name, "at": last});
                    let reply = poller.post_slow_coded(&format!("{root}/live/join"), body, 15);
                    let mut s = shared.lock().unwrap();
                    s.joining = false;
                    if reply
                        .as_ref()
                        .is_ok_and(|reply| reply["gone"].as_bool() == Some(true))
                    {
                        s.gone = true;
                        drop(s);
                        wake.notify_all();
                        told();
                        return;
                    }
                    let answered = reply.as_ref().err().is_none_or(|no| refused(no.status));
                    let reply = reply.map_err(|no| no.said);
                    let done = reply.and_then(|reply| {
                        match s.replica.as_mut() {
                            Some(replica) => replica.rejoin(&reply),
                            None => Replica::join(&reply).map(|r| s.replica = Some(r)),
                        }?;
                        if let Some(now) = reply["at"]["path"].as_str() {
                            s.path = moved_path(&path, now);
                        }
                        Ok(())
                    });
                    if done.is_ok() {
                        s.reset = false;
                        // Send what was typed here to the new document.
                        s.dirty = true;
                        join_failures = 0;
                        join_refusals = 0;
                        failures = 0;
                    }
                    let failed = done.is_err();
                    join_refusals += u32::from(failed && answered);
                    s.error = done.err();
                    s.unsaved = None;
                    drop(s);
                    wake.notify_all();
                    told();
                    if failed {
                        backoff(&mut join_failures);
                    }
                    continue;
                };
                let mut pairs: Vec<(&str, &str)> = base.to_vec();
                pairs.extend(after.iter().map(|(k, v)| (*k, v.as_str())));
                match poller.get_slow(&format!("{root}/live/poll?{}", query(&pairs)), 30) {
                    Ok(reply) => {
                        failures = 0;
                        let mut s = shared.lock().unwrap();
                        let Some(replica) = s.replica.as_mut() else {
                            continue;
                        };
                        let news = replica.polled(&reply);
                        if let Some(moved) = &news.moved {
                            s.path = moved_path(&path, moved);
                        }
                        s.gone |= news.gone;
                        s.reset |= news.reset;
                        let error_changed = update_poll_error(&mut s, news.error.clone());
                        let quiet = news == Default::default() && !error_changed;
                        drop(s);
                        if !quiet {
                            wake.notify_all();
                            told();
                        }
                    }
                    Err(error) => {
                        let Some((surface, delay)) =
                            record_poll_error(&shared, error, &mut failures)
                        else {
                            continue;
                        };
                        if surface {
                            told();
                        }
                        std::thread::sleep(delay);
                    }
                }
            }
        });
        let (shared, wake, client) = (link.shared.clone(), link.wake.clone(), link.client.clone());
        std::thread::spawn(move || {
            let mut retries = SendRetries::default();
            loop {
                let (path, sent_gen, body) = {
                    let mut s = shared.lock().unwrap();
                    loop {
                        if s.gone {
                            return;
                        }
                        // Its session takes nothing any more.
                        if s.closing && !api.is_current() {
                            s.dirty = false;
                        }
                        if s.dirty && s.replica.is_some() && !s.reset {
                            break;
                        }
                        if s.closing && !s.joining && (!s.dirty || s.replica.is_none()) {
                            // Leave after the last update or when the retry budget runs out.
                            s.finished = true;
                            let (root, at) = route(&s.path);
                            let url = format!("{root}/live/leave");
                            let mut body = json!({"path": at, "client": client});
                            if let Some(replica) = &s.replica {
                                let (generation, after) = replica.cursor();
                                body["generation"] = generation.into();
                                body["after"] = after.into();
                            }
                            drop(s);
                            wake.notify_all();
                            let _ = api.post(&url, body);
                            return;
                        }
                        s = wake.wait(s).unwrap();
                    }
                    s.dirty = false;
                    let cursor = s.cursor.take();
                    let path = s.path.clone();
                    let (sent_gen, body) = match s.replica.as_mut() {
                        Some(r) => (r.cursor().0.to_owned(), r.outgoing(cursor)),
                        None => (String::new(), None),
                    };
                    (path, sent_gen, body)
                };
                let Some(body) = body else { continue };
                let (root, at) = route(&path);
                let at = format!(
                    "{root}/live?{}",
                    query(&[("path", at), ("client", &client)])
                );
                let reply = api.post_slow_coded(&at, body, 15);
                let mut s = shared.lock().unwrap();
                match apply_post_reply(&mut s, &sent_gen, reply, &mut retries) {
                    PostOutcome::Done {
                        wake_all,
                        notify_ui,
                    } => {
                        drop(s);
                        if wake_all {
                            wake.notify_all();
                        }
                        if notify_ui {
                            notify();
                        }
                    }
                    PostOutcome::RetryBackoff => {
                        drop(s);
                        notify();
                        backoff(&mut retries.network_failures);
                    }
                }
            }
        });
        link
    }

    /// Whether its session lasts. The document of one that ended is opened again from it
    /// ([`Link::open_with_wake`]).
    pub fn is_current(&self) -> bool {
        !self.restored && self.api.as_ref().is_none_or(Api::is_current)
    }

    /// Leaves, which takes this caret away for everyone else, once what was typed here is sent.
    /// A document closed is opened again as one whose session ended is.
    pub fn close(&self) {
        self.shared.lock().unwrap().closing = true;
        self.wake.notify_all();
    }

    pub fn closed(&self) -> bool {
        self.shared.lock().unwrap().closing
    }

    /// Whether something typed here is not known to be on the server.
    pub fn unsent(&self) -> bool {
        let s = self.shared.lock().unwrap();
        s.replica.as_ref().is_some_and(Replica::unsent)
    }

    /// What was typed here and is not known to be on the server, for [`Link::restored`]
    /// ([`Replica::keep`]).
    pub fn keep(&self, typed: Option<(&str, &str)>) -> Option<Value> {
        let s = self.shared.lock().unwrap();
        match &s.replica {
            Some(replica) => replica.keep(typed),
            None => s.taken.clone(),
        }
    }

    /// Changes with what [`Link::keep`] says; 0 when it says nothing.
    pub fn unsent_mark(&self) -> u64 {
        let s = self.shared.lock().unwrap();
        match &s.replica {
            Some(replica) => replica.unsent_mark(),
            None => s.taken.is_some().into(),
        }
    }

    /// Whether what was typed here cannot be sent: the document is deleted or read-only now, or
    /// the server refused it to the end.
    pub fn stuck(&self) -> bool {
        let s = self.shared.lock().unwrap();
        s.replica.as_ref().is_some_and(|replica| {
            (s.gone || self.is_current() && (s.finished || !replica.writable)) && replica.unsent()
        })
    }

    /// Whether news arrived since the last time this was asked: draw again.
    pub fn news(&self) -> bool {
        self.news.swap(false, Ordering::Relaxed)
    }

    /// After typing into `shared.replica`, or with the caret where it is now.
    pub fn changed(&self, cursor: Option<Value>) {
        let mut s = self.shared.lock().unwrap();
        s.dirty = true;
        if cursor.is_some() {
            s.cursor = cursor;
        }
        drop(s);
        self.wake.notify_all();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_post_reply, record_poll_error, update_poll_error, PostOutcome, SendRetries, Shared,
        CLOSE_RETRIES,
    };
    use crate::api::{Coded, Refusal};
    use genmubot_collab::live::Replica;
    use serde_json::{json, Value};
    use std::sync::Mutex;
    use std::time::Duration;

    fn join(generation: &str) -> Value {
        json!({
            "kind": "page",
            "writable": true,
            "state": "AAA=",
            "generation": generation,
            "seq": 0,
            "peers": []
        })
    }

    #[test]
    fn a_closed_document_is_sent_whenever_the_server_is_back() {
        let mut shared = Shared {
            replica: Some(Replica::join(&join("gen")).unwrap()),
            closing: true,
            ..Shared::default()
        };
        let mut retries = SendRetries::default();
        // Out of reach, or holding the folder the document is in.
        let away: fn() -> Refusal = || "offline".into();
        let held: fn() -> Refusal = || Refusal {
            said: "busy".into(),
            code: None,
            status: 409,
        };
        for wait in [away, held] {
            for _ in 0..3 * CLOSE_RETRIES {
                shared.dirty = false;
                let then = apply_post_reply(&mut shared, "gen", Err(wait()), &mut retries);
                assert_eq!(then, PostOutcome::RetryBackoff);
                assert!(shared.dirty, "still to be sent");
                retries.network_failures += 1;
            }
        }
        // Refused, or reset again and again, it is given up in the end.
        let refuse: fn() -> Coded = || {
            Err(Refusal {
                said: "no".into(),
                code: None,
                status: 403,
            })
        };
        let reset: fn() -> Coded = || Ok(json!({"reset": true}));
        for answer in [refuse, reset] {
            let mut retries = SendRetries::default();
            for again in (0..=CLOSE_RETRIES).rev() {
                apply_post_reply(&mut shared, "gen", answer(), &mut retries);
                assert_eq!(shared.dirty, again > 0, "{:?}", answer());
            }
        }
    }

    #[test]
    fn poll_error_tolerates_first_transient_glitch_and_surfaces_on_second() {
        let shared = Mutex::new(Shared::default());
        let mut failures = 0;

        let (surface_first, delay_first) =
            record_poll_error(&shared, "transient glitch".into(), &mut failures).unwrap();
        assert!(!surface_first);
        assert_eq!(delay_first, Duration::from_secs(1));
        assert_eq!(failures, 1);
        assert!(shared.lock().unwrap().error.is_none());

        let (surface_second, delay_second) =
            record_poll_error(&shared, "still offline".into(), &mut failures).unwrap();
        assert!(surface_second);
        assert_eq!(delay_second, Duration::from_secs(2));
        assert_eq!(failures, 2);
        assert_eq!(
            shared.lock().unwrap().error.as_deref(),
            Some("still offline")
        );
    }

    #[test]
    fn poll_error_short_circuits_when_closing_or_finished() {
        for (closing, finished) in [(true, false), (false, true), (true, true)] {
            let shared = Mutex::new(Shared {
                closing,
                finished,
                ..Shared::default()
            });
            let mut failures = 1;
            assert_eq!(
                record_poll_error(&shared, "aborted on close".into(), &mut failures),
                None
            );
            assert_eq!(failures, 1);
            assert!(shared.lock().unwrap().error.is_none());
        }
    }

    #[test]
    fn poll_success_clears_prior_error_and_signals_change() {
        let mut shared = Shared {
            error: Some("stale disconnect".into()),
            ..Shared::default()
        };

        assert!(update_poll_error(&mut shared, None));
        assert!(shared.error.is_none());
        assert!(!update_poll_error(&mut shared, None));

        assert!(update_poll_error(&mut shared, Some("doc error".into())));
        assert_eq!(shared.error.as_deref(), Some("doc error"));
        assert!(update_poll_error(&mut shared, None));
        assert!(shared.error.is_none());
    }

    /// Moving the caret posts too, and says nothing about the page the server cannot save.
    #[test]
    fn a_post_that_goes_through_keeps_what_the_server_says_about_saving() {
        use super::{apply_post_reply, PostOutcome};
        use genmubot_collab::live::Replica;
        use serde_json::json;

        let joined = json!({"kind": "page", "writable": true, "state": "AAA=", "generation": "g"});
        let mut shared = Shared {
            replica: Some(Replica::join(&joined).unwrap()),
            ..Shared::default()
        };
        let mut retries = SendRetries::default();
        let mut post =
            |shared: &mut Shared, reply| apply_post_reply(shared, "g", reply, &mut retries);
        let done = |notify_ui| PostOutcome::Done {
            wake_all: false,
            notify_ui,
        };
        let ok = || Ok(json!({"ok": true}));

        assert!(update_poll_error(&mut shared, Some("too long".into())));
        assert_eq!(post(&mut shared, ok()), done(false));
        assert_eq!(shared.error.as_deref(), Some("too long"));
        // Out of reach for a moment, then back: still not saved.
        post(&mut shared, Err("offline".into()));
        assert_eq!(shared.error.as_deref(), Some("offline"));
        assert_eq!(post(&mut shared, ok()), done(true));
        assert_eq!(shared.error.as_deref(), Some("too long"));
        // Saved.
        assert!(update_poll_error(&mut shared, None));
        assert_eq!(post(&mut shared, ok()), done(false));
        assert_eq!(shared.error, None);
    }

    #[test]
    fn moved_path_preserves_company_prefix_without_corrupting_short_names() {
        use super::moved_path;
        assert_eq!(moved_path("company/c", "renamed"), "company/renamed");
        assert_eq!(
            moved_path("company/company/doc", "team/doc2"),
            "company/team/doc2"
        );
        assert_eq!(moved_path("notes/c", "notes/renamed"), "notes/renamed");
    }

    #[test]
    fn stale_generation_post_reply_is_ignored_after_rejoin() {
        let mut replica = Replica::join(&join("gen-1")).unwrap();
        let sent_gen = replica.cursor().0.to_owned();
        assert!(replica
            .outgoing(Some(json!({"anchor": 0, "head": 0})))
            .is_some());
        // Simulate a poll-driven rejoin to a newer document generation while POST was in flight.
        replica.rejoin(&join("gen-2")).unwrap();
        assert_eq!(replica.cursor().0, "gen-2");

        let mut shared = Shared {
            path: "notes/doc".into(),
            replica: Some(replica),
            ..Shared::default()
        };
        let mut retries = SendRetries::default();

        // Stale reset, ok, and error replies from gen-1 must not touch gen-2 state.
        assert_eq!(
            apply_post_reply(
                &mut shared,
                &sent_gen,
                Ok(json!({"reset": true})),
                &mut retries
            ),
            PostOutcome::Done {
                wake_all: false,
                notify_ui: false,
            }
        );
        assert!(!shared.reset && !shared.dirty && shared.error.is_none());

        assert_eq!(
            apply_post_reply(
                &mut shared,
                &sent_gen,
                Ok(json!({"ok": true})),
                &mut retries
            ),
            PostOutcome::Done {
                wake_all: false,
                notify_ui: false,
            }
        );
        assert!(!shared.reset && !shared.dirty && shared.error.is_none());

        assert_eq!(
            apply_post_reply(
                &mut shared,
                &sent_gen,
                Err("network timeout".into()),
                &mut retries,
            ),
            PostOutcome::Done {
                wake_all: false,
                notify_ui: false,
            }
        );
        assert!(!shared.reset && !shared.dirty && shared.error.is_none());
        assert_eq!(retries.network_failures, 0);
    }
}
