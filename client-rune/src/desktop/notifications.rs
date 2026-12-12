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
}

pub struct Observer {
    instance: String,
    session: u32,
    working: HashMap<String, bool>,
    /// Highest delivered reply observed for this reader; reading on another device may
    /// lower the server's newest *unread* id without making an older reply new again.
    latest_reply: HashMap<String, u64>,
    /// Approvals and questions each bot waits on, so a new one says "needs you" as the
    /// server's push does for the web.
    waiting: HashMap<String, u64>,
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
            working: HashMap::new(),
            latest_reply: HashMap::new(),
            waiting: HashMap::new(),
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
        self.working.clear();
        self.latest_reply.clear();
        self.waiting.clear();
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
                });
            }
            let busy = bot["can_change_provider"] == false;
            let was_busy = self.working.insert(id.to_owned(), busy) == Some(true);
            let pending = bot["pending_actions"].as_u64().unwrap_or(0);
            let asks = pending > self.waiting.insert(id.to_owned(), pending).unwrap_or(0);
            let team = bot["team"].is_object();
            let reply_cursor = bot["unread_cursor"].as_u64();
            let new_reply = if let Some(cursor) = reply_cursor {
                let previous = self.latest_reply.entry(id.to_owned()).or_insert(cursor);
                let advanced = cursor > *previous;
                *previous = (*previous).max(cursor);
                advanced
            } else {
                // Older personal primaries only signal completion by ending a run.
                !team && was_busy && !busy && bot["routine_alert"] != false
            };
            let done = new_reply && bot["unread"] == true;
            if !self.seeded || !(asks || done) || !preferences.enabled || self.focused {
                continue;
            }
            let preview = bot["last_preview"].as_str().unwrap_or("");
            let body = if asks {
                t("需要你", &[])
            } else if !preferences.show_preview {
                String::new()
            } else if reply_cursor.is_some() || team {
                let preview = bot["unread_preview"].as_str().unwrap_or("");
                if bot["unread_failed"] == true || bot["unread_routine_alert"] == true {
                    t_server(preview)
                } else {
                    preview.to_owned()
                }
            } else if bot["routine_alert"] == true {
                t_server(preview)
            } else if bot["last_failed"] == true {
                t("没有完成", &[])
            } else {
                preview.to_owned()
            };
            notices.push(Notice {
                id: self.next_id(id),
                title: name,
                body: plain(&body, 500),
                target: Target {
                    bot: id.to_owned(),
                    tab: if asks {
                        None
                    } else {
                        bot["unread_tab"].as_str().map(str::to_owned)
                    },
                },
            });
        }
        self.working.retain(|id, _| seen.contains(id));
        self.waiting.retain(|id, _| seen.contains(id));
        self.latest_reply.retain(|id, _| seen.contains(id));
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
    use super::{Notice, Target};
    use std::{
        collections::{HashMap, VecDeque},
        sync::{Arc, Mutex, OnceLock},
    };

    #[cfg(all(target_os = "windows", not(test)))]
    const APP_ID: &str = "com.genmuon.genmubot";

    #[cfg(all(target_os = "windows", not(test)))]
    pub fn set_process_identity() -> Result<(), String> {
        let id = windows_core::HSTRING::from(APP_ID);
        // SAFETY: an HSTRING's buffer is NUL terminated and `id` outlives the call.
        let result = unsafe {
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr())
        };
        if result < 0 {
            Err("无法注册 Windows 应用通知身份。".into())
        } else {
            Ok(())
        }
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

    type ClickHandler = Arc<dyn Fn(Target, String) + Send + Sync>;

    #[derive(Default)]
    struct Routes {
        targets: HashMap<String, Target>,
        order: VecDeque<String>,
        callback: Option<ClickHandler>,
    }

    impl Routes {
        fn insert(&mut self, notice: &Notice) {
            const MAX_ROUTES: usize = 256;
            if !self.targets.contains_key(&notice.id) {
                self.order.push_back(notice.id.clone());
            }
            self.targets
                .insert(notice.id.clone(), notice.target.clone());
            while self.order.len() > MAX_ROUTES {
                if let Some(oldest) = self.order.pop_front() {
                    self.targets.remove(&oldest);
                }
            }
        }

        fn click(&self, id: &str) -> Option<(ClickHandler, Target)> {
            Some((self.callback.clone()?, self.targets.get(id)?.clone()))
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
    fn deliver(id: &str, token: String) {
        let click = routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .click(id);
        // A handler can enqueue UI work; never invoke it while holding the route lock.
        if let Some((callback, target)) = click {
            callback(target, token);
        }
    }

    /// Install at launch on the UI thread. This installs a callback without requesting
    /// notification permission. It accepts only routes submitted by this process; external
    /// user-info, action strings and old notifications cannot supply arbitrary destinations.
    /// The UI must additionally check the target bot still exists before navigating to it.
    /// The callback's second argument is the activation token a Linux desktop hands over with
    /// the click, for bringing the window forward; it is empty elsewhere.
    pub fn install_click_handler(callback: impl Fn(Target, String) + Send + Sync + 'static) {
        routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .callback = Some(Arc::new(callback));
        #[cfg(all(target_os = "macos", not(test)))]
        rune_mac::notify::on_click(|click| deliver(&click.id, String::new()));
    }

    /// Forget destinations on session reset or shutdown. A stale OS banner then only brings
    /// the application forward and cannot select a removed or different backend's bot.
    pub fn clear_routes() {
        let mut routes = routes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        routes.targets.clear();
        routes.order.clear();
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
        #[cfg(all(target_os = "macos", not(test)))]
        {
            if !rune_mac::notify::available() {
                return Ok(Submission::Unavailable);
            }
            routes()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(notice);
            let notification =
                rune_mac::notify::Notification::new(&notice.id, &notice.title).body(&notice.body);
            if rune_mac::notify::post(&notification) {
                Ok(Submission::Submitted)
            } else {
                Ok(Submission::Unavailable)
            }
        }
        #[cfg(all(target_os = "windows", not(test)))]
        {
            // Packaging must install a Start-menu shortcut with this AppUserModelID.
            // Never impersonate PowerShell's notification identity as a fallback.
            let id = notice.id.clone();
            routes()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(notice);
            let result = winrt_notification::Toast::new(APP_ID)
                .title(&notice.title)
                .text1(&notice.body)
                .sound(None)
                .on_activated(move |_| {
                    deliver(&id, String::new());
                    Ok(())
                })
                .show();
            if result.is_err() {
                routes()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .targets
                    .remove(&notice.id);
                // OS errors never need the private notification text in application logs.
                return Err("系统未接受通知请求".into());
            }
            Ok(Submission::Submitted)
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
                            deliver(&id.to_string(), token);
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
                callback: Some(Arc::new(|_, _| {})),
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
                });
            }
            assert!(routes.click("notice-0").is_none());
            assert!(routes.click("unsubmitted").is_none());
            assert_eq!(routes.click("notice-299").unwrap().1.bot, "bot-299");
            assert_eq!(routes.targets.len(), 256);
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

    fn bot(busy: bool) -> Value {
        json!({"id":"bot-1", "name":"小助手", "can_change_provider":!busy,
            "unread":true, "last_preview":"中文回复"})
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
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
        assert!(observer.observe(&[bot(true)], preferences()).is_empty());
        let notices = observer.observe(&[bot(false)], preferences());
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
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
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
        observer.observe(&[bot(true)], preferences());
        assert!(
            observer
                .observe(&[bot(false)], Preferences::default())
                .is_empty()
        );
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
        observer.observe(&[bot(true)], preferences());
        observer.set_focused(true);
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
        observer.set_focused(false);
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
    }

    #[test]
    fn a_new_approval_says_needs_you_once() {
        let mut observer = observer();
        let mut waiting = bot(false);
        waiting["unread"] = json!(false);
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
    fn read_and_silent_routine_completions_do_not_notify() {
        for field in ["unread", "routine_alert"] {
            let mut observer = observer();
            observer.observe(&[bot(true)], preferences());
            let mut done = bot(false);
            done[field] = json!(false);
            assert!(observer.observe(&[done], preferences()).is_empty());
        }
    }

    #[test]
    fn preview_off_never_exposes_content_and_failures_use_ui_translation() {
        let mut observer = observer();
        observer.observe(&[bot(true)], preferences());
        let notices = observer.observe(
            &[bot(false)],
            Preferences {
                enabled: true,
                show_preview: false,
            },
        );
        assert_eq!(notices[0].body, "");
        observer.observe(&[bot(true)], preferences());
        let mut done = bot(false);
        done["last_failed"] = json!(true);
        assert_eq!(
            observer.observe(&[done], preferences())[0].body,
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
        observer.observe(&[bot(true)], preferences());
        observer.reset(8);
        assert!(
            observer
                .observe_for(7, &[bot(false)], preferences())
                .is_empty()
        );
        assert!(
            observer
                .observe_for(8, &[bot(false)], preferences())
                .is_empty()
        );
        observer.observe_for(8, &[bot(true)], preferences());
        assert_eq!(
            observer.observe_for(8, &[bot(false)], preferences()).len(),
            1
        );
    }

    #[test]
    fn malformed_destinations_and_removed_bots_cannot_be_replayed() {
        let mut observer = observer();
        observer.observe(&[bot(true)], preferences());
        observer.observe(&[], preferences());
        assert!(observer.observe(&[bot(false)], preferences()).is_empty());
        let mut invalid = bot(true);
        invalid["id"] = json!("../../arbitrary-command");
        observer.observe(&[invalid.clone()], preferences());
        invalid["can_change_provider"] = json!(true);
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
