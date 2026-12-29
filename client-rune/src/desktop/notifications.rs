//! Desktop completion notifications. `/bots` is observed independently of any open window or
//! chat tab. Observation is pure; native submission is an explicit, separate operation.

use genmubot_client_core::i18n::{t, t_server};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub enabled: bool,
    pub show_preview: bool,
}

/// An app-internal destination, never an executable command or external URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub bot: String,
    /// An empty tab names the main conversation; no tab is a Bot-wide notice.
    pub tab: Option<String>,
}

impl Target {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.bot)
            && self
                .tab
                .as_deref()
                .is_none_or(|tab| tab.is_empty() || valid_id(tab))
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: String,
    pub title: String,
    pub body: String,
    pub target: Target,
    /// The Bot newly waits on something; what that is decides about the reply ([`offer_answer`]).
    pub asks: bool,
    /// What words typed into the notification are for. None leaves only the click.
    pub reply: Option<Reply>,
}

/// No backend session has this number. Each account's backend counts its own sessions, so an old
/// number may be another account's current one.
pub const ENDED: u32 = u32::MAX;

/// The longest question answered from a notification, in Latin letters; the rest of a longer one
/// would be answered unseen.
const SHOWN_WHOLE: usize = 80;

/// How much room words take, counting anything beyond ASCII as a wide character.
fn room(words: &str) -> usize {
    words
        .chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

/// Words typed into a notification go to its target, on the backend session it came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// [`ENDED`] once that session is over.
    pub session: u32,
    /// The question the words answer; None is an ordinary message after a finished reply.
    pub question: Option<String>,
}

/// Lets the notice of a waiting Bot take the answer, when one plain question is all it waits on.
/// `waiting` reads the raw waiting list; it is asked only when the answer can matter.
///
/// An approval beside the question, a key or a command to run, several questions or a list this
/// cannot account for leave the click alone. So do choices: they are how a Bot confirms a send,
/// a deletion or a payment that has no approval card. The question must also be readable in the
/// notification, whole, so none is answered with previews off.
pub fn offer_answer(
    notice: &mut Notice,
    session: u32,
    bot: &Value,
    preferences: Preferences,
    waiting: impl FnOnce() -> Value,
) {
    if !notice.asks
        || !preferences.show_preview
        || bot["pending_actions"].as_u64() != Some(1)
        || bot["members"].is_array()
    {
        return;
    }
    let waiting = waiting();
    let id = notice.target.bot.as_str();
    let (Some(actions), Some(questions)) = (
        waiting["actions"].as_array(),
        waiting["questions"].as_array(),
    ) else {
        return;
    };
    let of_bot = |row: &&Value| row["bot_id"] == id || row["home"] == id;
    let mut mine = questions.iter().filter(of_bot);
    let (Some(card), None) = (mine.next(), mine.next()) else {
        return;
    };
    if actions.iter().any(|row| of_bot(&row))
        || card["bot_id"] != id
        || card["home"] != id
        || !card["source"].is_null()
        || card["status"] != "pending"
    {
        return;
    }
    let Some([question]) = card["request"]["body"]["questions"]
        .as_array()
        .map(Vec::as_slice)
    else {
        return;
    };
    if !question["options"].as_array().is_none_or(Vec::is_empty)
        || ["secret", "secret_fields", "command", "connector"]
            .iter()
            .any(|key| !question[*key].is_null())
    {
        return;
    }
    // The card's own redaction, as the conversation shows it.
    let shown = crate::presentation::waiting_questions(&waiting["questions"]);
    let Some(words) = shown
        .iter()
        .find(|row| row["id"] == card["id"])
        .and_then(|row| row["request"]["body"]["questions"][0]["question"].as_str())
        .map(str::trim)
        .filter(|words| !words.is_empty() && !words.contains('\n') && room(words) <= SHOWN_WHOLE)
    else {
        return;
    };
    let (Some(question), Some(tab)) = (card["id"].as_str(), card["thread"].as_str()) else {
        return;
    };
    notice.body = plain(words, SHOWN_WHOLE);
    notice.target.tab = Some(tab.to_owned());
    notice.reply = Some(Reply {
        session,
        question: Some(question.to_owned()),
    });
}

/// Read the same per-reader transitions for the native banner and the
/// desktop face. Neither a busy flag nor a task ending implies a new reply.
#[derive(Default)]
pub(crate) struct Activity {
    latest: Option<u64>,
    waiting: u64,
}

impl Activity {
    pub(crate) fn observe(&mut self, bot: &Value) -> (bool, bool) {
        let pending = bot["pending_actions"].as_u64().unwrap_or(0);
        let asks = pending > self.waiting;
        self.waiting = pending;
        // Reading on another device may lower the newest unread id. Don't
        // treat an older reply as new a second time.
        let cursor = bot["unread_cursor"].as_u64().unwrap_or(0);
        let latest = self.latest.get_or_insert(cursor);
        let done = cursor > *latest && bot["unread"] == true;
        *latest = (*latest).max(cursor);
        (asks, done)
    }
}

pub struct Observer {
    instance: String,
    session: u32,
    activity: HashMap<String, Activity>,
    /// The newest widget reminder already taken in, so each is shown once.
    reminded: u64,
    seeded: bool,
    focused: bool,
    sequence: u64,
}

impl Default for Observer {
    fn default() -> Self {
        Self {
            // The OS keeps old banners after exit. Never let their identifiers collide
            // with a different profile, launch or observer in this process.
            instance: genmubot_client_core::api::Api::request_id(),
            session: 0,
            activity: HashMap::new(),
            reminded: 0,
            seeded: false,
            // Suppress notices until the UI supplies a focus snapshot.
            focused: true,
            sequence: 0,
        }
    }
}

impl Observer {
    /// Call when the owned backend generation changes, before observing its first snapshot.
    pub fn reset(&mut self, session: u32) {
        self.session = session;
        self.activity.clear();
        self.reminded = 0;
        self.seeded = false;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// Defends against a late response from the previous backend generation.
    pub fn observe_for(
        &mut self,
        session: u32,
        bots: &[Value],
        preferences: Preferences,
    ) -> Vec<Notice> {
        if session != self.session {
            return Vec::new();
        }
        self.observe(bots, preferences)
    }

    /// Pass complete, successful `/bots` snapshots, including while the window is closed.
    /// Disabled or focused observation still consumes transitions, so enabling notifications
    /// or hiding a window never replays earlier completions.
    pub fn observe(&mut self, bots: &[Value], preferences: Preferences) -> Vec<Notice> {
        let mut seen = HashSet::new();
        let mut notices = Vec::new();
        let mut newest = self.reminded;
        for bot in bots {
            let Some(id) = bot["id"].as_str().filter(|id| valid_id(id)) else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let name = plain(bot["name"].as_str().unwrap_or("Genmubot"), 120);
            // What a widget's schedule had to say. Wanted with the app in front as well: the
            // widget itself may well be closed. Their numbers run across all bots.
            for reminder in bot["reminders"].as_array().into_iter().flatten() {
                let number = reminder["seq"].as_u64().unwrap_or(0);
                if number <= self.reminded {
                    continue;
                }
                newest = newest.max(number);
                if !self.seeded || !preferences.enabled {
                    continue;
                }
                let words = [&reminder["title"], &reminder["body"]]
                    .iter()
                    .filter_map(|text| text.as_str())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                notices.push(Notice {
                    id: self.next_id(id),
                    title: name.clone(),
                    body: if preferences.show_preview {
                        plain(&words, 500)
                    } else {
                        String::new()
                    },
                    target: Target {
                        bot: id.to_owned(),
                        tab: None,
                    },
                    asks: false,
                    reply: None,
                });
            }
            let activity = self.activity.entry(id.to_owned()).or_default();
            let (asks, done) = activity.observe(bot);
            if !self.seeded || !(asks || done) || !preferences.enabled || self.focused {
                continue;
            }
            let body = if asks {
                t("需要你", &[])
            } else if !preferences.show_preview {
                String::new()
            } else {
                let preview = bot["unread_preview"].as_str().unwrap_or("");
                if bot["unread_failed"] == true || bot["unread_routine_alert"] == true {
                    t_server(preview)
                } else {
                    preview.to_owned()
                }
            };
            let tab = if asks {
                None
            } else {
                bot["unread_tab"].as_str().map(str::to_owned)
            };
            // A room has its own rules for who is spoken to, and next to something that waits
            // for a decision typed words could be read as that decision.
            let reply = (tab.is_some() && activity.waiting == 0 && !bot["members"].is_array())
                .then_some(Reply {
                    session: self.session,
                    question: None,
                });
            notices.push(Notice {
                id: self.next_id(id),
                title: name,
                body: plain(&body, 500),
                target: Target {
                    bot: id.to_owned(),
                    tab,
                },
                asks,
                reply,
            });
        }
        self.activity.retain(|id, _| seen.contains(id));
        self.reminded = newest;
        self.seeded = true;
        notices
    }

    fn next_id(&mut self, bot: &str) -> String {
        self.sequence = self.sequence.wrapping_add(1);
        format!(
            "genmubot-{}-{}-{}-{bot}",
            self.instance, self.session, self.sequence
        )
    }
}

pub(crate) fn plain(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .take(limit)
        .collect()
}

pub mod native {
    use super::{Notice, Reply, Target};
    use std::{
        collections::{HashMap, VecDeque},
        sync::{Arc, Mutex, OnceLock},
    };

    #[cfg(all(target_os = "windows", not(test)))]
    const APP_ID: &str = "com.genmuon.genmubot";

    /// Windows shows nothing from an id it does not know. The installer's Start-menu shortcut
    /// carries `APP_ID`. A copy nobody installed names itself for this account, under an id of its
    /// own, so that an installed Genmubot keeps its name, icon and notification settings.
    #[cfg(all(target_os = "windows", not(test)))]
    pub fn set_process_identity() -> Result<(), String> {
        use rune_mac::notify::{Identity, adopt, register};
        let program = std::env::current_exe().unwrap_or_default();
        match unpacked(&program) {
            Some(folder) => {
                let own = Identity::new("com.genmuon.genmubot.portable", "Genmubot");
                register(&own.icon(folder.join("genmubot.png")))
            }
            None => adopt(&Identity::new(APP_ID, "Genmubot")),
        }
        .map_err(|_| "无法注册 Windows 应用通知身份。".into())
    }

    /// The folder of a program that was unpacked and not installed: each installer leaves its
    /// uninstaller beside the program.
    #[cfg(any(target_os = "windows", test))]
    fn unpacked(program: &std::path::Path) -> Option<&std::path::Path> {
        let folder = program.parent()?;
        let installed = ["unins000.exe", "Uninstall.exe"]
            .iter()
            .any(|name| folder.join(name).exists());
        (!installed).then_some(folder)
    }

    /// Submission is not proof that the OS displayed the banner. The OS may suppress it,
    /// the user may deny permission, or the app's packaged identity may be unavailable.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Submission {
        // Platform submission is replaced with an inert result in unit tests.
        #[cfg_attr(test, allow(dead_code))]
        Submitted,
        #[cfg(any(test, not(target_os = "windows")))]
        Unavailable,
    }

    /// What someone did with a notification.
    pub enum Click {
        /// The activation token a Linux desktop hands over with the click, for bringing the
        /// window forward; it is empty elsewhere.
        Open { target: Target, token: String },
        /// The words are private: never log them.
        Reply {
            notice: String,
            target: Target,
            reply: Reply,
            text: String,
        },
    }

    type ClickHandler = Arc<dyn Fn(Click) + Send + Sync>;

    struct Route {
        target: Target,
        reply: Option<Reply>,
        /// Its session is over: a click no longer leads anywhere.
        stale: bool,
    }

    #[derive(Default)]
    struct Routes {
        targets: HashMap<String, Route>,
        order: VecDeque<String>,
        callback: Option<ClickHandler>,
    }

    impl Routes {
        fn insert(&mut self, notice: &Notice) {
            const MAX_ROUTES: usize = 256;
            if !self.targets.contains_key(&notice.id) {
                self.order.push_back(notice.id.clone());
            }
            self.targets.insert(
                notice.id.clone(),
                Route {
                    target: notice.target.clone(),
                    reply: notice.reply.clone(),
                    stale: false,
                },
            );
            while self.order.len() > MAX_ROUTES {
                if let Some(oldest) = self.order.pop_front() {
                    self.targets.remove(&oldest);
                }
            }
        }

        fn click(&self, id: &str, token: String) -> Option<(ClickHandler, Click)> {
            let route = self.targets.get(id).filter(|route| !route.stale)?;
            let target = route.target.clone();
            Some((self.callback.clone()?, Click::Open { target, token }))
        }

        /// Typed words always reach the handler. A banner from before a restart has no route:
        /// its words name no Bot, which the handler reports instead of dropping them.
        fn reply(&self, id: &str, text: String) -> Option<(ClickHandler, Click)> {
            let route = self.targets.get(id);
            let target = route.map(|route| route.target.clone()).unwrap_or(Target {
                bot: String::new(),
                tab: None,
            });
            let click = Click::Reply {
                notice: id.to_owned(),
                target,
                reply: route.and_then(|r| r.reply.clone()).unwrap_or_default(),
                text,
            };
            Some((self.callback.clone()?, click))
        }

        /// Forgets where clicks led. What can still be replied to stays, its session ended, so
        /// words already being typed into it are kept and never sent.
        fn retire(&mut self) {
            self.targets.retain(|_, route| {
                route.stale = true;
                if let Some(reply) = &mut route.reply {
                    reply.session = super::ENDED;
                }
                route.reply.is_some()
            });
            self.order.retain(|id| self.targets.contains_key(id));
        }
    }

    fn routes() -> &'static Mutex<Routes> {
        static ROUTES: OnceLock<Mutex<Routes>> = OnceLock::new();
        ROUTES.get_or_init(|| Mutex::new(Routes::default()))
    }

    #[cfg(all(
        not(test),
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    fn deliver(find: impl FnOnce(&Routes) -> Option<(ClickHandler, Click)>) {
        let click = find(
            &routes()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        // A handler can enqueue UI work; never invoke it while holding the route lock.
        if let Some((callback, click)) = click {
            callback(click);
        }
    }

    /// The text box of a notification that takes a reply.
    #[cfg(all(not(test), any(target_os = "macos", target_os = "windows")))]
    const REPLY: &str = "reply";

    /// Install at launch on the UI thread. This installs a callback without requesting
    /// notification permission. It accepts only routes submitted by this process; external
    /// user-info, action strings and old notifications cannot supply arbitrary destinations.
    /// The UI must additionally check the target bot still exists before navigating to it.
    pub fn install_click_handler(callback: impl Fn(Click) + Send + Sync + 'static) {
        routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .callback = Some(Arc::new(callback));
        #[cfg(all(any(target_os = "macos", target_os = "windows"), not(test)))]
        rune_mac::notify::on_click(|click| match (click.action(), click.input(REPLY)) {
            (Some(REPLY), text) => {
                let text = text.unwrap_or_default().to_owned();
                deliver(|routes| routes.reply(&click.id, text));
            }
            _ => deliver(|routes| routes.click(&click.id, String::new())),
        });
    }

    /// Forget destinations on session reset or shutdown. A stale OS banner then only brings
    /// the application forward and cannot select a removed or different backend's bot.
    pub fn clear_routes() {
        routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retire();
    }

    /// Takes back every notification with a text box when the app quits: nobody would be there
    /// for what is typed into it.
    pub fn withdraw_replies() {
        #[cfg(all(any(target_os = "macos", target_os = "windows"), not(test)))]
        {
            let routes = routes()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let ids: Vec<String> = routes
                .targets
                .iter()
                .filter(|(_, route)| route.reply.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            drop(routes);
            rune_mac::notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }

    /// UI-thread-only focus snapshot. A closed window is unfocused. Keep its result in an
    /// atomic for the background observer rather than calling UI APIs from a worker thread.
    pub fn app_focused() -> bool {
        #[cfg(all(target_os = "macos", not(test)))]
        {
            rune_mac::notify::app_focused()
        }
        #[cfg(all(target_os = "windows", not(test)))]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetWindowThreadProcessId,
            };
            // SAFETY: the window is checked for null before use and `process` is a live local
            // out-param; a stale HWND only makes GetWindowThreadProcessId return 0.
            unsafe {
                let window = GetForegroundWindow();
                if window.is_null() {
                    return false;
                }
                let mut process = 0;
                GetWindowThreadProcessId(window, &mut process);
                process == std::process::id()
            }
        }
        #[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
        {
            false
        }
    }

    /// Must be called only for notices produced while the explicit notification preference
    /// is enabled. On macOS the first post can ask for permission. Tests never call the OS.
    pub fn post(notice: &Notice) -> Result<Submission, String> {
        if !notice.target.is_valid()
            || notice.id.is_empty()
            || notice.id.len() > 512
            || notice.id.chars().any(char::is_control)
        {
            return Err("通知目标无效".into());
        }
        #[cfg(all(any(target_os = "macos", target_os = "windows"), not(test)))]
        {
            // Never impersonate PowerShell's notification identity as a fallback on Windows.
            #[cfg(target_os = "macos")]
            if !rune_mac::notify::available() {
                return Ok(Submission::Unavailable);
            }
            routes()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(notice);
            let mut notification =
                rune_mac::notify::Notification::new(&notice.id, &notice.title).body(&notice.body);
            if notice.reply.is_some() {
                let words = |key| genmubot_client_core::i18n::t(key, &[]);
                notification = notification.reply(REPLY, words("写下回复内容…"), words("回复"));
            }
            if rune_mac::notify::post(&notification) {
                return Ok(Submission::Submitted);
            }
            #[cfg(target_os = "macos")]
            return Ok(Submission::Unavailable);
            #[cfg(target_os = "windows")]
            {
                routes()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .targets
                    .remove(&notice.id);
                // Turned off by the person: their choice, not a failure to report.
                let (tell, told) = std::sync::mpsc::channel();
                rune_mac::notify::permission(move |now| {
                    let _ = tell.send(now);
                });
                if told.recv_timeout(std::time::Duration::from_secs(1))
                    == Ok(rune_mac::notify::Permission::Denied)
                {
                    return Ok(Submission::Submitted);
                }
                // OS errors never need the private notification text in application logs.
                Err("系统未接受通知请求".into())
            }
        }
        #[cfg(all(target_os = "linux", not(test)))]
        {
            linux_post(notice)
        }
        #[cfg(any(
            test,
            not(any(target_os = "macos", target_os = "windows", target_os = "linux"))
        ))]
        {
            Ok(Submission::Unavailable)
        }
    }

    /// The desktop's notification service. A click is the notification's `default` action: the
    /// service sends an activation token, then the action, keyed by the id it gave the notice.
    #[cfg(all(target_os = "linux", not(test)))]
    fn linux_post(notice: &Notice) -> Result<Submission, String> {
        use zbus::{blocking::Proxy, zvariant::Value};
        static SERVICE: OnceLock<Option<Proxy<'static>>> = OnceLock::new();
        let Some(service) = SERVICE.get_or_init(linux_service) else {
            return Ok(Submission::Unavailable);
        };
        let open = genmubot_client_core::i18n::t("打开", &[]);
        let hints = HashMap::from([("desktop-entry", Value::from("genmubot"))]);
        let sent: zbus::Result<u32> = service.call(
            "Notify",
            &(
                "Genmubot",
                0u32,
                "genmubot",
                notice.title.as_str(),
                notice.body.as_str(),
                vec!["default", open.as_str()],
                hints,
                -1i32,
            ),
        );
        let Ok(id) = sent else {
            return Ok(Submission::Unavailable);
        };
        routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(&Notice {
                id: id.to_string(),
                ..notice.clone()
            });
        Ok(Submission::Submitted)
    }

    /// The session bus's notification service, with a thread taking its clicks.
    #[cfg(all(target_os = "linux", not(test)))]
    fn linux_service() -> Option<zbus::blocking::Proxy<'static>> {
        let bus = zbus::blocking::Connection::session().ok()?;
        let service = zbus::blocking::Proxy::new(
            &bus,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .ok()?;
        let signals = service.receive_all_signals().ok()?;
        std::thread::spawn(move || {
            let mut tokens = HashMap::new();
            for signal in signals {
                let header = signal.header();
                let Ok((id, value)) = signal.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                match header.member().map(|member| member.as_str()) {
                    Some("ActivationToken") => {
                        tokens.insert(id, value);
                    }
                    // The service may broadcast other apps' clicks; their ids have no route.
                    Some("ActionInvoked") => {
                        let token = tokens.remove(&id).unwrap_or_default();
                        if value == "default" {
                            deliver(|routes| routes.click(&id.to_string(), token));
                        }
                    }
                    _ => {}
                }
            }
        });
        Some(service)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn click_routes_are_bounded_and_ignore_unsubmitted_ids() {
            let mut routes = Routes {
                callback: Some(Arc::new(|_| {})),
                ..Default::default()
            };
            for index in 0..300 {
                routes.insert(&Notice {
                    id: format!("notice-{index}"),
                    title: "test".into(),
                    body: String::new(),
                    target: Target {
                        bot: format!("bot-{index}"),
                        tab: None,
                    },
                    asks: false,
                    reply: (index % 2 == 0).then_some(Reply {
                        session: 7,
                        question: None,
                    }),
                });
            }
            let opened = |routes: &Routes, id: &str| match routes.click(id, String::new())?.1 {
                Click::Open { target, .. } => Some(target.bot),
                Click::Reply { .. } => panic!("a click is not a reply"),
            };
            let replied = |routes: &Routes, id: &str| match routes.reply(id, "hi".into())?.1 {
                Click::Reply {
                    target,
                    reply,
                    text,
                    ..
                } => Some((target.bot, reply.session, text)),
                Click::Open { .. } => panic!("a reply does not open anything"),
            };
            let lost = Some((String::new(), 0, "hi".to_owned()));
            assert!(opened(&routes, "notice-0").is_none());
            assert!(opened(&routes, "unsubmitted").is_none());
            assert_eq!(replied(&routes, "unsubmitted"), lost);
            assert_eq!(opened(&routes, "notice-299").unwrap(), "bot-299");
            assert_eq!(routes.targets.len(), 256);
            // After its session a click leads nowhere, but typed words still say where from.
            routes.retire();
            assert!(opened(&routes, "notice-298").is_none());
            assert_eq!(
                replied(&routes, "notice-298"),
                Some(("bot-298".into(), super::super::ENDED, "hi".into()))
            );
            assert_eq!(replied(&routes, "notice-299"), lost);
            assert_eq!((routes.targets.len(), routes.order.len()), (128, 128));
        }

        #[test]
        fn only_a_copy_without_an_uninstaller_names_itself_to_windows() {
            let folder = tempfile::tempdir().unwrap();
            let program = folder.path().join("GenmubotRune.exe");
            assert_eq!(unpacked(&program), Some(folder.path()));
            assert!(
                include_str!("../../preview-installer.nsi").contains(r"$INSTDIR\Uninstall.exe")
            );
            // The other is the name Inno Setup gives.
            for name in ["Uninstall.exe", "unins000.exe"] {
                let uninstaller = folder.path().join(name);
                std::fs::write(&uninstaller, "").unwrap();
                assert_eq!(unpacked(&program), None, "{name}");
                std::fs::remove_file(uninstaller).unwrap();
            }
        }

        #[test]
        fn tests_cannot_request_permission_or_post_system_notifications() {
            let notice = Notice {
                id: "test".into(),
                title: "test".into(),
                body: String::new(),
                target: Target {
                    bot: "bot-1".into(),
                    tab: None,
                },
                asks: false,
                reply: None,
            };
            assert_eq!(post(&notice).unwrap(), Submission::Unavailable);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn preferences() -> Preferences {
        Preferences {
            enabled: true,
            show_preview: true,
        }
    }

    fn bot(cursor: u64) -> Value {
        json!({"id":"bot-1", "name":"小助手", "unread":cursor > 0, "unread_cursor":cursor,
            "unread_preview":"中文回复"})
    }

    fn observer() -> Observer {
        let mut observer = Observer::default();
        observer.reset(7);
        observer.set_focused(false);
        observer
    }

    #[test]
    fn initial_history_is_seeded_and_completion_notifies_once() {
        let mut observer = observer();
        assert!(observer.observe(&[bot(1)], preferences()).is_empty());
        let notices = observer.observe(&[bot(2)], preferences());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "小助手");
        assert_eq!(notices[0].body, "中文回复");
        assert_eq!(
            notices[0].target,
            Target {
                bot: "bot-1".into(),
                tab: None,
            }
        );
        assert!(observer.observe(&[bot(2)], preferences()).is_empty());
    }

    #[test]
    fn only_a_new_reply_to_this_reader_can_notify_for_a_team_bot() {
        let mut observer = observer();
        let row = |busy: bool, cursor: u64| {
            json!({
                "id":"team", "name":"团队助手", "team":{"role":"admin"},
                "can_change_provider":!busy, "unread":cursor > 0, "unread_cursor":cursor,
                "last_preview":"另一个人的消息", "unread_tab":"review"
            })
        };
        assert!(
            observer
                .observe(&[row(false, 12)], preferences())
                .is_empty()
        );
        assert!(observer.observe(&[row(true, 12)], preferences()).is_empty());
        assert!(
            observer
                .observe(&[row(false, 12)], preferences())
                .is_empty()
        );
        let notices = observer.observe(&[row(false, 15)], preferences());
        assert_eq!(notices.len(), 1);
        assert!(notices[0].body.is_empty());
        assert_eq!(notices[0].target.tab.as_deref(), Some("review"));
        assert!(
            observer
                .observe(&[row(false, 10)], preferences())
                .is_empty()
        );
        assert!(observer.observe(&[row(false, 0)], preferences()).is_empty());
        let mut bookmark = row(false, 0);
        bookmark["unread"] = json!(true);
        assert!(observer.observe(&[bookmark], preferences()).is_empty());
    }

    #[test]
    fn disabled_and_focused_completions_are_consumed_without_replay() {
        let mut observer = observer();
        observer.observe(&[bot(1)], preferences());
        assert!(
            observer
                .observe(&[bot(2)], Preferences::default())
                .is_empty()
        );
        assert!(observer.observe(&[bot(2)], preferences()).is_empty());
        observer.set_focused(true);
        assert!(observer.observe(&[bot(3)], preferences()).is_empty());
        observer.set_focused(false);
        assert!(observer.observe(&[bot(3)], preferences()).is_empty());
    }

    #[test]
    fn a_new_approval_says_needs_you_once() {
        let mut observer = observer();
        let mut waiting = bot(0);
        assert!(
            observer
                .observe(&[waiting.clone()], preferences())
                .is_empty()
        );
        waiting["pending_actions"] = json!(1);
        let notices = observer.observe(&[waiting.clone()], preferences());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].body, t("需要你", &[]));
        assert!(
            observer
                .observe(&[waiting.clone()], preferences())
                .is_empty()
        );
        waiting["pending_actions"] = json!(0);
        assert!(observer.observe(&[waiting], preferences()).is_empty());
    }

    #[test]
    fn a_finished_reply_takes_an_answer_in_its_own_tab_unless_something_waits() {
        let row = |change: Value| {
            let mut bot = json!({"id":"bot-1", "name":"小助手", "can_change_provider":true,
                "unread":true, "unread_cursor":9, "unread_tab":"", "unread_preview":"好了"});
            bot.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            bot
        };
        for (case, change, offered) in [
            ("main", json!({}), true),
            ("a tab", json!({"unread_tab":"tab-1"}), true),
            ("nothing waits", json!({"pending_actions":0}), true),
            ("a card still waits", json!({"pending_actions":1}), false),
            ("an unknown tab", json!({"unread_tab":null}), false),
            ("a room", json!({"members":[]}), false),
        ] {
            for show_preview in [true, false] {
                let mut observer = observer();
                let mut seen = row(change.clone());
                seen["unread_cursor"] = json!(3);
                assert!(observer.observe(&[seen], preferences()).is_empty());
                let shown = Preferences {
                    enabled: true,
                    show_preview,
                };
                let bot = row(change.clone());
                let notices = observer.observe(std::slice::from_ref(&bot), shown);
                assert_eq!(notices.len(), 1, "{case}");
                assert!(!notices[0].asks, "{case}");
                let reply = Reply {
                    session: 7,
                    question: None,
                };
                assert_eq!(notices[0].reply, offered.then_some(reply), "{case}");
                assert_eq!(notices[0].target.tab.as_deref(), bot["unread_tab"].as_str());
            }
        }
    }

    #[test]
    fn only_one_plain_question_can_be_answered_from_a_notification() {
        let card = |question: Value| {
            json!({"id":"ask-1", "bot_id":"bot-1", "home":"bot-1", "thread":"tab-1",
                "task_id":"t", "connector":"question", "status":"pending", "payload_hash":"h",
                "request":{"connector":"question", "method":"ASK", "path":"/",
                    "body":{"questions":[question]}}})
        };
        let plain = json!({"question":"去哪个城市？", "options":[]});
        let with = |key: &str, value: Value| {
            let mut question = plain.clone();
            question[key] = value;
            json!({"actions":[], "questions":[card(question)]})
        };
        let row_with = |key: &str, value: Value| {
            let mut row = card(plain.clone());
            row[key] = value;
            json!({"actions":[], "questions":[row]})
        };
        let good = json!({"actions":[], "questions":[card(plain.clone())]});
        let approval = |bot: &str, home: &str| {
            let mut waiting = good.clone();
            waiting["actions"] = json!([{"id":"a", "bot_id":bot, "home":home, "connector":"gmail",
                "status":"pending"}]);
            waiting
        };
        let mut two = good.clone();
        two["questions"][0]["request"]["body"]["questions"] = json!([plain, plain]);
        let mut twice = good.clone();
        twice["questions"] = json!([card(plain.clone()), card(plain.clone())]);
        for (case, waiting, pending, offered) in [
            ("plain", good.clone(), 1, true),
            ("another Bot's approval", approval("b2", "b2"), 1, true),
            ("an approval", approval("bot-1", "bot-1"), 1, false),
            (
                "another Bot's approval here",
                approval("b2", "bot-1"),
                1,
                false,
            ),
            ("more waits than listed", good.clone(), 2, false),
            (
                "only an approval",
                json!({"actions":[{"id":"a","bot_id":"bot-1","home":"bot-1"}],
                "questions":[]}),
                1,
                false,
            ),
            ("an unread list", Value::Null, 1, false),
            ("an older list", json!({"actions":[]}), 1, false),
            (
                "choices",
                with("options", json!(["删除", "算了"])),
                1,
                false,
            ),
            ("a key", with("secret", json!("API_KEY")), 1, false),
            ("key fields", with("secret_fields", json!(["id"])), 1, false),
            ("a command", with("command", json!("ls")), 1, false),
            ("a connection", with("connector", json!("notion")), 1, false),
            (
                "too long to read here",
                with("question", json!("长".repeat(41))),
                1,
                false,
            ),
            (
                "more lines than may show",
                with("question", json!("背景\n要删掉旧的吗？")),
                1,
                false,
            ),
            ("two questions", two, 1, false),
            ("two cards", twice, 1, false),
            (
                "another Bot asks",
                row_with("bot_id", json!("b2")),
                1,
                false,
            ),
            (
                "asked for a room",
                row_with("home", json!("room")),
                1,
                false,
            ),
            (
                "asked for another Bot",
                row_with("source", json!({"bot_id":"b2"})),
                1,
                false,
            ),
            (
                "already answered",
                row_with("status", json!("answered")),
                1,
                false,
            ),
        ] {
            for show_preview in [true, false] {
                let shown = Preferences {
                    enabled: true,
                    show_preview,
                };
                let mut observer = observer();
                let mut row = bot(0);
                assert!(observer.observe(&[row.clone()], shown).is_empty());
                row["pending_actions"] = json!(pending);
                let mut notices = observer.observe(&[row.clone()], shown);
                let notice = &mut notices[0];
                assert!(notice.asks && notice.reply.is_none(), "{case}");
                offer_answer(notice, 7, &row, shown, || waiting.clone());
                if offered && show_preview {
                    assert_eq!(
                        notice.reply,
                        Some(Reply {
                            session: 7,
                            question: Some("ask-1".into()),
                        }),
                        "{case}"
                    );
                    assert_eq!(notice.target.tab.as_deref(), Some("tab-1"));
                    assert_eq!(notice.body, "去哪个城市？");
                } else {
                    assert_eq!(notice.reply, None, "{case}");
                    assert_eq!(notice.target.tab, None, "{case}");
                    assert_eq!(notice.body, t("需要你", &[]), "{case}");
                }
            }
        }
    }

    #[test]
    fn a_reply_already_read_does_not_notify() {
        let mut observer = observer();
        observer.observe(&[bot(1)], preferences());
        let mut read = bot(2);
        read["unread"] = json!(false);
        assert!(observer.observe(&[read], preferences()).is_empty());
    }

    #[test]
    fn preview_off_never_exposes_content_and_failures_use_ui_translation() {
        let mut observer = observer();
        observer.observe(&[bot(1)], preferences());
        let notices = observer.observe(
            &[bot(2)],
            Preferences {
                enabled: true,
                show_preview: false,
            },
        );
        assert_eq!(notices[0].body, "");
        let mut failed = bot(3);
        failed["unread_failed"] = json!(true);
        failed["unread_preview"] = json!("没有完成");
        assert_eq!(
            observer.observe(&[failed], preferences())[0].body,
            t("没有完成", &[])
        );
    }

    #[test]
    fn a_widget_reminder_is_shown_once_even_with_the_app_in_front() {
        let mut observer = observer();
        let told = |number: u64| json!({"seq": number, "title": "快递到了", "body": "已签收"});
        let with = |id: &str, reminders: Value| json!({"id": id, "name": "小助手", "can_change_provider": true, "reminders": reminders});
        // What was already waiting when the client first looked is not replayed.
        assert!(
            observer
                .observe(&[with("bot-1", json!([told(5)]))], preferences())
                .is_empty()
        );
        observer.set_focused(true);
        let both = [with("bot-1", json!([told(5), told(6)]))];
        let notices = observer.observe(&both, preferences());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "小助手");
        assert_eq!(notices[0].body, "快递到了\n已签收");
        assert_eq!(notices[0].target.bot, "bot-1");
        // The server keeps it for a minute; it is shown the once.
        assert!(observer.observe(&both, preferences()).is_empty());
        // With previews off the banner names the bot and nothing else.
        let quiet = Preferences {
            enabled: true,
            show_preview: false,
        };
        let notices = observer.observe(&[with("bot-1", json!([told(7)]))], quiet);
        assert_eq!(
            (notices[0].title.as_str(), notices[0].body.as_str()),
            ("小助手", "")
        );
        // Off, it counts as seen: turning notifications on later replays nothing.
        let off = Preferences {
            enabled: false,
            show_preview: true,
        };
        let eighth = [with("bot-1", json!([told(8)]))];
        assert!(observer.observe(&eighth, off).is_empty());
        assert!(observer.observe(&eighth, preferences()).is_empty());
        // The numbers run across bots, and a later one never hides an earlier one beside it.
        let two = [
            with("bot-1", json!([told(10)])),
            with(
                "bot-2",
                json!([told(9), {"seq": 11, "title": "", "body": "只有正文"}]),
            ),
        ];
        let notices = observer.observe(&two, preferences());
        assert_eq!(notices.len(), 3);
        assert_eq!(notices[2].body, "只有正文");
        assert_ne!(notices[0].id, notices[1].id);
        // Another backend starts over without replaying, whatever its numbers are.
        observer.reset(8);
        assert!(
            observer
                .observe(&[with("bot-1", json!([told(3)]))], preferences())
                .is_empty()
        );
        assert_eq!(
            observer
                .observe(&[with("bot-1", json!([told(3), told(4)]))], preferences())
                .len(),
            1
        );
    }

    #[test]
    fn generation_changes_reseed_and_reject_late_old_responses() {
        let mut observer = observer();
        observer.observe(&[bot(1)], preferences());
        observer.reset(8);
        assert!(observer.observe_for(7, &[bot(2)], preferences()).is_empty());
        assert!(observer.observe_for(8, &[bot(2)], preferences()).is_empty());
        assert_eq!(observer.observe_for(8, &[bot(3)], preferences()).len(), 1);
    }

    #[test]
    fn malformed_destinations_and_removed_bots_cannot_be_replayed() {
        let mut observer = observer();
        observer.observe(&[bot(1)], preferences());
        observer.observe(&[], preferences());
        assert!(observer.observe(&[bot(2)], preferences()).is_empty());
        let mut invalid = bot(1);
        invalid["id"] = json!("../../arbitrary-command");
        observer.observe(&[invalid.clone()], preferences());
        invalid["unread_cursor"] = json!(2);
        assert!(observer.observe(&[invalid], preferences()).is_empty());
        assert!(
            !Target {
                bot: "../../arbitrary-command".into(),
                tab: None,
            }
            .is_valid()
        );
    }
}
