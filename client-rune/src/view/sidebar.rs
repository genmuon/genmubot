//! Floating Bot panel and the account shortcuts on the desktop bookmark rail.
use super::island_dock::{BOT, COLLAB, rail_key};
use super::*;
use crate::model::BotStatus;
use std::rc::Rc;

pub(crate) mod review;

pub fn open_new_bot(s: &mut State) {
    s.error = None;
    open_panel(s, "new-bot", None);
    if s.team().is_some() {
        s.dispatch(Action::ReadPanel(
            super::market::sheet::TEMPLATES_PATH.into(),
        ));
    }
    // NewBotDialog's name field takes the keys as the dialog opens.
    s.edit_mut("new-bot-name").focused = true;
}

/// The same form for a Bot of the team, in the add menu of an admin in their own workbench.
pub fn open_new_team_bot(s: &mut State) {
    open_new_bot(s);
    s.edits
        .insert(panels::TEAM_BOT.into(), rune::TextEdit::new("on"));
    panels::refresh_team_scope(s);
}

/// The avatar's menu, hung over the avatar.
pub(super) const OWNER_MENU: &str = "owner-menu";

/// The sidebar group of the company's team Bots.
const TEAM_GROUP: &str = "team";

/// The owner's avatar: who is signed in, the other accounts on this computer, the Genmu
/// account, Settings and Sign out.
fn open_owner_menu(s: &mut State) {
    s.menu_at = None;
    s.edits.remove(SIGN_OUT_CONFIRM);
    s.panel = Some(OWNER_MENU.into());
    s.with_hooks(|h, s| h.navigation().on_surface_opened(s, OWNER_MENU));
}

pub(super) const SIGN_OUT_CONFIRM: &str = "signout-confirm";

/// Whoever is signed in here can leave: a Genmu account or a team sub-account. A team's
/// guest has no sign-in of their own.
pub(super) fn can_sign_out(s: &State) -> bool {
    match s.team() {
        Some(team) => team["guest"] != true,
        None => s.hooks.session().has_account(s),
    }
}

pub(super) fn sign_out_name(s: &State) -> String {
    tr(if s.edits.contains_key(SIGN_OUT_CONFIRM) {
        "退出登录？"
    } else {
        "退出登录"
    })
}

pub(super) fn sign_out(s: &mut State) {
    if s.toggle_edit_flag(SIGN_OUT_CONFIRM) {
        return;
    }
    if s.panel.as_deref() == Some(OWNER_MENU) {
        s.panel = None;
    }
    s.dispatch(crate::model::Action::AccountSignOut);
}

/// The owner's pages: id, name, and the key of its button on the bar. Every one is in the
/// avatar's menu; Appearance picks which are also on the bar.
pub(crate) const ENTRIES: [(&str, &str, &str); 7] = [
    ("usage", "用量", "usage-entry"),
    ("screen", "远程屏幕", "screen-entry"),
    ("cat", "问小猫", "ask-cat"),
    ("space", "资料空间", "space-entry"),
    ("market", "市场", "market-entry"),
    ("account", "订阅", "account-entry"),
    ("settings", "设置", "settings-key"),
];

/// Remote screen follows node capability; team members have no personal Genmu subscription.
pub(super) fn has_entry(s: &State, id: &str) -> bool {
    match id {
        "screen" => crate::capabilities::node_remote_screen(s),
        "account" => s.hooks.policy().genmu_account && s.team().is_none(),
        _ => true,
    }
}

pub(super) fn entry_off(s: &State, id: &str) -> bool {
    id == "cat" && !can_ask_cat(s)
}

pub(super) fn on_bar(s: &State, id: &str) -> bool {
    has_entry(s, id) && s.owner_bar.iter().any(|on| on == id)
}

fn rail_glyph(k: &Kit, icon: &'static rune::Icon, selected: bool) -> El {
    let ink = if selected {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    icons::hover_glyph(icon, 15., 1.8, [ink, k.c.text_accent], selected)
}

fn toggle_company(s: &mut State) {
    if stage::shows(s, stage::COMPANY) {
        stage::close(s);
    } else {
        stage::open(s, stage::COMPANY);
    }
}

/// The edition supplies the title and pending count for the signed-in user.
fn company_entry(s: &State) -> Option<&dyn crate::hooks::CompanyStageHooks> {
    s.team()?;
    s.hooks.navigation().company_stage()
}

fn team_key(s: &State, k: &Kit, size: f32) -> Option<El> {
    let company = company_entry(s)?;
    let name = tr(company.title(s));
    let waiting = company.waiting_count(s);
    let key = "stage-company-key";
    let icon = &panels::icons::BUILDINGS;
    let selected = super::stage::shows(s, super::stage::COMPANY);
    let compact = s.island_dock.collapsed;
    let badge = (waiting > 0).then(|| {
        let count = if compact {
            super::badge::badge(waiting.to_string(), super::badge::Tone::Danger, k).pin(
                None,
                Some(-4.0),
                Some(-4.0),
                None,
            )
        } else {
            super::badge::bookmark_count(waiting, true, k)
        };
        count
            .key("stage-company-waiting")
            .label(genmubot_client_core::i18n::t(
                "有 {0} 条等你批",
                &[&waiting.to_string()],
            ))
    });
    if !compact {
        return Some(
            rail_key(s, k, key, &name, rail_glyph(k, icon, selected), None, badge)
                .label(name)
                .disabled(!s.ready)
                .on_press(island_dock::once(toggle_company)),
        );
    }
    let mut button =
        icon_button_off(key, name.clone(), icon, size, k, !s.ready, toggle_company).label(name);
    if selected {
        button = crate::theme::chosen(k, button);
    }
    if let Some(badge) = badge {
        button = el()
            .key("stage-company-key-wrap")
            .child(button)
            .child(badge);
    }
    Some(button)
}

/// The bar button a page opens from, when the owner keeps one there.
pub(super) fn bar_key(s: &State, panel: &str) -> Option<&'static str> {
    let id = match panel {
        panels::screen::PAGE => "screen",
        "usage" | "account" | "settings" => panel,
        _ => return None,
    };
    let entry = ENTRIES.iter().find(|entry| entry.0 == id)?;
    on_bar(s, id).then_some(entry.2)
}

pub(super) fn entry_icon(id: &str) -> &'static rune::Icon {
    match id {
        "usage" => &icons::CHART_COLUMN,
        "screen" => &action_card::MONITOR,
        "cat" => &icons::PAW,
        "space" => &panels::icons::FOLDER,
        "market" => &icons::STORE,
        "account" => &icons::CARD,
        _ => &icons::SLIDERS_HORIZONTAL,
    }
}

pub(super) fn open_entry(s: &mut State, id: &str) {
    // What went wrong where the owner was is not the next page's to show.
    s.error = None;
    match id {
        "usage" => {
            panels::close(s);
            super::island_dock::show(s, super::island_dock::USAGE);
        }
        "screen" => panels::screen::show(s),
        "cat" => ask_cat(s, None),
        "space" => {
            panels::close(s);
            super::island_dock::show_space(s)
        }
        "market" => super::market::sheet::press(s),
        "account" => super::panels::open_account(s),
        _ => open_panel(s, "settings", Some("/settings")),
    }
}

pub(super) fn owner_menu(s: &State, k: &Kit) -> super::menu::Menu {
    use crate::model::AccountRequest;
    let mut menu = super::menu::Menu::new(320.0);
    let me = s.hooks.session().signed_in_as(s);
    let team_account = tr("子账号");
    if let Some(caption) = me.or_else(|| s.team().map(|_| team_account.as_str())) {
        const KEY: &str = "owner-menu-email";
        let face = font(k, 12.0, 400.0);
        let text_width = 240.0;
        let (w, h) = rune::text::measure(caption, &[], face, Some(text_width));
        let mut identity = row()
            .key(KEY)
            .gap(8.0)
            .center_y()
            .px(8.0)
            .py(4.0)
            .child(crate::art::owner_avatar(s, k, 20.0))
            .child(
                text(caption)
                    .font(face)
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .min_w(0.0)
                    .grow(1.0),
            );
        if let Some(me) = me {
            let copied = s.copied(KEY);
            let action = tr(if copied { "已复制" } else { "复制" });
            let value = me.to_owned();
            let radius = crate::theme::radius::MD;
            identity = identity
                .role("button")
                .label(format!("{action} {me}"))
                .focusable(true)
                .radius(radius)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, radius)
                .child(
                    rune::icon(if copied { &icons::CHECK } else { &icons::COPY }, 14.0)
                        .color(if copied {
                            k.c.success.fg
                        } else {
                            k.c.icon_base
                        })
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if s.hooks.session().signed_in_as(s) == Some(value.as_str()) {
                        tx.copy(value.clone());
                        s.mark_copied(KEY);
                        tx.wake_after(std::time::Duration::from_secs(2));
                    }
                });
        }
        menu = menu
            .raw(identity, w.min(text_width) + 66.0, h.max(20.0) + 8.0)
            .sep();
    }
    if s.hooks.policy().genmu_account
        && let Some(others) = &s.accounts
    {
        for (number, name, avatar) in others {
            let number = *number;
            menu = menu
                .item(
                    format!("owner-menu-switch-{number}"),
                    name.clone(),
                    move |s| {
                        s.panel = None;
                        s.account_request = Some(AccountRequest::Switch(number))
                    },
                )
                .lead(crate::art::account_avatar(s, k, avatar.as_deref(), 20.0))
                .disabled(s.busy);
        }
        menu = menu
            .item("owner-menu-add", tr("添加账号"), |s| {
                s.panel = None;
                s.account_request = Some(AccountRequest::Add)
            })
            .icon(&icons::PLUS)
            .disabled(s.busy)
            .sep();
    }
    if !cfg!(any(target_os = "ios", target_os = "android"))
        && s.ready
        && s.team().is_none()
        && s.hooks.navigation().shows_owned_teams(s)
    {
        menu = menu
            .item("owner-menu-teams", tr("管理团队"), panels::open_owned_teams)
            .icon(&panels::icons::USERS_GROUP)
            .disabled(s.busy)
            .sep();
    }
    for &(id, name, _) in ENTRIES.iter().filter(|entry| has_entry(s, entry.0)) {
        menu = menu
            .item(format!("owner-menu-{id}"), tr(name), move |s| {
                open_entry(s, id)
            })
            .icon(entry_icon(id))
            .disabled(id == "cat" && !can_ask_cat(s));
        if id == "usage" {
            menu = menu
                .item(
                    "owner-menu-routines",
                    tr("定时任务"),
                    panels::routines::open,
                )
                .icon(&panels::icons::CALENDAR_CLOCK)
                .disabled(!s.ready);
        }
        if id == "market" {
            menu = menu.sep();
        }
    }
    if !can_sign_out(s) {
        return menu;
    }
    menu.sep()
        .item("owner-menu-signout", sign_out_name(s), sign_out)
        .icon(&icons::LOG_OUT)
        .danger()
        .disabled(!s.ready || s.busy)
}

pub(super) fn add_menu(s: &State) -> super::menu::Menu {
    let mut menu = super::menu::Menu::new(260.0).item("bot-add-new", tr("新建 Bot"), |s| {
        super::panels::close(s);
        open_new_bot(s);
    });
    if super::vault::team_admin_here(s) {
        menu = menu.item("bot-add-team", tr("新建团队 Bot"), |s| {
            super::panels::close(s);
            open_new_team_bot(s);
        });
    }
    menu.item("bot-add-room", tr("新建协作"), |s| {
        super::panels::close(s);
        if super::room::can_create(s) {
            super::room::open(s, None);
        } else {
            // Show the list's Create Bot shortcut without discarding an open conversation.
            if !island_dock::detached(s, COLLAB) {
                reveal_chat(s);
            }
            island_dock::show(s, COLLAB);
        }
    })
}

pub(super) fn listed_room(bot: &Value) -> bool {
    bot["members"].is_array() && bot["deleted"] != true && bot["hidden"] != true
}

pub(super) fn rail_has_badge(s: &State, show_bots: bool) -> bool {
    company_entry(s).is_some_and(|company| company.waiting_count(s) > 0)
        || s.work_bots().any(|bot| {
            let visible = if bot["members"].is_array() {
                listed_room(bot)
            } else {
                show_bots
            };
            visible && (bot["unread"] == true || pending_count(bot) > 0)
        })
}

fn collaboration_news(s: &State) -> News {
    let mut rooms = News {
        working: collaboration_live_work(s),
        ..Default::default()
    };
    for bot in s.bots.iter().filter(|b| listed_room(b)) {
        rooms.unread |= bot["unread"] == true;
        rooms.pending += pending_count(bot);
    }
    rooms
}

/// What the bookmarks of the Bots and the group chats have to say together, in words and marks.
pub(super) fn hidden_news(s: &State, k: &Kit) -> Option<(String, El)> {
    let (mut news, rooms) = (news(s), collaboration_news(s));
    news.unread |= rooms.unread;
    news.pending += rooms.pending;
    let marks = bookmark_marks(&news, k)?;
    Some((attention_words(news)?, marks))
}

pub(super) fn collaboration_has_news(s: &State) -> bool {
    let rooms = collaboration_news(s);
    rooms.unread || rooms.pending > 0
}

pub(super) fn collaboration_dot(s: &State, k: &Kit) -> Option<El> {
    attention_dot(collaboration_news(s), k)
}

pub(super) fn collaboration_marks(s: &State, k: &Kit, island: bool) -> Option<El> {
    if !island {
        return collaboration_dot(s, k).map(|dot| dot.key("island-badge-collaboration"));
    }
    island_marks(collaboration_news(s), "rooms-working", k)
        .map(|marks| marks.key("island-badge-collaboration"))
}

pub(super) fn rooms(s: &State, k: &Kit, narrow: bool, width: f32) -> El {
    let can_create = super::room::can_create(s);
    let key = island_dock::key_size(s, COLLAB);
    let header = island_dock::header("rooms-header")
        .pl(TITLE_START)
        .child(
            text(tr("协作列表"))
                .role("heading")
                .font(crate::theme::font(k, 15., 600.))
                .grow(1.)
                .min_w(0.)
                .truncate()
                .color(k.c.text_base),
        )
        .child(
            icon_button(
                "rooms-search",
                tr("搜索协作"),
                &icons::SEARCH,
                key,
                k,
                |s| {
                    s.collaboration_filter = s.collaboration_filter.is_none().then(|| {
                        let mut edit = rune::TextEdit::new("");
                        edit.focused = true;
                        edit
                    });
                },
            )
            // Closing the search takes its field away, and the key takes the focus from it.
            .preserve_focus_on_press(
                !super::quota::PHONE
                    && s.collaboration_filter
                        .as_ref()
                        .is_none_or(|edit| !edit.focused),
            ),
        )
        .child(icon_button_off(
            "rooms-new",
            tr("新建协作"),
            &icons::PLUS,
            key,
            k,
            !s.ready || s.busy || !can_create,
            |s| super::room::open(s, None),
        ));
    let header =
        island_dock::header_actions(s, k, COLLAB, "rooms-header", header, None, "rooms-minimize");
    let query = s
        .collaboration_filter
        .as_ref()
        .map(|v| v.text.trim().to_lowercase())
        .unwrap_or_default();
    let search = s.collaboration_filter.as_ref().map(|edit| {
        crate::theme::search(
            k,
            rune_kit::TextInput::new(edit)
                .label(tr("搜索协作"))
                .placeholder(tr("搜索协作"))
                .on_edit(|s: &mut State| s.collaboration_filter.get_or_insert_default()),
            edit.focused,
        )
        .key("room-filter")
        .mx(10.)
        .mb(6.)
    });
    let mut rows = Vec::new();
    if query.is_empty() && !s.waiting.is_empty() {
        let mut cards = Vec::new();
        let mut tray_items = Vec::new();
        for (i, action) in s.waiting.iter().enumerate() {
            if !action_pending(action) {
                continue;
            }
            let home = waiting_home(action);
            if !s.bots.iter().any(|b| b["id"] == home && listed_room(b)) {
                continue;
            }
            if narrow && action["connector"] != "question" {
                cards.push(i);
            } else {
                tray_items.push(i);
            }
        }
        if !cards.is_empty() || !tray_items.is_empty() {
            rows.push(Contact::Heading("room-waiting".into(), tr("需要你")));
            if !tray_items.is_empty() {
                rows.push(Contact::WaitingTray {
                    indices: tray_items,
                    rooms: true,
                });
            }
            rows.extend(cards.into_iter().map(|n| Contact::Card(n, false)));
        }
    }
    for (id, label, pinned) in [
        ("room-pinned", "置顶", true),
        ("room-recent", "最近", false),
    ] {
        let group: Vec<_> = s
            .bots
            .iter()
            .enumerate()
            .filter(|(_, b)| listed_room(b) && (b["pinned"] == true) == pinned)
            .filter(|(_, b)| {
                query.is_empty()
                    || [b["name"].as_str(), b["coordination"]["title"].as_str()]
                        .into_iter()
                        .flatten()
                        .any(|v| v.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
        if group.is_empty() {
            continue;
        }
        let folded = s.folded_groups.contains(id) && query.is_empty();
        if query.is_empty() {
            rows.push(Contact::Group(
                id.into(),
                tr(label),
                folded && group.iter().any(|&i| s.bots[i]["unread"] == true),
                if folded {
                    group.iter().map(|&i| pending_count(&s.bots[i])).sum()
                } else {
                    0
                },
            ));
        }
        if !folded {
            rows.extend(group.into_iter().map(Contact::Bot));
        }
    }
    if query.is_empty() {
        let hidden: Vec<_> = s
            .bots
            .iter()
            .enumerate()
            .filter(|(_, b)| b["members"].is_array() && b["hidden"] == true && b["deleted"] != true)
            .map(|(i, _)| i)
            .collect();
        if !hidden.is_empty() {
            rows.push(Contact::HiddenGroup {
                count: hidden.len(),
                rooms: true,
            });
            if s.hidden_rooms_open {
                rows.extend(hidden.into_iter().map(Contact::Hidden));
            }
        }
    }
    let list = if rows.is_empty() {
        let label = if !query.is_empty() {
            tr("未找到协作")
        } else if !can_create {
            genmubot_client_core::i18n::t("至少选择 {0} 位（最多 {1} 位）", &["2", "6"])
        } else {
            tr("暂无协作")
        };
        let empty = empty_state(s, k, &icons::USERS, &label, true);
        if query.is_empty() && !can_create {
            empty.child(button_off(
                "rooms-create-bot",
                tr("新建 Bot"),
                k,
                s.busy || !s.ready,
                open_new_bot,
            ))
        } else if narrow && query.is_empty() {
            // A phone shows no tooltip for the plus above.
            empty.child(button_off(
                "rooms-create",
                tr("新建协作"),
                k,
                s.busy || !s.ready,
                |s| super::room::open(s, None),
            ))
        } else {
            empty
        }
    } else {
        let rooms_fp = rooms_contacts_fingerprint(s, &query);
        contact_list(s, Rc::new(rows), rooms_fp, k, true, width, 0, false).key("room-rows")
    };
    col()
        .key("room-list")
        .grow(1.)
        .min_h(0.)
        .child(header)
        .children(search)
        .child(super::parts::scrollbar(
            k,
            col()
                .key("room-scroll")
                .px(8.)
                .pt(LIST_TOP)
                .pb(8.)
                .grow(1.)
                .min_h(0.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        ))
}

/// Where a heading's chevron ends: over the marks of the rows under it (`list_row::pressable`).
const HEADING_END: f32 = 8.0;
/// Where a heading's words start: over the avatars of the rows under it.
const HEADING_START: f32 = 8.0;
/// Where the panel's title starts: on the line of the headings and the avatars, the list's 8pt
/// and a row's 8pt in.
const TITLE_START: f32 = 16.0;
/// What the lists leave above their first row, inside the viewport: see `bot-scroll`.
const LIST_TOP: f32 = 2.0;
/// As wide as a count of one figure: the column the mark that ends a row stands in.
const MARK: f32 = 22.0;

/// The mark that ends a row, centred in the column every row shares: a dot, a count and a
/// heading's chevron stand on one line down the list. A longer count grows to the left.
fn mark(mark: El) -> El {
    row().min_w(MARK).center().child(mark)
}

#[derive(Clone)]
enum Contact {
    Heading(String, String),
    /// A group that folds: its id, name, hidden unread news and hidden approval count.
    Group(String, String, bool, u64),
    Team {
        rows: Rc<Vec<Contact>>,
        pinned: Vec<usize>,
        fingerprint: (u64, u64),
    },
    Bot(usize),
    HiddenGroup {
        count: usize,
        rooms: bool,
    },
    Hidden(usize),
    /// A waiting approval (its place in `State::waiting`) and whether its Bot's row is above it.
    Card(usize, bool),
    /// Links to conversations with pending questions or approvals.
    WaitingTray {
        indices: Vec<usize>,
        rooms: bool,
    },
}

/// The tray's words stand on the line of the headings and avatars around it, and its chevron
/// and keys end where the rows' marks do.
const TRAY_PAD: f32 = 8.0;
/// The group key for the collapsible inbox in the Bot list.
const WAITING_TRAY_GROUP: &str = "waiting-approvals-tray";
const ROOMS_WAITING_TRAY_GROUP: &str = "rooms-waiting-approvals-tray";

pub(super) fn waiting_home(action: &Value) -> &str {
    action
        .str_nonempty("home")
        .or_else(|| action["bot_id"].as_str())
        .unwrap_or_default()
}

pub(super) fn needs_decision(action: &Value) -> bool {
    action["can_decide"] != false
        && action["status"].as_str().is_none_or(|st| st == "pending")
        && !super::timeline::approvals::is_expired(action)
}

/// The focus of a control that goes away passes to its neighbour. While something waits for a
/// decision, that can be the key that gives it, and the next space would press it: here the focus
/// ends instead, and goes on only where a control says so itself.
pub(super) fn guard_decisions(s: &State, cx: &mut Cx<State>, window: El) -> El {
    if s.waiting.iter().any(needs_decision)
        || super::timeline::TimelineIndex::decisions(s).any(|(_, action)| needs_decision(action))
    {
        cx.no_focus_rescue();
        if !super::quota::PHONE {
            // A press that keeps a text field focused must not leave a decision armed for Space.
            return window.on_any_press(|_: &mut State, button, _, tx| {
                if button == rune::PointerButton::Primary
                    && !tx.text_focused()
                    && tx.focused().is_some_and(|key| !tx.is_hovered(key))
                {
                    tx.blur();
                }
            });
        }
    }
    window
}

pub(super) fn action_pending(action: &Value) -> bool {
    needs_decision(action)
        && action["id"].as_str().is_some_and(|id| !id.is_empty())
        && !waiting_home(action).is_empty()
}

/// Some reviewers can decide an approval here but cannot open its author's private thread.
fn approval_outside_chat_bot(action: &Value, bot: Option<&Value>) -> bool {
    !action["author"].is_null()
        && bot.is_some_and(|bot| bot["team"]["private"] == true && crate::model::chat_only(bot))
}

fn approval_outside_chat(s: &State, action: &Value) -> bool {
    let bot = action["bot_id"]
        .as_str()
        .and_then(|id| s.bots.iter().find(|bot| bot["id"] == id));
    approval_outside_chat_bot(action, bot)
}

#[derive(Clone, Copy)]
struct FastFingerprint(u64, u64);

impl FastFingerprint {
    const fn new() -> Self {
        Self(0xcbf29ce484222325, 0x9e3779b97f4a7c15)
    }

    #[inline]
    fn byte(&mut self, b: u8) {
        self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100000001b3);
        self.1 = self.1.rotate_left(5).wrapping_add(u64::from(b) ^ 0x55);
    }

    #[inline]
    fn u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x100000001b3);
        self.1 = (self.1 ^ v.rotate_right(17)).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn bool(&mut self, v: bool) {
        self.byte(u8::from(v));
    }

    #[inline]
    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        for &chunk in s.as_bytes().as_chunks::<8>().0 {
            self.u64(u64::from_le_bytes(chunk));
        }
        for &b in s.as_bytes().as_chunks::<8>().1 {
            self.byte(b);
        }
    }

    fn json(&mut self, value: &Value) {
        match value {
            Value::Null => self.byte(0),
            Value::Bool(b) => {
                self.byte(1);
                self.bool(*b);
            }
            Value::Number(n) => {
                self.byte(2);
                if let Some(i) = n.as_i64() {
                    self.byte(1);
                    self.u64(i as u64);
                } else if let Some(u) = n.as_u64() {
                    self.byte(2);
                    self.u64(u);
                } else if let Some(f) = n.as_f64() {
                    self.byte(3);
                    self.u64(f.to_bits());
                }
            }
            Value::String(s) => {
                self.byte(3);
                self.str(s);
            }
            Value::Array(items) => {
                self.byte(4);
                self.u64(items.len() as u64);
                for item in items {
                    self.json(item);
                }
            }
            Value::Object(map) => {
                self.byte(5);
                self.u64(map.len() as u64);
                let (mut xor0, mut sum0, mut xor1, mut sum1) = (0u64, 0u64, 0u64, 0u64);
                for (k, v) in map {
                    let mut entry = Self::new();
                    entry.str(k);
                    entry.json(v);
                    xor0 ^= entry.0;
                    sum0 = sum0.wrapping_add(entry.0);
                    xor1 ^= entry.1;
                    sum1 = sum1.wrapping_add(entry.1);
                }
                self.u64(xor0);
                self.u64(sum0);
                self.u64(xor1);
                self.u64(sum1);
            }
        }
    }

    fn folded_set(&mut self, set: &std::collections::BTreeSet<String>) {
        self.u64(set.len() as u64);
        for item in set {
            self.str(item);
        }
    }

    const fn finish(self) -> (u64, u64) {
        (self.0, self.1)
    }
}

fn sidebar_contacts_fingerprint(s: &State, narrow: bool) -> (u64, u64) {
    let mut fp = FastFingerprint::new();
    fp.u64(s.bots.len() as u64);
    for bot in &s.bots {
        fp.json(bot);
    }
    fp.u64(s.groups.len() as u64);
    for group in &s.groups {
        fp.json(group);
    }
    fp.u64(s.waiting.len() as u64);
    for action in &s.waiting {
        fp.json(action);
        fp.bool(action_pending(action));
    }
    fp.folded_set(&s.folded_groups);
    fp.bool(s.hidden_bots_open);
    fp.bool(narrow);
    fp.bool(s.bot_carried.is_some());
    fp.str(&s.language);
    fp.str(&tr("需要你"));
    match s.team() {
        Some(team) => {
            fp.bool(true);
            fp.json(team);
        }
        None => fp.bool(false),
    }
    fp.finish()
}

fn rooms_contacts_fingerprint(s: &State, query: &str) -> (u64, u64) {
    let mut fp = FastFingerprint::new();
    fp.str(query);
    fp.u64(s.bots.len() as u64);
    for bot in &s.bots {
        if bot["members"].is_array() {
            fp.json(bot);
        }
    }
    fp.u64(s.waiting.len() as u64);
    for action in &s.waiting {
        fp.json(action);
        fp.bool(action_pending(action));
    }
    fp.folded_set(&s.folded_groups);
    fp.bool(s.hidden_rooms_open);
    fp.str(&s.language);
    fp.str(&tr("需要你"));
    fp.finish()
}

#[derive(Clone)]
struct CachedSidebarContacts {
    fingerprint: (u64, u64),
    pinned: Rc<[usize]>,
    team_pinned: Rc<[usize]>,
    rows: Rc<Vec<Contact>>,
    visible: usize,
}

thread_local! {
    static SIDEBAR_CONTACTS_CACHE: std::cell::RefCell<Option<CachedSidebarContacts>> =
        const { std::cell::RefCell::new(None) };
    #[cfg(test)]
    static SIDEBAR_PARTITION_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn clear_cache() {
    SIDEBAR_CONTACTS_CACHE.with(|cache| *cache.borrow_mut() = None);
}

#[cfg(test)]
pub(crate) fn reset_sidebar_cache_for_test() {
    clear_cache();
    SIDEBAR_PARTITION_BUILDS.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn sidebar_partition_builds() -> usize {
    SIDEBAR_PARTITION_BUILDS.with(std::cell::Cell::get)
}

fn build_sidebar_contacts(
    s: &State,
    narrow: bool,
    fingerprint: (u64, u64),
) -> CachedSidebarContacts {
    #[cfg(test)]
    SIDEBAR_PARTITION_BUILDS.with(|n| n.set(n.get() + 1));
    let BotBuckets {
        pinned,
        waiting,
        team_pinned,
        team,
        normal,
        hidden,
        visible,
    } = partition_bots(s);
    let bot_by_id: std::collections::HashMap<&str, &Value> = if !s.waiting.is_empty() {
        s.bots
            .iter()
            .filter_map(|bot| Some((bot.str_nonempty("id")?, bot)))
            .collect()
    } else {
        std::collections::HashMap::new()
    };
    let mut contacts_rows = Vec::with_capacity(s.bots.len() + s.groups.len() + 8);
    // A phone decides where it lands: each waiting approval sits under the Bot whose row leads
    // to it. If its Bot is elsewhere in the list, the card comes first and names the Bot.
    let home = |n: usize| waiting_home(&s.waiting[n]);
    let mut cards = Vec::new();
    let mut tray_items = Vec::new();
    for (i, action) in s.waiting.iter().enumerate() {
        if !action_pending(action) {
            continue;
        }
        let home_bot = bot_by_id.get(home(i)).copied();
        if home_bot.is_some_and(|b| b["members"].is_array()) {
            continue;
        }
        let action_bot = action["bot_id"]
            .as_str()
            .and_then(|id| bot_by_id.get(id).copied());
        let outside = approval_outside_chat_bot(action, action_bot);
        // A reviewer with no access to the conversation still needs the standalone approval.
        // A question is only ever answered in its source conversation.
        if (narrow || outside) && action["connector"] != "question" {
            cards.push(i);
        } else if !outside
            && let Some(home_bot) = home_bot
            && home_bot["hidden"] != true
            && home_bot["deleted"] != true
        {
            tray_items.push(i);
        }
    }
    if !waiting.is_empty() || !cards.is_empty() || !tray_items.is_empty() {
        contacts_rows.push(Contact::Heading("waiting".into(), tr("需要你")));
        if !tray_items.is_empty() {
            contacts_rows.push(Contact::WaitingTray {
                indices: tray_items,
                rooms: false,
            });
        }
        if cards.is_empty() {
            contacts_rows.extend(waiting.iter().copied().map(Contact::Bot));
        } else {
            let waiting_ids: std::collections::HashSet<&str> = waiting
                .iter()
                .filter_map(|&i| s.bots[i]["id"].as_str())
                .collect();
            let mut cards_by_home: std::collections::HashMap<&str, Vec<usize>> =
                std::collections::HashMap::new();
            for &n in &cards {
                let h = home(n);
                if waiting_ids.contains(h) {
                    cards_by_home.entry(h).or_default().push(n);
                } else {
                    contacts_rows.push(Contact::Card(n, false));
                }
            }
            for &i in &waiting {
                contacts_rows.push(Contact::Bot(i));
                if let Some(id) = s.bots[i]["id"].as_str()
                    && let Some(bot_cards) = cards_by_home.remove(id)
                {
                    contacts_rows.extend(bot_cards.into_iter().map(|n| Contact::Card(n, true)));
                }
            }
        }
    }
    let team_pinned_rc: Rc<[usize]> = Rc::from(team_pinned);
    // Team Bots stay above personal groups. With multiple scopes, Whole company comes first
    // and Not shared (admins only) comes last.
    if !team.is_empty() || !team_pinned_rc.is_empty() {
        let unread_idx = |members: &[usize]| members.iter().any(|&i| s.bots[i]["unread"] == true);
        let pending_idx = |members: &[usize]| {
            members
                .iter()
                .map(|&i| pending_count(&s.bots[i]))
                .sum::<u64>()
        };
        let folded = s.folded_groups.contains(TEAM_GROUP);
        let news = folded && (unread_idx(&team) || unread_idx(&team_pinned_rc));
        let approvals = if folded {
            pending_idx(&team) + pending_idx(&team_pinned_rc)
        } else {
            0
        };
        let mut rows = vec![Contact::Group(
            TEAM_GROUP.into(),
            tr("团队 Bot"),
            news,
            approvals,
        )];
        let departments = by_department(s, if folded { Vec::new() } else { team });
        let headed = departments.len() > 1;
        for (department, members) in departments {
            let id = format!("{TEAM_GROUP}-{}", department.unwrap_or("none"));
            let folded = headed && s.folded_groups.contains(&id);
            if headed {
                let name = s.bots[members[0]]["team"]["department_name"]
                    .as_str()
                    .unwrap_or_default();
                let name = match department {
                    Some("") => tr("全公司"),
                    Some(_) if !name.is_empty() => name.to_owned(),
                    _ => tr("不共享"),
                };
                let approvals = if folded { pending_idx(&members) } else { 0 };
                rows.push(Contact::Group(
                    id,
                    name,
                    folded && unread_idx(&members),
                    approvals,
                ));
            }
            if !folded {
                rows.extend(members.into_iter().map(Contact::Bot));
            }
        }
        contacts_rows.push(Contact::Team {
            rows: Rc::new(rows),
            pinned: team_pinned_rc.to_vec(),
            fingerprint,
        });
    }
    let carrying = s.bot_carried.is_some();
    for (group, members) in personal_groups(s, normal) {
        if members.is_empty() && !carrying {
            continue;
        }
        let id = group.and_then(|g| g.str_nonempty("id")).unwrap_or("none");
        // Without another section all Bots stay visible. Pinned faces only need
        // an ungrouped heading to reopen an existing fold.
        let folded = s.folded_groups.contains(id) && (id != "none" || members.len() < visible);
        let headed = carrying || id != "none" || folded || members.len() + pinned.len() < visible;
        if headed {
            let news = folded && members.iter().any(|&i| s.bots[i]["unread"] == true);
            let name = match group {
                Some(g) => g["name"].as_str().unwrap_or("").to_owned(),
                None => tr("未分组"),
            };
            contacts_rows.push(Contact::Group(id.to_owned(), name, news, 0));
        }
        if !folded {
            contacts_rows.extend(members.into_iter().map(Contact::Bot));
        }
    }
    if !hidden.is_empty() {
        contacts_rows.push(Contact::HiddenGroup {
            count: hidden.len(),
            rooms: false,
        });
        if s.hidden_bots_open {
            contacts_rows.extend(hidden.iter().copied().map(Contact::Hidden));
        }
    }
    CachedSidebarContacts {
        fingerprint,
        pinned: Rc::from(pinned),
        team_pinned: team_pinned_rc,
        rows: Rc::new(contacts_rows),
        visible,
    }
}

fn cached_sidebar_contacts(s: &State, narrow: bool) -> CachedSidebarContacts {
    let fp = sidebar_contacts_fingerprint(s, narrow);
    SIDEBAR_CONTACTS_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.fingerprint == fp
        {
            return cached.clone();
        }
        let built = build_sidebar_contacts(s, narrow, fp);
        *slot = Some(built.clone());
        built
    })
}

pub(super) fn sidebar(s: &State, k: &Kit, narrow: bool, width: f32) -> El {
    let desktop = island_dock::detached(s, BOT);
    let CachedSidebarContacts {
        fingerprint,
        pinned,
        team_pinned,
        rows: shown,
        visible,
    } = cached_sidebar_contacts(s, narrow);
    let empty = visible == 0;
    super::motion::observe_pins(
        s,
        team_pinned
            .iter()
            .chain(pinned.iter())
            .filter_map(|&i| s.bots[i]["id"].as_str()),
    );
    let list = contact_list(
        s,
        Rc::clone(&shown),
        fingerprint,
        k,
        narrow,
        width,
        0,
        false,
    )
    .key("bot-rows");
    // An offscreen heading keeps the rect it was last drawn at; only those in view take a drop.
    let list = list.on_visible_rows(move |s: &mut State, rows| {
        s.bot_groups_shown = shown[rows.start.min(shown.len())..rows.end.min(shown.len())]
            .iter()
            .filter_map(|row| match row {
                Contact::Group(id, ..) => Some(id.clone()),
                _ => None,
            })
            .collect();
        false
    });
    let contacts =
        col()
            .key("contacts")
            .grow(1.0)
            .min_h(0.0)
            .pb(8.0)
            .child(super::parts::scrollbar(
                k,
                col()
                    .key("bot-scroll")
                    // The thumb runs in the panel's inset, so the rows keep the same 8pt on either
                    // side. The insets are the viewport's own, with `LIST_TOP` above: a card that
                    // stood on the edge the viewport clips at lost a side of its outline when the
                    // display's scale put that edge between two pixels.
                    .pl(8.0)
                    .pt(LIST_TOP)
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .children(pinned_grid(
                        s,
                        k,
                        width,
                        &pinned,
                        !narrow,
                        crate::theme::radius::MD,
                    ))
                    .child(list),
            ));
    let header_switcher = (narrow && !cfg!(any(target_os = "macos", windows)))
        .then(|| s.hooks.navigation().team_switcher_trigger(s, k, true))
        .flatten();
    let key_size = island_dock::key_size(s, BOT);
    let direct = !super::room::can_create(s) && !super::vault::team_admin_here(s);
    let add_label = tr(if direct { "新建 Bot" } else { "新建" });
    s.motion.mark_mounted_anchor("new-bot");
    let head = island_dock::header("bot-panel-header")
        .pl(TITLE_START)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .child(
                    text("Bot")
                        .role("heading")
                        .font(crate::theme::font(k, 15., 600.))
                        .color(k.c.text_base),
                )
                .children(header_switcher),
        )
        .child(
            icon_button(
                "sidebar-search",
                tr("搜索 Bot 和聊天记录"),
                &icons::SEARCH,
                key_size,
                k,
                |s| {
                    s.open_search();
                },
            )
            .size(key_size, key_size),
        )
        .child(
            icon_button("new-bot", add_label, &icons::PLUS, key_size, k, move |s| {
                if s.panel.as_deref() == Some("bot-add") {
                    panels::close(s);
                } else {
                    s.menu_at = None;
                    if direct {
                        open_new_bot(s);
                    } else {
                        open_panel(s, "bot-add", None);
                    }
                }
            })
            .size(key_size, key_size),
        );
    let head = island_dock::header_actions(
        s,
        k,
        BOT,
        "bot-panel-header",
        head,
        None,
        "sidebar-minimize",
    );
    let mut bot_panel = col().key("bot-panel").grow(1.0).min_h(0.0).child(head);
    if narrow
        && s.selected.is_none()
        && let Some(error) = &s.error
    {
        let toast = super::parts::toast(k, "bot-error-toast", error, |s| s.error = None);
        bot_panel = bot_panel.child(
            row()
                .w_full()
                .px(12.0)
                .mb(8.0)
                .justify_center()
                .child(toast.shrink().min_w(0.0)),
        );
    }
    let bot_panel = bot_panel.children(guest_banner(s, k)).child(contacts);
    let bot_panel = if narrow {
        bot_panel
    } else {
        crate::theme::surface(bot_panel, s, k, 1)
    };
    let mut dock = col()
        .key("sidebar")
        .h_full()
        .min_h(0.0)
        .min_w(if narrow || desktop { 0.0 } else { 230.0 })
        .child(bot_panel);
    if empty {
        let mut note = empty_state(s, k, &panels::icons::BOT, &tr("还没有 Bot"), true);
        if narrow {
            note = note.child(button_off(
                "sidebar-empty-new",
                tr("新建 Bot"),
                k,
                s.busy || !s.ready,
                open_new_bot,
            ));
        }
        dock = dock.child(col().w_full().padding(8.0).child(note));
    }
    dock
}

fn contact_rows_info(s: &State, rows: &[Contact], start: usize) -> (bool, bool, bool) {
    let (mut has_selected, mut has_cards, mut has_computer) = (false, false, false);
    let selected = s.selected.as_deref();
    for row in &rows[start..] {
        match row {
            Contact::Bot(i) | Contact::Hidden(i) => {
                if let Some(bot) = s.bots.get(*i) {
                    if selected.is_some() && bot["id"].as_str() == selected {
                        has_selected = true;
                    }
                    if bot["computer"].is_string() {
                        has_computer = true;
                    }
                }
            }
            Contact::Card(..) => has_cards = true,
            Contact::Team {
                rows: inner,
                pinned,
                ..
            } => {
                for &i in pinned {
                    if let Some(bot) = s.bots.get(i) {
                        if selected.is_some() && bot["id"].as_str() == selected {
                            has_selected = true;
                        }
                        if bot["computer"].is_string() {
                            has_computer = true;
                        }
                    }
                }
                let (sel, cards, comp) = contact_rows_info(s, inner, 0);
                has_selected |= sel;
                has_cards |= cards;
                has_computer |= comp;
            }
            _ => {}
        }
    }
    (has_selected, has_cards, has_computer)
}

fn computers_cache_fingerprint(s: &State) -> (u64, u64) {
    let mut fp = FastFingerprint::new();
    for bot in &s.bots {
        if bot["computer"].is_string() {
            let key = crate::model::computers_for(bot);
            fp.str(&key);
            if let Some(value) = s.panel_cache.get(&key) {
                fp.json(value);
            }
        }
    }
    fp.finish()
}

// The team card shares the outer scroll viewport. Its heading and pins precede
// the virtual rows so the card keeps its continuous outline and only visible Bots mount.
#[allow(clippy::too_many_arguments)]
fn contact_list(
    s: &State,
    rows: Rc<Vec<Contact>>,
    rows_version: (u64, u64),
    k: &Kit,
    narrow: bool,
    width: f32,
    start: usize,
    in_team: bool,
) -> El {
    let (has_selected, has_cards, has_computer) = contact_rows_info(s, &rows, start);
    let count = rows.len() - start;
    let keys = Rc::clone(&rows);
    let kit = k.clone();
    let list = super::virtual_column().gap(2.0).virtual_rows(
        count,
        ROW,
        move |s: &State, i| Cow::Owned(contact_key(s, &keys[start + i])),
        move |s: &State, i| contact_row(s, &kit, narrow, width, &rows[start + i], in_team),
    );
    if has_cards {
        return list;
    }
    let selected_in_list = has_selected.then_some(s.selected.as_deref()).flatten();
    let selected_reading = has_selected && s.composer.focused && !s.composer.text.is_empty();
    let carry_target = s.bot_carried.as_ref().and_then(|(at, ..)| landing(s, *at));
    let computers_fp = if has_computer {
        computers_cache_fingerprint(s)
    } else {
        (0, 0)
    };
    // Both trays can arm a batch of the same size with different targets.
    let batch_confirm = s.waiting_batch_confirm.as_ref().map(|(mode, items)| {
        let mut fp = FastFingerprint::new();
        for item in items {
            fp.str(&item.id);
            fp.str(&item.payload_hash);
            fp.str(item.bot.as_deref().unwrap_or_default());
        }
        (mode.as_str(), fp.finish())
    });
    list.virtual_rows_version((
        (rows_version, count, start, in_team, narrow, width.to_bits()),
        (
            selected_in_list,
            selected_reading,
            s.intros.hover.as_deref(),
            carry_target,
        ),
        (
            s.ready,
            s.busy,
            s.review.is_some(),
            s.waiting_retry.is_some(),
            batch_confirm,
            computers_fp,
            super::conversation::typing(s, super::quota::PHONE),
        ),
        (
            k.dark,
            k.is_increased_contrast(),
            s.theme_mode.as_str(),
            s.glass_mode.as_str(),
            s.colour_theme.as_str(),
            s.language.as_str(),
            s.font_size.to_bits(),
            s.ui_size.to_bits(),
            s.motion.reduced_motion(),
            s.characters.still(),
            s.characters.pixels.get().to_bits(),
        ),
    ))
}

/// Inside a workbench handed over by a colleague: whose it is, and the way back to one's own.
fn guest_banner(s: &State, k: &Kit) -> Option<El> {
    let user = s.team().filter(|team| team["guest"] == true)?["user"]
        .as_str()
        .unwrap_or_default();
    let name = s
        .hooks
        .navigation()
        .handed_workbenches(s)
        .into_iter()
        .find(|(id, _)| id == user)
        .map_or_else(|| user.to_owned(), |(_, name)| name);
    Some(
        col()
            .key("sidebar-guest")
            .mx(8.0)
            .mb(8.0)
            .padding(10.0)
            .gap(8.0)
            .radius(crate::theme::radius::MD)
            .fill(crate::theme::well_fill(k))
            .border(1.0, crate::theme::accent_line(k, k.c.bg_accent.alpha(0.35)))
            .child(
                text(genmubot_client_core::i18n::t("{0}的工作台", &[&name]))
                    .font(font(k, 13.0, 600.0))
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .max_lines(1),
            )
            .child(
                panels::line_action(
                    k,
                    "sidebar-guest-back",
                    "回到自己的工作台",
                    s.busy,
                    |s| {
                        island_dock::show_workbench(s, BOT);
                        s.with_hooks(|h, s| h.navigation().open_handed_workbench(s, None));
                    },
                )
                .self_start(),
            ),
    )
}

fn contact_key(s: &State, contact: &Contact) -> String {
    match contact {
        Contact::Heading(id, _) | Contact::Group(id, ..) => format!("group-{id}"),
        Contact::Team { .. } => "team-bot-bubble".into(),
        Contact::HiddenGroup { rooms, .. } => if *rooms {
            "group-hidden-rooms"
        } else {
            "group-hidden"
        }
        .into(),
        Contact::Bot(index) => {
            format!("bot-{}", s.bots[*index]["id"].as_str().unwrap_or(""))
        }
        Contact::Hidden(index) => {
            format!("bot-hidden-{}", s.bots[*index]["id"].as_str().unwrap_or(""))
        }
        Contact::Card(n, _) => {
            format!("waiting-row-{}", s.waiting[*n]["id"].as_str().unwrap_or(""))
        }
        Contact::WaitingTray { rooms, .. } => if *rooms {
            ROOMS_WAITING_TRAY_GROUP
        } else {
            WAITING_TRAY_GROUP
        }
        .into(),
    }
}

fn contact_row(
    s: &State,
    k: &Kit,
    narrow: bool,
    width: f32,
    contact: &Contact,
    in_team: bool,
) -> El {
    let row_corner = if in_team {
        crate::theme::radius::SM
    } else {
        crate::theme::radius::MD
    };
    match contact {
        Contact::Team {
            rows,
            pinned,
            fingerprint,
        } => {
            let folded = s.folded_groups.contains(TEAM_GROUP);
            let mut card = col()
                .role("group")
                .label(tr("团队 Bot"))
                .w_full()
                .padding(2.0)
                .gap(2.0)
                .radius(crate::theme::radius::MD)
                .fill(k.c.bg_accent.alpha(if folded { 0.14 } else { 0.10 }))
                .border(1.0, crate::theme::accent_line(k, k.c.bg_accent.alpha(0.42)));
            let heading = &rows[0];
            card = card.child(
                contact_row(s, k, narrow, width, heading, true).key(contact_key(s, heading)),
            );
            if !folded {
                card = card
                    .children(
                        pinned_grid(s, k, width - 4.0, pinned, !narrow, crate::theme::radius::SM)
                            .map(|grid| grid.key("team-pinned-bots")),
                    )
                    .children((rows.len() > 1).then(|| {
                        contact_list(s, Rc::clone(rows), *fingerprint, k, narrow, width, 1, true)
                            .key("team-bot-rows")
                    }));
            }
            card
        }
        Contact::Bot(index) => bot_row(s, &s.bots[*index], k, !narrow, row_corner),
        Contact::Card(n, rowed) => {
            let action = &s.waiting[*n];
            let from = (!rowed)
                .then(|| s.bots.iter().find(|bot| bot["id"] == action["home"]))
                .flatten()
                .and_then(|bot| bot["name"].as_str());
            col()
                .w_full()
                .px(8.0)
                .pb(6.0)
                .child(super::timeline::waiting_card(s, action, from, k))
        }
        Contact::WaitingTray { indices, rooms } => waiting_tray(s, k, indices, *rooms),
        Contact::HiddenGroup { count, rooms } => hidden_group_row(s, *count, *rooms, k),
        Contact::Hidden(index) => hidden_row(s, &s.bots[*index], k),
        // SectionHeading: the shared 12/500 heading with its hairline.
        Contact::Heading(id, name) => {
            let start = match id.as_str() {
                "waiting" => review::start_key(s, k, false),
                "room-waiting" => review::start_key(s, k, true),
                _ => None,
            };
            let height = if start.is_some() { 32.0 } else { 24.0 };
            super::panels::heading_with(k, name, start)
                .min_h(height)
                .pl(HEADING_START)
                .pr(HEADING_END)
        }
        Contact::Group(id, name, news, approvals) => {
            let open = !s.folded_groups.contains(id);
            let id = id.clone();
            let dot =
                news.then(|| super::badge::dot(tr("未读"), k).key(format!("group-news-{id}")));
            let end = row()
                .key(format!("group-end-{id}"))
                .gap(6.0)
                .center_y()
                .children(dot)
                .children(
                    approval_badge(*approvals, k)
                        .map(|badge| badge.key(format!("group-approvals-{id}"))),
                )
                .child(mark(super::disclosure_chevron(k, open)));
            let heading = if id == TEAM_GROUP {
                row()
                    .w_full()
                    .h(28.0)
                    .pl(6.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        rune::icon(&icons::USERS, 16.0)
                            .key("team-group-icon")
                            .color(k.c.icon_base)
                            .a11y_hidden(),
                    )
                    .child(
                        text(name)
                            .font(font(k, 12.0, 600.0))
                            .color(k.c.text_accent)
                            .max_lines(1)
                            .grow(1.0),
                    )
                    .child(end)
            } else if !id.starts_with(TEAM_GROUP) {
                let target = s.bot_carried.as_ref().and_then(|(at, ..)| landing(s, *at));
                let drawn = format!("group-{id}");
                s.motion.mark_mounted_anchor(&drawn);
                let heading = super::panels::heading_with(k, name, Some(end))
                    .h(24.0)
                    .pl(HEADING_START)
                    .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
                        s.motion.record_anchor(&drawn, rect);
                        tx.live_only();
                    });
                if target.as_deref() == Some(id.as_str()) {
                    heading.fill(k.c.bg_accent.alpha(0.14))
                } else {
                    heading
                }
            } else {
                super::panels::heading_with(k, name, Some(end))
                    .h(24.0)
                    .pl(12.0)
            };
            // Team headings sit 2pt inside their card. Other groups are standalone rows.
            let corner = if in_team || id == TEAM_GROUP {
                crate::theme::radius::SM
            } else {
                crate::theme::radius::MD
            };
            super::icon_key::keeps_typing(heading, super::quota::PHONE)
                .pr(HEADING_END)
                .hover(crate::theme::hover_fill(k))
                .role("button")
                .label(name.clone())
                .expanded(open)
                .focusable(true)
                .focus_halo(k, corner)
                .on_press(move |s: &mut State| {
                    if !s.folded_groups.remove(&id) {
                        s.folded_groups.insert(id.clone());
                    }
                })
        }
    }
}

pub(super) fn tray_action_summary(s: &State, action: &Value) -> String {
    let connector = action["connector"].as_str().unwrap_or("");
    let request = &action["request"];
    let path = request["path"].as_str().unwrap_or("");
    if connector == "question" || (connector.is_empty() && request["body"]["questions"].is_array())
    {
        let first = &request["body"]["questions"][0];
        if first["secret"] == true {
            return tr("安全输入");
        }
        if let Some(service) = first["connector"].as_str() {
            let name = genmubot_client_core::i18n::t_server(super::timeline::approvals::connector(
                s, service,
            ));
            return genmubot_client_core::i18n::t("连接 {0}", &[&name]);
        }
        return first["question"]
            .as_str()
            .filter(|q| !q.trim().is_empty())
            .map_or_else(|| tr("向你提问"), str::to_owned);
    }
    if connector == "permission" {
        let tool = path.trim_start_matches('/');
        return genmubot_client_core::i18n::t("Bot 想用 {0}", &[tool]);
    }
    if connector == "computer" {
        let app = request["body"]["app"].as_str().unwrap_or("");
        if app == "shell" || app.starts_with("shell:") {
            return tr("运行命令和读写文件");
        }
        let name = request["body"]["name"].as_str().unwrap_or(app);
        return genmubot_client_core::i18n::t("操作 {0}", &[name]);
    }
    let name = action
        .str_nonempty("connector_name")
        .unwrap_or_else(|| super::timeline::approvals::connector(s, connector));
    let doing = super::timeline::approvals::doing(request["method"].as_str().unwrap_or(""), path);
    if let Some(account) = action.str_nonempty("connector_account") {
        format!("{name}\u{2003}{doing}\u{2003}{account}")
    } else if name.is_empty() {
        doing
    } else {
        format!("{name}\u{2003}{doing}")
    }
}

fn company_needs_record_preview(path: &str) -> bool {
    if let Some(user) = path.strip_prefix("/company/people/") {
        return !user.is_empty() && !user.contains('/');
    }
    [
        "/company/clients",
        "/company/contracts",
        "/company/costs",
        "/company/petty-cash",
    ]
    .iter()
    .any(|base| {
        path.strip_prefix(base).is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix('/')
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

/// High-risk and preview-gated cards stay per-card explicit approval and are excluded from batch
/// approve (matching `server/src/approvals.rs::batch_approve_refused`).
pub(crate) fn batch_approve_eligible(action: &Value) -> bool {
    let connector = action["connector"].as_str().unwrap_or_default();
    let request = &action["request"];
    let method = request["method"].as_str().unwrap_or_default();
    let path = request["path"].as_str().unwrap_or_default();
    let body = &request["body"];
    match connector {
        "question" | "ssh-deploy" | "computer" | "mail" | "room_invite" => false,
        "company" => !company_needs_record_preview(path),
        "permission" => {
            path.trim_start_matches('/') != "Permissions"
                && body["input"]["dangerouslyDisableSandbox"] != true
        }
        "github" => {
            let lower = path.to_ascii_lowercase();
            !(method == "PUSH"
                || method == "DELETE"
                || body["force"] == true
                || ["delete", "remove", "destroy", "merge", "transfer"]
                    .iter()
                    .any(|word| lower.contains(word)))
        }
        _ => true,
    }
}

/// The two trays can be open together. Keep the original targets even if more arrive.
fn tray_confirmation(
    s: &State,
    rooms: bool,
) -> Option<&(String, Vec<crate::model::BatchActionItem>)> {
    let batch @ (mode, items) = s.waiting_batch_confirm.as_ref()?;
    let approve = match mode.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return None,
    };
    let eligible = |item: &crate::model::BatchActionItem| {
        s.waiting.iter().any(|action| {
            if action["id"] != item.id
                || action["payload_hash"] != item.payload_hash
                || !action_pending(action)
                || action["connector"] == "question"
                || (approve && !batch_approve_eligible(action))
            {
                return false;
            }
            let home = waiting_home(action);
            let bot = action.str_nonempty("bot_id").unwrap_or(home);
            let team = s
                .bots
                .iter()
                .find(|b| b["id"] == bot && b["team"].is_object());
            item.bot.as_deref() == team.map(|_| bot)
                && s.bots.iter().any(|b| {
                    b["id"] == home
                        && b["members"].is_array() == rooms
                        && b["hidden"] != true
                        && b["deleted"] != true
                })
                && (rooms || !approval_outside_chat(s, action))
        })
    };
    (items.len() >= 2 && items.iter().all(eligible)).then_some(batch)
}

fn waiting_tray(s: &State, k: &Kit, indices: &[usize], rooms: bool) -> El {
    let group_key = if rooms {
        ROOMS_WAITING_TRAY_GROUP
    } else {
        WAITING_TRAY_GROUP
    };
    let toggle_key = if rooms {
        "rooms-waiting-tray-toggle"
    } else {
        "waiting-tray-toggle"
    };
    let item_prefix = if rooms {
        "rooms-waiting-tray-item"
    } else {
        "waiting-tray-item"
    };
    let batch_key = |name: &str| {
        if rooms {
            format!("rooms-waiting-batch-{name}")
        } else {
            format!("waiting-batch-{name}")
        }
    };
    let pane = if rooms { COLLAB } else { BOT };
    let open = !s.folded_groups.contains(group_key);
    let count = indices.len();
    let title = if indices.iter().any(|&i| {
        s.waiting
            .get(i)
            .is_some_and(|action| action["connector"] == "question")
    }) {
        genmubot_client_core::i18n::t("{0} 项等你处理", &[&count.to_string()])
    } else {
        genmubot_client_core::i18n::t("待审批 ({0})", &[&count.to_string()])
    };
    let md = crate::theme::radius::MD;
    let header = super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(toggle_key)
        .role("button")
        .label(title.clone())
        .expanded(open)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(TRAY_PAD)
        .gap(6.0)
        .center_y()
        .hover(crate::theme::hover_fill(k))
        .corners(if open { [md, md, 0.0, 0.0] } else { [md; 4] })
        .focus_ring(1.5, -1.5, k.c.border_focus)
        .child(
            text(title)
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_accent)
                .max_lines(1)
                .grow(1.0),
        )
        .child(mark(super::disclosure_chevron(k, open)))
        .on_press(move |s: &mut State| {
            if !s.folded_groups.remove(group_key) {
                s.folded_groups.insert(group_key.into());
                if tray_confirmation(s, rooms).is_some() {
                    s.waiting_batch_confirm = None;
                }
            }
        });
    let mut card = crate::theme::card(k)
        .w_full()
        .clip_rounded(crate::theme::radius::MD)
        .child(header);
    if !open {
        return col().w_full().pb(4.0).child(card);
    }
    let bot_by_id: std::collections::HashMap<&str, &Value> = s
        .bots
        .iter()
        .filter_map(|b| Some((b["id"].as_str()?, b)))
        .collect();
    let mut decidable_reject_items = Vec::new();
    let mut decidable_approve_items = Vec::new();
    for &idx in indices {
        let Some(action) = s.waiting.get(idx) else {
            continue;
        };
        let id = action["id"].as_str().unwrap_or("").to_owned();
        let payload_hash = action["payload_hash"].as_str().unwrap_or("").to_owned();
        let home = waiting_home(action).to_owned();
        let action_bot = action.str_nonempty("bot_id").unwrap_or(&home);
        let team_bot = bot_by_id
            .get(action_bot)
            .is_some_and(|b| b["team"].is_object())
            .then(|| action_bot.to_owned());
        if !payload_hash.is_empty() && action["connector"] != "question" {
            let item = crate::model::BatchActionItem {
                id: id.clone(),
                payload_hash,
                bot: team_bot,
            };
            if batch_approve_eligible(action) {
                decidable_approve_items.push(item.clone());
            }
            decidable_reject_items.push(item);
        }
        let thread = action.str_nonempty("thread").map(str::to_owned);
        let bot_name = bot_by_id
            .get(home.as_str())
            .and_then(|b| b["name"].as_str())
            .unwrap_or("Bot")
            .to_owned();
        let summary = tray_action_summary(s, action);
        let a11y_label = format!("{bot_name}, {summary}");
        card = card
            .child(crate::theme::hairline(k))
            .child(super::list_row::boxed(
                k,
                row()
                    .key(format!("{item_prefix}-{id}"))
                    .role("button")
                    .label(a11y_label)
                    .focusable(true)
                    .w_full()
                    .min_h(28.0)
                    .px(TRAY_PAD)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .child(super::titled(
                        k,
                        text(bot_name)
                            .font(font(k, 12.0, 600.0))
                            .color(k.c.text_base)
                            .max_lines(1)
                            .truncate(),
                        &summary,
                        k.c.text_muted,
                    ))
                    .child(mark(super::disclosure_chevron(k, false)))
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        reveal_from(s, pane);
                        // A click in the chat already open should scroll to the actual question
                        // or approval, even when the reader is looking at older messages.
                        let target_thread = s.normalize_bot_thread(&home, thread.as_deref());
                        if s.selected.as_deref() == Some(home.as_str())
                            && s.thread.as_deref() == target_thread
                            && let Some(entry_id) = s
                                .messages
                                .iter()
                                .find(|m| m["action"]["id"] == id)
                                .and_then(crate::model::message_entry_id)
                        {
                            super::chat_side::jump_to_waiting(s, tx, &home, entry_id);
                        } else {
                            s.select_bot_and_thread(&home, thread.as_deref());
                            if s.is_room_selected() {
                                super::coordination::open_records(s);
                            }
                        }
                        super::conversation::type_next(s, tx);
                    }),
            ));
    }
    if decidable_reject_items.len() >= 2 {
        let disabled = !s.ready || s.busy;
        card = card.child(crate::theme::hairline(k));
        if let Some(snapshot) = tray_confirmation(s, rooms) {
            let (mode, snapshot_items) = snapshot;
            let approve = mode == "approve";
            let armed = snapshot.clone();
            let prompt = if approve {
                genmubot_client_core::i18n::t(
                    "确认全部批准 {0} 项？",
                    &[&snapshot_items.len().to_string()],
                )
            } else {
                genmubot_client_core::i18n::t(
                    "确认全部拒绝 {0} 项？",
                    &[&snapshot_items.len().to_string()],
                )
            };
            card = card.child(
                col()
                    .key(batch_key("confirm-bar"))
                    .w_full()
                    .px(TRAY_PAD)
                    .py(8.0)
                    .gap(6.0)
                    .child(
                        text(prompt)
                            .key(batch_key("confirm-prompt"))
                            .font(font(k, 12.0, 500.0))
                            .color(if approve {
                                k.c.text_base
                            } else {
                                crate::theme::danger(k)
                            })
                            .wrap_anywhere(),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .flex_wrap()
                            .justify_end()
                            .child(super::panels::beside_chat(
                                s,
                                k,
                                rune_kit::ButtonVariant::Ghost,
                                &batch_key("cancel"),
                                "取消",
                                disabled,
                                move |s| {
                                    if tray_confirmation(s, rooms).is_some() {
                                        s.waiting_batch_confirm = None;
                                    }
                                },
                            ))
                            .child(super::panels::beside_chat(
                                s,
                                k,
                                if approve {
                                    rune_kit::ButtonVariant::Submit
                                } else {
                                    rune_kit::ButtonVariant::Neutral
                                },
                                &batch_key("confirm"),
                                if approve {
                                    "全部批准"
                                } else {
                                    "全部拒绝"
                                },
                                disabled,
                                move |s| {
                                    if s.ready
                                        && !s.busy
                                        && tray_confirmation(s, rooms) == Some(&armed)
                                        && let Some((_, items)) = s.waiting_batch_confirm.take()
                                    {
                                        s.dispatch(Action::BatchActions { items, approve });
                                    }
                                },
                            )),
                    ),
            );
        } else {
            let reject_items = decidable_reject_items;
            let mut actions_row = row()
                .key(batch_key("actions"))
                .w_full()
                .px(TRAY_PAD)
                .py(8.0)
                .gap(6.0)
                .flex_wrap()
                .justify_end()
                .child(super::panels::beside_chat(
                    s,
                    k,
                    rune_kit::ButtonVariant::Neutral,
                    &batch_key("reject"),
                    "全部拒绝",
                    disabled,
                    move |s| {
                        s.waiting_batch_confirm = Some(("reject".into(), reject_items.clone()));
                    },
                ));
            if decidable_approve_items.len() >= 2 {
                let approve_items = decidable_approve_items;
                actions_row = actions_row.child(super::panels::beside_chat(
                    s,
                    k,
                    rune_kit::ButtonVariant::Submit,
                    &batch_key("approve"),
                    "全部批准",
                    disabled,
                    move |s| {
                        s.waiting_batch_confirm = Some(("approve".into(), approve_items.clone()));
                    },
                ));
            }
            card = card.child(actions_row);
        }
    }
    col().w_full().pb(4.0).child(card)
}

fn pinned_grid(
    s: &State,
    k: &Kit,
    width: f32,
    pinned: &[usize],
    draggable: bool,
    corner: f32,
) -> Option<El> {
    (!pinned.is_empty()).then(|| {
        let mut grid = row()
            .key("pinned-bots")
            .gap(2.0)
            .pb(6.0)
            .flex_wrap()
            .transition(rune::Transition::none());
        for &i in pinned {
            let bot = &s.bots[i];
            let id = bot["id"].as_str().unwrap_or("").to_owned();
            let menu_id = id.clone();
            let hover_id = format!("sidebar:{id}:56");
            let name = bot["name"].as_str().unwrap_or("Bot");
            let chosen = s.selected.as_deref() == Some(&id);
            let tile = col()
                .key(format!("bot-{id}"))
                .on_hover_change(move |s: &mut State, inside, tx| {
                    crate::art::hover_control(s, &hover_id, inside);
                    tx.wake_after(std::time::Duration::ZERO);
                    tx.live_only();
                })
                .role("button")
                .label(name)
                .focusable(true)
                .w(((width - 20.0) / 3.0).max(0.0))
                .min_h(88.0)
                .pt(6.0)
                .pb(4.0)
                // gap 4, plus the 6pt of line box around the inline avatar.
                .gap(10.0)
                .items_center()
                .radius(corner)
                .fill(Color::TRANSPARENT)
                .transition(rune::Transition::none())
                .hover(crate::theme::hover_fill(k))
                .press(k.c.pressed)
                .focus_halo(k, corner)
                .child(super::motion::pinned_avatar(
                    s,
                    &id,
                    super::bot_intro::watch(s, el().size(56.0, 56.0), &id)
                        .child(face(s, bot, 56.0, k))
                        .children(avatar_badge(bot, 56.0, k))
                        .children(node_badge(s, bot, k))
                        .children(pending_badge(bot, k).map(|badge| badge.absolute(42.0, 0.0)))
                        .children(working(s, bot, 56.0, k)),
                ))
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(
                            text(name)
                                .font(font(k, 12.0, 500.0))
                                .color(if chosen {
                                    // A chosen tile's name is the accent's ink.
                                    k.c.text_accent
                                } else {
                                    k.c.text_base
                                })
                                .max_lines(1)
                                .max_w(74.0),
                        )
                        .children(unread_dot(bot["unread"] == true, k)),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| press_row(s, tx, &id))
                .on_secondary_press(move |s: &mut State, p, _| row_menu(s, &menu_id, p));
            let tile = if draggable
                && cfg!(any(target_os = "macos", target_os = "windows"))
                && island_dock::companions::eligible(bot)
            {
                carry(tile, bot)
            } else {
                tile
            };
            // A chosen tile stands on `theme::chosen` like a chosen list row, which also marks
            // it in solid mode, where the accent ink is the text ink.
            grid = grid.child(if chosen {
                crate::theme::chosen(k, tile)
            } else {
                tile
            });
        }
        grid
    })
}

/// A contact's face, 1.3 times the list row's old 32pt, and the row that holds it.
const AVATAR: f32 = 42.0;

#[derive(Default)]
struct BotBuckets {
    pinned: Vec<usize>,
    waiting: Vec<usize>,
    team_pinned: Vec<usize>,
    team: Vec<usize>,
    normal: Vec<usize>,
    hidden: Vec<usize>,
    visible: usize,
}

fn partition_bots(s: &State) -> BotBuckets {
    let mut buckets = BotBuckets::default();
    for (i, bot) in s.bots.iter().enumerate() {
        if bot["deleted"] == true
            || bot.str_nonempty("id").is_none()
            || bot["members"].is_array()
            || bot["special"] == "cat"
        {
            continue;
        }
        if bot["hidden"] == true {
            buckets.hidden.push(i);
            continue;
        }
        buckets.visible += 1;
        let group = match (bot["team"].is_object(), bot["pinned"] == true) {
            (true, true) => &mut buckets.team_pinned,
            (true, false) => &mut buckets.team,
            (false, true) => &mut buckets.pinned,
            (false, false)
                if pending_count(bot) > 0
                    || (bot["unread"] == true && bot_status(bot) == Some(BotStatus::Failed)) =>
            {
                &mut buckets.waiting
            }
            (false, false) => &mut buckets.normal,
        };
        group.push(i);
    }
    for group in [
        &mut buckets.waiting,
        &mut buckets.normal,
        &mut buckets.pinned,
        &mut buckets.team_pinned,
        &mut buckets.team,
    ] {
        if group.iter().skip(1).any(|&i| s.bots[i]["main"] == true) {
            group.sort_by_key(|&i| s.bots[i]["main"] != true);
        }
    }
    buckets
}

fn by_department(
    s: &State,
    team: Vec<usize>,
) -> impl ExactSizeIterator<Item = (Option<&str>, Vec<usize>)> {
    let mut departments = std::collections::BTreeMap::new();
    for i in team {
        let id = s.bots[i]["team"]["department"].as_str();
        departments
            .entry((id.is_none(), id))
            .or_insert_with(Vec::new)
            .push(i);
    }
    departments
        .into_iter()
        .map(|((_, id), members)| (id, members))
}

// Both the panel and its shortcuts keep Bots whose group has not arrived yet
// under Ungrouped. Never drop a row or scan all previous Bots for every item.
fn personal_groups(s: &State, normal: Vec<usize>) -> Vec<(Option<&Value>, Vec<usize>)> {
    if s.groups.is_empty() {
        return vec![(None, normal)];
    }
    let mut groups = Vec::with_capacity(1 + s.groups.len());
    groups.push((None, Vec::new()));
    let mut slots = std::collections::HashMap::with_capacity(s.groups.len());
    for group in &s.groups {
        if let Some(id) = group.str_nonempty("id") {
            slots.entry(id).or_insert_with(|| {
                groups.push((Some(group), Vec::new()));
                groups.len() - 1
            });
        }
    }
    for i in normal {
        let slot = s.bots[i]
            .str_nonempty("group_id")
            .and_then(|id| slots.get(id))
            .copied()
            .unwrap_or(0);
        groups[slot].1.push(i);
    }
    groups
}

pub(super) fn ordered_visible_bot_ids(s: &State) -> Vec<&str> {
    let b = partition_bots(s);
    let mut ids = Vec::with_capacity(b.visible);
    let mut append = |members: Vec<usize>| {
        ids.extend(
            members
                .into_iter()
                .filter_map(|i| s.bots[i].str_nonempty("id")),
        );
    };
    append(b.pinned);
    append(b.waiting);
    append(b.team_pinned);
    for (_, members) in by_department(s, b.team) {
        append(members);
    }
    for (_, members) in personal_groups(s, b.normal) {
        append(members);
    }
    // Preserve keyboard access to rooms after the numbered Bot rows.
    ids.extend(
        s.bots
            .iter()
            .filter(|b| listed_room(b))
            .filter_map(|b| b.str_nonempty("id")),
    );
    ids
}

/// Both list rows and pinned tiles use this corner badge. Only the team mark sits on a disc.
fn avatar_badge(bot: &Value, avatar: f32, k: &Kit) -> Option<El> {
    const SIZE: f32 = 20.0;
    let at = avatar - SIZE + 2.0;
    let badge = el().size(SIZE, SIZE).absolute(at, at).center();
    let collaboration = bot["room_mode"] == super::room::COMMANDER;
    if bot["team"].is_object() || collaboration {
        Some(
            badge
                .key("contact-team-mark")
                .label(tr(if collaboration {
                    "协作"
                } else {
                    "团队 Bot"
                }))
                .radius(crate::theme::radius::PILL)
                .border(1.5, k.c.page)
                .fill(k.c.bg_accent)
                .child(rune::icon(&icons::USERS, 13.0).color(k.c.submit_fg)),
        )
    } else if bot["main"] == true {
        Some(
            badge
                .key("contact-main-mark")
                .label(tr("主 Bot"))
                .child(icons::main_star(k, SIZE)),
        )
    } else {
        None
    }
}

/// A Bot set to run on another computer (an execution node) wears a screen on its top-left
/// corner, apart from the bottom-right one, which a team or main Bot may wear as well. Dark on
/// light and light on dark, so it doesn't pass for the accent-coloured team mark.
fn node_badge(s: &State, bot: &Value, k: &Kit) -> Option<El> {
    const SIZE: f32 = 20.0;
    let id = bot["computer"].as_str()?;
    let name = s
        .panel_cache
        .get(&crate::model::computers_for(bot))
        .and_then(|found| found["computers"].as_array())
        .into_iter()
        .flatten()
        .find(|computer| computer["id"] == id)
        .and_then(|computer| computer["name"].as_str());
    let label = match name {
        Some(name) => genmubot_client_core::i18n::t("运行在 {0}", &[name]),
        None => tr("运行在别的电脑上"),
    };
    Some(
        el().key("contact-node-mark")
            .label(label)
            .size(SIZE, SIZE)
            .absolute(-2.0, -2.0)
            .radius(crate::theme::radius::PILL)
            .border(1.5, k.c.page)
            .fill(k.c.text_base)
            .center()
            .child(rune::icon(&super::action_card::MONITOR, 13.0).color(k.c.page)),
    )
}

const ROW: f32 = 58.0;

/// A bot at work dances: its face hops on every beat while swaying side to side. The cat naps
/// (its z's under the face), and with reduced motion the still dots stand in for the dance.
fn working(s: &State, bot: &Value, size: f32, k: &Kit) -> Option<El> {
    let cat = bot["avatar_shape"] == "shape_13";
    (busy(bot) && (cat || s.motion.reduced_motion())).then(|| {
        // ThinkingDots is 28 wide and 20 tall with its dots in the middle 6.
        super::parts::thinking_dots(k, cat, s.motion.reduced_motion())
            .key("bot-working")
            .absolute((size - 28.0) / 2.0, size - 9.0)
    })
}

pub(super) fn busy(bot: &Value) -> bool {
    bot["working"]
        .as_bool()
        .unwrap_or(bot["can_change_provider"] == false)
}

/// One hop a beat, and a sway that crosses from one side to the other every two.
static DANCE_HOP: [[f32; 2]; 4] = [[0.0, 0.0], [0.35, 1.0], [0.7, 0.0], [1.0, 0.0]];
static DANCE_SWAY: [[f32; 2]; 5] = [[0.0, 0.5], [0.25, 1.0], [0.5, 0.5], [0.75, 0.0], [1.0, 0.5]];

fn face(s: &State, bot: &Value, size: f32, k: &Kit) -> El {
    let face = crate::art::sidebar_avatar(
        s,
        super::room::commander(s, bot).unwrap_or(bot),
        size,
        k.dark,
    );
    if !busy(bot) || bot["avatar_shape"] == "shape_13" || s.motion.reduced_motion() {
        return face;
    }
    dance(face, size)
}

/// A working Bot's dance for a `face` of `size`, wherever that face is drawn.
pub(crate) fn dance(face: El, size: f32) -> El {
    let step = |period, from, to, easing| {
        rune::LoopSpec::slide(period, from, to).easing(rune::Easing::Piecewise(easing))
    };
    let (hop, sway) = (size * 0.2, size * 0.14);
    el().key("bot-dancing")
        .child(
            el().child(face)
                .looping(step(0.6, [0.0, 0.0], [0.0, -hop / size], &DANCE_HOP)),
        )
        .looping(step(
            1.2,
            [-sway / size, 0.0],
            [sway / size, 0.0],
            &DANCE_SWAY,
        ))
}

/// The personal group under `at` (window points) a carried Bot would land in: its id, or "none"
/// for Ungrouped.
fn landing(s: &State, at: [f32; 2]) -> Option<String> {
    let ids = s
        .groups
        .iter()
        .filter_map(|g| g["id"].as_str())
        .chain(["none"]);
    let shown = |id: &String| s.bot_groups_shown.contains(id);
    ids.map(str::to_owned).filter(shown).find(|id| {
        s.motion
            .anchor(&format!("group-{id}"))
            .is_some_and(|heading| {
                let [x, y, w, h] = super::chat_drop::canvas_rect(s, heading);
                (x..x + w).contains(&at[0]) && (y..y + h).contains(&at[1])
            })
    })
}

/// A personal Bot's row dragged onto a group heading moves the Bot into that group.
fn carry(line: El, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let name = bot["name"].as_str().unwrap_or("Bot").to_owned();
    let now = bot.str_nonempty("group_id").unwrap_or("none").to_owned();
    let groupable = !bot["team"].is_object();
    line.on_drag(
        move |s: &mut State, d: &mut rune::Drag, tx: &mut rune::Tx| match d.phase {
            rune::Phase::Down => {}
            rune::Phase::Move => {
                if d.dx.hypot(d.dy) >= 6.0 || s.bot_carried.is_some() {
                    super::bot_intro::put_away(s);
                    let at = super::chat_drop::pointer(s, d);
                    let shown = island_dock::companions::follow(s, &id, d, tx);
                    let prev = s.bot_carried.replace((at, id.clone(), name.clone()));
                    // The native face follows independently. Only redraw the
                    // roster as the pointer enters or leaves a group heading.
                    if shown && prev.is_some_and(|(last, ..)| landing(s, last) == landing(s, at)) {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else {
                    tx.live_only();
                }
            }
            rune::Phase::Up => {
                let carried = s.bot_carried.take();
                let Some((at, ..)) = carried.filter(|_| !d.cancelled()) else {
                    island_dock::companions::cancel_drag(s);
                    return;
                };
                if island_dock::companions::detach(s, &id, d, tx) || !groupable {
                    return;
                }
                let Some(group) = landing(s, at).filter(|g| *g != now) else {
                    return;
                };
                if !super::bot_details::operations_locked(s) {
                    s.dispatch(Action::BotOperation(
                        crate::bot_operations::BotAction::MoveToGroup {
                            bot: id.clone(),
                            group: (group != "none").then_some(group),
                        },
                    ));
                }
            }
        },
    )
}

pub(super) fn bot_status(bot: &Value) -> Option<BotStatus> {
    if pending_count(bot) > 0 {
        Some(BotStatus::Waiting)
    } else if busy(bot) {
        Some(BotStatus::Working)
    } else if bot["unread_failed"]
        .as_bool()
        .unwrap_or_else(|| !bot["team"].is_object() && bot["last_failed"] == true)
    {
        Some(BotStatus::Failed)
    } else {
        None
    }
}

/// Returning from a desktop list must work even when the same chat is already selected.
pub(super) fn reveal_chat(s: &mut State) {
    reveal_from(s, BOT);
}

fn reveal_from(s: &mut State, pane: &str) {
    if island_dock::detached(s, pane) {
        island_dock::show_workbench(s, pane);
        if s.stage.open.is_some() {
            super::stage::close(s);
        }
    }
    s.panel = None;
}

pub(crate) fn open_row(s: &mut State, id: &str) {
    let room = s
        .bots
        .iter()
        .any(|b| b["id"] == id && b["members"].is_array());
    reveal_from(s, if room { COLLAB } else { BOT });
    if room {
        if s.selected.as_deref() != Some(id) {
            s.select_bot(id.to_owned());
        } else {
            super::coordination::return_to_workspace(s);
        }
    } else {
        select_status_bot(s, id);
    }
}

pub(super) fn press_row(s: &mut State, tx: &rune::Tx, id: &str) {
    super::bot_intro::put_away(s);
    open_row(s, id);
    super::conversation::type_next(s, tx);
}

fn row_menu(s: &mut State, id: &str, at: rune::PointerPress) {
    super::bot_menu::open(s, id);
    if s.panel.as_deref() == Some("bot-menu") && s.bot_menu.bot.as_deref() == Some(id) {
        s.menu_at = Some([at.x, at.y]);
    }
}

/// Follow only thread IDs visible to the reader. An absent destination keeps the last open tab.
pub(crate) fn select_status_bot(s: &mut State, id: &str) {
    let Some(bot) = s.bots.iter().find(|bot| bot["id"] == id) else {
        return;
    };
    let tab = match bot_status(bot) {
        Some(BotStatus::Waiting) => s
            .waiting
            .iter()
            .find(|action| {
                waiting_home(action) == id
                    && action_pending(action)
                    && !approval_outside_chat(s, action)
            })
            .map(|action| action["thread"].as_str().map(str::to_owned)),
        Some(BotStatus::Failed) => bot
            .get("unread_tab")
            .map(|tab| tab.as_str().map(str::to_owned)),
        // An idle personal Bot opens the tab its newest unread reply is in; with none, the
        // remembered one. A team Bot's main conversation depends on the reader (`:shared` for a
        // private member), so an idle one keeps the remembered tab.
        None if !bot["team"].is_object() => {
            bot["unread_tab"].as_str().map(|tab| Some(tab.to_owned()))
        }
        _ => None,
    };
    if let Some(thread) = tab {
        s.select_bot_and_thread(id, thread.as_deref());
    } else {
        s.select_bot(id.to_owned());
    }
}

pub(super) fn bot_subtitle(bot: &Value) -> String {
    if bot["room_mode"] == super::room::COMMANDER {
        let plan = &bot["coordination"];
        let phase = tr(match plan["phase"].as_str() {
            Some("planning") => "正在规划",
            Some("proposed") => "待确认",
            Some("running") => "进行中",
            Some("paused") => "已暂停",
            Some("review") => "等你处理",
            Some("done") => "已完成",
            Some("failed") => "执行失败",
            _ => "等待需求",
        });
        return if let Some(title) = plan.str_nonempty("title") {
            format!(
                "{phase}\u{2003}{}",
                crate::presentation::redact_text(title, &[])
            )
        } else {
            phase
        };
    }
    match bot_status(bot) {
        Some(BotStatus::Waiting) => {
            genmubot_client_core::i18n::t("{0} 项等你处理", &[&pending_count(bot).to_string()])
        }
        // A team work preview can describe another conversation. Only use its scoped activity flag.
        Some(BotStatus::Working) => bot["work_preview"]
            .as_str()
            .filter(|text| !bot["team"].is_object() && !text.is_empty())
            .map(|text| crate::presentation::redact_text(text, &[]))
            .unwrap_or_else(|| tr("工作中")),
        Some(BotStatus::Failed) => tr("没有完成，点开看看"),
        None => bot["last_message_preview"]
            .as_str()
            .or_else(|| {
                bot["last_preview"]
                    .as_str()
                    .filter(|_| bot["team"]["private"] != true)
            })
            .filter(|text| !text.is_empty())
            .map(|text| crate::presentation::redact_text(text, &[]))
            .unwrap_or_else(|| tr("还没有消息")),
    }
}

fn bot_row(s: &State, bot: &Value, k: &Kit, draggable: bool, corner: f32) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let menu_id = id.clone();
    let hover_id = format!("sidebar:{id}:{AVATAR}");
    let anchor_id = format!("bot-{id}");
    let selected = s.selected.as_deref() == Some(&id);
    let name = bot["name"].as_str().unwrap_or("Bot");
    let subtitle = bot_subtitle(bot);
    let avatar = super::bot_intro::watch(
        s,
        el().size(AVATAR, AVATAR)
            .child(face(s, bot, AVATAR, k))
            .children(avatar_badge(bot, AVATAR, k))
            .children(node_badge(s, bot, k))
            .children(working(s, bot, AVATAR, k)),
        &id,
    );
    s.motion.mark_mounted_anchor(&anchor_id);
    let line = super::list_row::pressable_with_corner(k, false, corner)
        .on_hover_change(move |s: &mut State, inside, tx| {
            crate::art::hover_control(s, &hover_id, inside);
            tx.wake_after(std::time::Duration::ZERO);
            tx.live_only();
        })
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(&anchor_id, rect);
            tx.live_only();
        })
        .label(name)
        .h(ROW)
        .child(avatar)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(0.0)
                .child(
                    text(name)
                        .font(font(k, 13.0, 500.0).lh(line(k, 18.2)))
                        .color(k.c.text_base)
                        .max_lines(1),
                )
                .child(
                    text(subtitle)
                        .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                        .color(crate::theme::row_caption(k, selected))
                        .max_lines(1),
                ),
        )
        .on_press(move |s: &mut State, tx: &mut rune::Tx| press_row(s, tx, &id))
        .on_secondary_press(move |s: &mut State, p, _| row_menu(s, &menu_id, p))
        .children(marks(
            unread_dot(bot["unread"] == true, k),
            pending_badge(bot, k),
        ));
    let line = if selected {
        line.paint_order(-1)
            .hover(rune::Color::TRANSPARENT)
            .child(super::motion::selection(
                crate::theme::chosen(k, rune::el()),
                "bot-list",
                corner,
            ))
    } else {
        line
    };
    // A phone's finger scrolls the list; it moves a Bot from the Bot's menu.
    if draggable
        && (!bot["team"].is_object()
            || (cfg!(any(target_os = "macos", target_os = "windows"))
                && island_dock::companions::eligible(bot)))
    {
        carry(line, bot)
    } else {
        line
    }
}

fn hidden_group_row(s: &State, count: usize, rooms: bool, k: &Kit) -> El {
    let title = genmubot_client_core::i18n::t("已隐藏（{0}）", &[&count.to_string()]);
    let open = if rooms {
        s.hidden_rooms_open
    } else {
        s.hidden_bots_open
    };
    super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(if rooms {
            "rooms-hidden-toggle"
        } else {
            "sidebar-hidden-toggle"
        })
        .role("button")
        .label(title.clone())
        .expanded(open)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .w_full()
        .h(28.0)
        .px(8.0)
        .pr(HEADING_END)
        .gap(6.0)
        .center_y()
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .on_press(move |s: &mut State| {
            let open = if rooms {
                &mut s.hidden_rooms_open
            } else {
                &mut s.hidden_bots_open
            };
            *open = !*open;
        })
        .child(
            text(title)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted)
                .grow(1.0),
        )
        .child(mark(super::disclosure_chevron(k, open)))
}

fn hidden_row(s: &State, bot: &Value, k: &Kit) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let open_id = id.clone();
    let restore_id = id.clone();
    let name = bot["name"].as_str().unwrap_or("Bot");
    let active = s.selected.as_deref() == Some(id.as_str());
    let restore_btn = super::icon_button_off(
        format!("sidebar-unhide-{id}"),
        tr("放回侧边栏"),
        &super::icons::UNDO,
        28.0,
        k,
        s.busy || !s.ready,
        move |s| {
            s.dispatch(Action::BotOperation(
                crate::bot_operations::BotAction::SetHidden {
                    bot: restore_id.clone(),
                    hidden: false,
                },
            ));
        },
    )
    .help(tr("放回侧边栏"));
    row()
        .w_full()
        .h(ROW)
        .gap(4.0)
        .center_y()
        .child(
            super::list_row::pressable(k, active)
                .grow(1.0)
                .min_w(0.0)
                .label(name)
                .h(ROW)
                .child(
                    el().size(AVATAR, AVATAR)
                        .child(crate::art::sidebar_avatar(s, bot, AVATAR, k.dark)),
                )
                .child(
                    text(name)
                        .font(font(k, 13.0, 500.0).lh(line(k, 18.2)))
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .max_lines(1)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if open_id.is_empty() {
                        return;
                    }
                    press_row(s, tx, &open_id);
                }),
        )
        .child(restore_btn)
}

/// What ends a Bot's row: its count in the marks' column, with the dot before it, or the dot
/// alone in that column.
fn marks(dot: Option<El>, count: Option<El>) -> impl Iterator<Item = El> {
    let (dot, count) = match count {
        Some(count) => (dot, Some(mark(count))),
        None => (None, dot.map(mark)),
    };
    dot.into_iter().chain(count)
}

fn unread_dot(unread: bool, k: &Kit) -> Option<El> {
    unread.then(|| super::badge::dot(tr("未读"), k))
}

fn pending_count(bot: &Value) -> u64 {
    bot["pending_actions"].as_u64().unwrap_or(0)
}

fn pending_badge(bot: &Value, k: &Kit) -> Option<El> {
    approval_badge(pending_count(bot), k)
}

pub(super) fn approval_badge(count: u64, k: &Kit) -> Option<El> {
    (count > 0).then(|| {
        super::badge::badge(count.to_string(), super::badge::Tone::Iris, k).label(
            genmubot_client_core::i18n::t("{0} 项等你处理", &[&count.to_string()]),
        )
    })
}

/// The same live Bot rows feed the tab, bookmark and detached window.
#[derive(Default)]
struct News {
    unread: bool,
    pending: u64,
    working: bool,
}

fn waiting_belongs_to_room(s: &State, action: &Value) -> bool {
    let home = waiting_home(action);
    !home.is_empty()
        && s.bots
            .iter()
            .any(|b| b["id"] == home && b["members"].is_array())
}

// The workbench may report a shared Bot as busy for somebody else's thread.
pub(super) fn live_work(s: &State) -> bool {
    (s.running
        && !s.bots.iter().any(|b| {
            b["id"].as_str() == s.selected.as_deref()
                && (b["members"].is_array() || b["special"] == "cat")
        }))
        || s.work_bots().any(|b| {
            b["team"].is_null()
                && !b["members"].is_array()
                && b["working"] == true
                && b["deleted"] != true
                && b["hidden"] != true
        })
}

pub(super) fn live_attention(s: &State) -> bool {
    live_work(s)
        || s.waiting
            .iter()
            .any(|w| w["can_decide"] != false && !waiting_belongs_to_room(s, w))
        || s.work_bots().any(|b| {
            b["team"].is_null()
                && !b["members"].is_array()
                && b["deleted"] != true
                && b["hidden"] != true
                && pending_count(b) > 0
        })
}

pub(super) fn collaboration_live_work(s: &State) -> bool {
    (s.running && s.is_room_selected())
        || s.bots
            .iter()
            .any(|b| listed_room(b) && b["working"] == true)
}

pub(super) fn collaboration_live_attention(s: &State) -> bool {
    collaboration_live_work(s)
        || s.waiting
            .iter()
            .any(|w| w["can_decide"] != false && waiting_belongs_to_room(s, w))
        || s.bots.iter().any(|b| {
            listed_room(b) && matches!(bot_status(b), Some(BotStatus::Working | BotStatus::Waiting))
        })
}

fn news(s: &State) -> News {
    let mut news = News {
        working: live_work(s),
        ..Default::default()
    };
    for bot in s.work_bots().filter(|b| !b["members"].is_array()) {
        news.unread |= bot["unread"] == true;
        news.pending += pending_count(bot);
    }
    news
}

/// What the Bot list has to say in words.
pub(super) fn news_words(s: &State) -> Option<String> {
    attention_words(news(s))
}

pub(super) fn news_dot(s: &State, k: &Kit) -> Option<El> {
    attention_dot(news(s), k)
}

/// What waits for the owner comes first.
fn attention_words(news: News) -> Option<String> {
    if news.pending > 0 {
        let count = news.pending.to_string();
        Some(genmubot_client_core::i18n::t("{0} 项等你处理", &[&count]))
    } else {
        news.unread.then(|| tr("未读"))
    }
}

fn attention_dot(news: News, k: &Kit) -> Option<El> {
    attention_words(news).map(|label| super::badge::dot(label, k))
}

fn bookmark_marks(news: &News, k: &Kit) -> Option<El> {
    (news.pending > 0 || news.unread).then(|| {
        el().w_full()
            .h_full()
            .center()
            .children((news.pending > 0).then(|| {
                let label =
                    genmubot_client_core::i18n::t("{0} 项等你处理", &[&news.pending.to_string()]);
                super::badge::bookmark_count(news.pending, true, k).label(label)
            }))
            .children(unread_dot(news.unread, k).map(super::badge::bookmark_dot))
    })
}

pub(super) fn news_marks(s: &State, k: &Kit, island: bool) -> Option<El> {
    let news = news(s);
    if !island {
        return bookmark_marks(&news, k);
    }
    island_marks(news, "bots-working", k)
}

/// The dot and the count come first: the buttons under the pointer cover the end of the line.
fn island_marks(news: News, words: &'static str, k: &Kit) -> Option<El> {
    (news.working || news.unread || news.pending > 0).then(|| {
        row()
            .center_y()
            .min_w(0.0)
            .gap(6.0)
            .children(unread_dot(news.unread, k))
            .children(approval_badge(news.pending, k))
            .children(news.working.then(|| {
                text(tr("工作中"))
                    .key(words)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .truncate()
            }))
    })
}

/// The phone's bar is a thumb's: 48pt tabs with 4pt of glass around them.
const TAB_BAR: f32 = 56.0;
const TAB: f32 = 48.0;

/// The phone's bottom bar, where the desktop has the owner bar: the Bot list, the widgets and
/// the owner's own pages, each one tap from anywhere.
pub(super) fn tab_bar(s: &State, k: &Kit, width: f32) -> El {
    let company = super::stage::shows(s, super::stage::COMPANY);
    let me = s.panel.as_deref().is_some_and(panels::is_settings_page);
    let has_company = company_entry(s).is_some();
    // Keep long widget labels clear of the rounded ends without shrinking
    // any other tab below a 44pt hit target.
    let widgets = tr("挂件");
    let label_width = rune::text::measure(&widgets, &[], font(k, 12.0, 500.0), None).0;
    let room = width - 8.0 - 44.0 * if has_company { 3.0 } else { 2.0 };
    let widget_min = (label_width + 20.0).min(room.max(0.0));
    let bots = !company && !me && island_dock::on_bots_tab(s);
    let news = news(s);
    let mut bar = row()
        .key("tab-bar")
        .role("tablist")
        .label(tr("主导航"))
        .focus_group()
        .w(width)
        .h(TAB_BAR)
        .padding(4.0)
        .center_y()
        .child(tab(
            k,
            "tab-bots",
            "Bot",
            &panels::icons::BOT,
            bots,
            // Approvals outrank plain news: one mark, the more urgent one.
            approval_badge(news.pending, k).or_else(|| unread_dot(news.unread, k)),
            |s| {
                super::stage::close(s);
                super::island_dock::show_bots(s)
            },
        ))
        .child(
            tab(
                k,
                "tab-widgets",
                &widgets,
                &icons::LAYOUT_DASHBOARD,
                !bots && !company && !me,
                collaboration_dot(s, k),
                |s| {
                    super::stage::close(s);
                    super::island_dock::show_widgets(s)
                },
            )
            .min_w(widget_min),
        );
    if let Some(entry) = company_entry(s) {
        bar = bar.child(tab(
            k,
            "tab-company",
            &tr(entry.title(s)),
            &panels::icons::BUILDINGS,
            company && !me,
            None,
            |s| {
                s.deselect_bot();
                super::stage::open(s, super::stage::COMPANY)
            },
        ));
    }
    let bar = bar.child(tab(k, "tab-me", &tr("我"), &icons::USER, me, None, |s| {
        open_panel(s, "settings", Some("/settings"))
    }));
    crate::theme::surface(bar, s, k, 8)
}

fn tab(
    k: &Kit,
    key: &str,
    name: &str,
    glyph: &'static rune::Icon,
    selected: bool,
    mark: Option<El>,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    let choose: std::rc::Rc<dyn Fn(&mut State)> = std::rc::Rc::new(choose);
    let press = choose.clone();
    let ink = if selected {
        k.c.text_accent
    } else {
        k.c.text_weak
    };
    let tab = col()
        .key(key)
        .role("tab")
        .label(name.to_owned())
        .focusable(true)
        .checked(selected)
        .grow(1.0)
        .min_w(0.0)
        .h(TAB)
        .gap(2.0)
        .center()
        .radius(crate::theme::radius::PILL)
        .focus_halo(k, crate::theme::radius::PILL)
        .hover_group()
        .child(
            // The mark hangs off the glyph's shoulder without pushing it off centre.
            row()
                .size(24.0, 24.0)
                .child(
                    icons::hover_glyph(
                        glyph,
                        24.0,
                        1.8,
                        [if selected { ink } else { k.c.icon_base }, k.c.text_accent],
                        selected,
                    )
                    .a11y_hidden(),
                )
                .children(mark.map(|mark| mark.absolute(18.0, -4.0))),
        )
        .child(
            text(name.to_owned())
                .font(font(k, 12.0, 500.0))
                .color(ink)
                .max_lines(1),
        )
        .on_press(move |s: &mut State| press(s))
        .press_scale(0.96);
    let lifted = super::lens::lifted(key);
    let tab = if selected && !lifted {
        tab.paint_order(-1).child(super::motion::selection(
            crate::theme::chosen(k, rune::el()),
            "mobile-nav",
            crate::theme::radius::PILL,
        ))
    } else if !selected && !lifted {
        tab.hover(crate::theme::hover_fill(k))
    } else {
        tab
    };
    super::lens::hold(tab, "mobile-nav", key, choose)
}

/// The same keys and permissions apply when Hide all widgets folds the rail into a row.
pub(super) fn owner_keys(s: &State, k: &Kit) -> Vec<El> {
    use std::time::Duration;
    let rail = !s.island_dock.collapsed;
    s.motion.mark_mounted_anchor("settings-entry");
    // The robot has a padded artboard. Match its visible face to an emoji.
    let (avatar_size, role) = if rail && s.boot["owner_avatar"] != "🤖" {
        (21., "owner:21")
    } else {
        (32., "owner:32")
    };
    let avatar_corner = if rail {
        crate::theme::radius::XS
    } else {
        crate::theme::radius::SM
    };
    let avatar = crate::art::owner_bar_avatar(s, k, avatar_size).radius(avatar_corner);
    let hover = move |s: &mut State, inside, tx: &mut rune::Tx| {
        crate::art::hover_control(s, role, inside);
        tx.wake_after(Duration::ZERO);
        tx.live_only();
    };
    let me = tr("我");
    let button = if rail {
        rail_key(
            s,
            k,
            "settings-entry",
            &me,
            avatar.on_hover_change(hover),
            None,
            [],
        )
    } else {
        row()
            .key("settings-entry")
            .on_hover_change(hover)
            .role("button")
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .size(36.0, 36.0)
            .center()
            .radius(crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k))
            .child(avatar)
    };
    let mut keys = vec![
        button
            .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                s.motion.record_anchor("settings-entry", rect);
                tx.live_only();
            })
            .help(me.clone())
            .label(me)
            .on_press(island_dock::once(open_owner_menu)),
    ];
    let has_upgrade = panels::providers::cli_upgrade(s).is_some();
    let shown = ENTRIES.iter().filter(|entry| on_bar(s, entry.0));
    let fixed = usize::from(company_entry(s).is_some());
    // Only the horizontal row needs to shrink when it has more than six keys.
    let size = if rail {
        32.
    } else {
        match shown.clone().count() + fixed + usize::from(has_upgrade) {
            ..=6 => 32.0,
            7 => 28.0,
            _ => 24.0,
        }
    };
    let upgrade = if rail {
        panels::providers::cli_upgrade(s).map(|(title, ready)| {
            let width = rune::text::measure(&title, &[], font(k, 12., 500.), None).0;
            let short = (width > island_dock::MAX_LABEL)
                .then(|| genmubot_client_core::i18n::t("升级 {0}", &["CLI"]));
            let mut button = rail_key(
                s,
                k,
                "cli-upgrade",
                short.as_deref().unwrap_or(&title),
                rail_glyph(k, &icons::DOWNLOAD, false),
                None,
                [],
            );
            if short.is_some() {
                button.set_help(title.clone());
            }
            button
                .label(title)
                .disabled(!ready)
                .on_press(island_dock::once(panels::providers::start_cli_upgrade))
        })
    } else {
        panels::cli_upgrade_button(s, k, size)
    };
    keys.extend(team_key(s, k, size));
    if !rail {
        keys.push(el().grow(1.0));
    }
    keys.extend(upgrade);
    for &(id, name, key) in shown {
        let selected = match id {
            "market" => super::market::sheet::shown(s),
            "account" => s.panel.as_deref() == Some("account"),
            "screen" => s.panel.as_deref() == Some(panels::screen::PAGE),
            "settings" => s
                .panel
                .as_deref()
                .is_some_and(|page| panels::is_settings_page(page) && page != "account"),
            _ => false,
        };
        let icon = entry_icon(id);
        let name = tr(name);
        let off = entry_off(s, id);
        let dockable = matches!(id, super::space::BOOKMARK | island_dock::USAGE)
            && island_dock::visible_pane(s, id);
        let press = move |s: &mut State| open_entry(s, id);
        let mut button = if rail {
            let mark = if id == super::island_dock::USAGE {
                panels::usage::widget_mark(s, k, 20.0)
            } else {
                rail_glyph(k, icon, selected)
            };
            let key = rail_key(s, k, key, &name, mark, None, [])
                .label(name)
                .disabled(off);
            if dockable {
                let key = super::island_dock::mark_open(s, k, key, id);
                super::island_dock::bookmark_button(s, k, key, id)
            } else {
                key.on_press(island_dock::once(press))
            }
        } else {
            let button = icon_button_off(key, name, icon, size, k, off, press);
            if selected {
                crate::theme::chosen(k, button)
            } else {
                button
            }
        };
        if !rail && dockable {
            button = button.on_secondary_press(move |s, at, _| {
                island_dock::open_menu(s, id, Some(at));
            });
        }
        if id == island_dock::USAGE && !rail && dockable {
            button = button
                .hover_delays(Duration::from_millis(250), panels::usage::PEEK_LEAVE)
                .on_hover_change(super::panels::usage_hover)
                .on_key(|s: &mut State, event, _| {
                    if event.key == rune::Key::Escape && s.usage.peek {
                        s.usage.peek = false;
                        return true;
                    }
                    false
                });
        }
        keys.push(button);
    }
    keys
}

pub(super) fn owner_bar(s: &State, k: &Kit) -> El {
    let owner = row()
        .key("owner-bar")
        .h(island_dock::OWNER_HEIGHT)
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .center_y()
        .children(owner_keys(s, k));
    crate::theme::surface(owner, s, k, 2)
}

fn visible_cat(s: &State) -> Option<String> {
    s.bots
        .iter()
        .find(|bot| bot["special"] == "cat" && bot["hidden"] != true)
        .and_then(|bot| bot["id"].as_str())
        .map(str::to_owned)
}

/// The cat can be opened at once, or brought (back) once nothing else is being saved.
pub(super) fn can_ask_cat(s: &State) -> bool {
    s.bots_loaded && (visible_cat(s).is_some() || !super::bot_details::operations_locked(s))
}

/// Opens the cat's chat, bringing the cat first when there is none or it was hidden. With a
/// question, only the requested error is sent, never the cat's existing draft.
pub(super) fn ask_cat(s: &mut State, question: Option<String>) {
    if !can_ask_cat(s) {
        return;
    }
    if s.panel.is_some() {
        super::panels::close(s);
    }
    super::island_dock::close_popup(s);
    super::stage::close(s);
    let question = question.map(|q| crate::presentation::redact_text(&q, &[]));
    match visible_cat(s) {
        Some(id) => {
            // Its key leaves the keyboard in the message box, which is the cat's from here on.
            let typing = super::conversation::typing(s, super::quota::PHONE);
            s.select_bot(id.clone());
            s.composer.focused |= typing;
            if let Some(question) = question
                && s.selected.as_ref() == Some(&id)
            {
                super::quick_action::ask(s, &question, None);
            }
        }
        None => {
            s.dispatch(Action::ClaimCat {
                name: tr("小猫"),
                question,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn review_a_second_question_in_the_same_thread_also_waits_for_confirm() {
        let mut s = State::default();
        crate::fixtures::review_queue(&mut s);
        s.review = None;
        s.waiting[1]["bot_id"] = s.waiting[0]["bot_id"].clone();
        s.messages
            .push(json!({"id":"3","entry":3,"role":"question","text":"","action":s.waiting[1]}));
        review::start(&mut s, &mut rune::Tx::default(), false);
        let mut rt = Runtime::new(
            s,
            crate::fixtures::window,
            (390., 844.),
            Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        tap(&mut rt, "question-option-design-0-0");
        tap(&mut rt, "question-option-design-0-1");
        assert!(!rt.state.actions.iter().any(Action::is_mutation));
        tap(&mut rt, "answer-submit-design");
        let mut sent = rt.state.actions.iter().filter(|a| a.is_mutation());
        assert!(
            matches!(sent.next(), Some(Action::Answer { id, answer, .. }) if id == "design" && answer == "暖砂色")
        );
        assert!(sent.next().is_none());
    }

    #[test]
    fn skipping_a_question_only_continues_after_explicit_confirmation() {
        for size in [(320., 568.), (1180., 800.)] {
            let mut s = State::default();
            crate::fixtures::review_queue(&mut s);
            let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            tap(&mut rt, "question-skip-week");
            assert!(!rt.state.actions.iter().any(Action::is_mutation));
            tap(&mut rt, "question-skip-confirm-week");
            assert_eq!(rt.state.actions.iter().filter(|a| matches!(a, Action::Answer { id, answer, .. } if id == "week" && answer == &tr("跳过"))).count(), 1);
        }
    }

    #[test]
    fn deferring_after_skip_forgets_the_confirmation_without_answering() {
        let mut s = State::default();
        crate::fixtures::review_queue(&mut s);
        let mut rt = Runtime::new(
            s,
            crate::fixtures::window,
            (320., 568.),
            Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        tap(&mut rt, "question-skip-week");
        assert!(rt.find("question-skip-confirm-week").is_some());
        tap(&mut rt, "review-later");
        assert!(
            !rt.state
                .edits
                .keys()
                .any(|k| k.starts_with("skip-question-"))
        );
        assert!(!rt.state.actions.iter().any(Action::is_mutation));
    }

    #[test]
    fn review_waits_for_confirm_on_a_phone_and_a_desktop() {
        for size in [(390., 844.), (1180., 800.)] {
            let mut s = State::default();
            crate::fixtures::review_queue(&mut s);
            let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            tap(&mut rt, "review-queue");
            assert!(rt.find("review-jump-design").is_some());
            tap(&mut rt, "review-queue");
            tap(&mut rt, "question-option-week-0-0");
            tap(&mut rt, "question-skip-week");
            assert!(rt.find("question-skip-confirm-week").is_some());
            assert!(rt.find("answer-submit-week").is_none());
            tap(&mut rt, "question-skip-week");
            assert!(!rt.state.actions.iter().any(Action::is_mutation));
            tap(&mut rt, "answer-submit-week");
            assert_eq!(
                rt.state
                    .actions
                    .iter()
                    .filter(|a| matches!(a,Action::Answer{id,..} if id=="week"))
                    .count(),
                1
            );
            assert_eq!(rt.state.selected.as_deref(), Some("fixture-main"));
        }
    }

    #[test]
    fn old_help_rows_do_not_contribute_to_counts_or_attention() {
        for hidden in [true, false] {
            let s = State {
                selected: Some("support".into()),
                running: true,
                bots: vec![json!({
                    "id":"support","special":"cat","hidden":hidden,"pinned":true,
                    "working":true,"unread":true,"pending_actions":3
                })],
                ..State::default()
            };
            let groups = partition_bots(&s);
            assert_eq!(groups.visible, 0);
            assert!(groups.hidden.is_empty() && groups.pinned.is_empty());
            let status = news(&s);
            assert!(!status.unread && !status.working && status.pending == 0);
            assert!(!rail_has_badge(&s, true));
        }
    }

    #[test]
    fn a_missing_group_keeps_the_bot_visible_and_shortcuts_in_list_order() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        s.bots = vec![
            json!({"id":"gone","name":"Gone","deleted":true}),
            json!({"id":"grouped","name":"Grouped","group_id":"ops"}),
            json!({"id":"old","name":"Moved","group_id":"obsolete"}),
            json!({"id":"secret","name":"Hidden","hidden":true,"group_id":"obsolete"}),
            json!({"id":"loose","name":"Loose"}),
        ];
        s.selected = Some("old".into());
        s.groups = vec![json!({"id":"ops","name":"Operations"})];
        let mut rt = Runtime::new(s, view, (1280., 800.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        for id in ["old", "loose", "grouped"] {
            assert!(rt.find(&format!("bot-{id}")).is_some(), "{id}");
        }
        assert!(rt.find("bot-gone").is_none());
        assert!(rt.find("bot-secret").is_none());
        assert_eq!(
            ordered_visible_bot_ids(&rt.state),
            ["old", "loose", "grouped"]
        );
        rt.update(|s, _| s.groups.push(json!({"id":"obsolete","name":"Restored"})));
        assert_eq!(
            ordered_visible_bot_ids(&rt.state),
            ["loose", "grouped", "old"]
        );
    }

    #[test]
    fn team_roster_scrolls_inside_the_card_and_keeps_the_following_personal_rows() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        s.bots.extend((0..300).map(|i| {
            json!({
                "id":format!("shared-{i}"), "name":format!("Shared {i}"),
                "team":{"department":if i < 150 {""} else {"ops"}, "department_name":"Ops"}
            })
        }));
        let mut rt = Runtime::new(s, view, (1280., 800.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("bot-shared-0").is_some());
        assert!(rt.find("bot-shared-299").is_none());
        tap(&mut rt, "group-team");
        assert!(rt.find("bot-shared-0").is_none());
        assert!(rt.find("bot-fixture-work").is_some());
        tap(&mut rt, "group-team");
        rt.update(|_, tx| tx.scroll_to_bottom_instant("bot-scroll"));
        for _ in 0..4 {
            rt.frame(0.);
            rt.settle_all();
        }
        assert!(rt.find("bot-fixture-work").is_some());
        assert!(rt.find("bot-shared-0").is_none());
        tap(&mut rt, "bot-shared-299");
        assert_eq!(rt.state.selected.as_deref(), Some("shared-299"));
        tap(&mut rt, "bot-fixture-work");
        assert_eq!(rt.state.selected.as_deref(), Some("fixture-work"));
    }

    fn waiting_state() -> State {
        let mut s = State {
            fixture: true,
            ready: true,
            bots_loaded: true,
            bots: vec![
                json!({"id":"alpha","name":"小助手","pending_actions":1,"main":true}),
                json!({"id":"beta","name":"研发","pending_actions":1}),
            ],
            ..State::default()
        };
        s.waiting = crate::presentation::waiting(&json!([
            {
                "id": "a1",
                "payload_hash": "h1",
                "bot_id": "alpha",
                "home": "alpha",
                "thread": "",
                "connector": "permission",
                "status": "pending",
                "request": {"method": "TOOL", "path": "/Bash", "body": {"rule": "Bash(cargo test)", "input": {}}}
            },
            {
                "id": "a2",
                "payload_hash": "h2",
                "bot_id": "beta",
                "home": "beta",
                "thread": "thread-42",
                "connector": "github",
                "connector_name": "GitHub",
                "status": "pending",
                "request": {"method": "POST", "path": "/repos/o/r/issues", "body": {}}
            },
            {
                "id": "q1",
                "payload_hash": "hq",
                "bot_id": "beta",
                "home": "beta",
                "connector": "question",
                "status": "pending",
                "request": {"body": {"questions": []}}
            }
        ]));
        s
    }

    #[test]
    fn bot_status_opens_the_visible_task_thread_or_the_remembered_tab() {
        let mut s = waiting_state();
        s.thread_of.insert("beta".into(), "previous".into());
        select_status_bot(&mut s, "beta");
        assert_eq!(s.thread.as_deref(), Some("thread-42"));
        s.waiting[1]["can_decide"] = false.into();
        s.select_thread(Some("other".into()));
        select_status_bot(&mut s, "beta");
        assert_eq!(s.thread.as_deref(), Some("other"));
        s.waiting[1]["can_decide"] = true.into();
        s.waiting[1]["author"] = json!({"user":"another-member"});
        s.bots[1]["team"] = json!({"role":"member","private":true});
        select_status_bot(&mut s, "beta");
        assert_eq!(s.thread.as_deref(), Some("other"));
        s.bots[1]["pending_actions"] = 0.into();
        s.bots[1]["unread_failed"] = true.into();
        s.bots[1]["unread_tab"] = "failed-tab".into();
        select_status_bot(&mut s, "beta");
        assert_eq!(s.thread.as_deref(), Some("failed-tab"));
        s.bots[1]["working"] = true.into();
        s.select_thread(Some("active".into()));
        select_status_bot(&mut s, "beta");
        assert_eq!(s.thread.as_deref(), Some("active"));
        // Every status of a personal Bot and of a private member's team Bot, against no unread
        // reply (null), one in the main conversation ("") and one in a tab. `None` is the main
        // conversation.
        for case in 0..16 {
            let [waiting, working, failed, team] = [1, 2, 4, 8].map(|bit| case & bit != 0);
            for unread_tab in [json!(null), json!(""), json!("a-check")] {
                let mut s = waiting_state();
                s.thread_of.insert("beta".into(), "previous".into());
                let bot = &mut s.bots[1];
                if !waiting {
                    bot["pending_actions"] = 0.into();
                }
                if team {
                    bot["team"] = json!({"role":"member","private":true});
                }
                bot["working"] = working.into();
                bot["unread_failed"] = failed.into();
                bot["unread_tab"] = unread_tab.clone();
                select_status_bot(&mut s, "beta");
                let expected = match (waiting, working, failed, team, unread_tab.as_str()) {
                    (true, ..) => Some("thread-42"),
                    (_, true, ..) => Some("previous"),
                    // An idle team Bot keeps the remembered tab.
                    (_, _, false, true, _) => Some("previous"),
                    (.., Some("")) => None,
                    (.., Some(tab)) => Some(tab),
                    (_, _, true, _, None) => None,
                    (.., None) => Some("previous"),
                };
                assert_eq!(
                    s.thread.as_deref(),
                    expected,
                    "waiting {waiting}, working {working}, failed {failed}, team {team}, tab {unread_tab}"
                );
            }
        }
    }

    #[test]
    fn questions_link_to_their_own_threads_and_never_join_batch_decisions() {
        let mut s = waiting_state();
        s.bots[1]["pinned"] = true.into();
        s.bots.push(json!({"id":"hidden","hidden":true}));
        let ask = |id: &str, home: &str, thread: &str| {
            json!({
                "id":id, "payload_hash":"hash", "status":"pending","home":home, "thread":thread,
                "connector":"question", "request":{"body":{"questions":[{"question":id}]}}
            })
        };
        let mut secret = ask("secret", "beta", "other");
        secret["request"]["body"]["questions"][0] =
            json!({"question":"private prompt","secret":"token"});
        let mut denied = ask("denied", "beta", "forbidden");
        denied["can_decide"] = false.into();
        let mut expired = ask("expired", "beta", "stale");
        expired["expires_at"] = 1.into();
        let mut read_only = s.waiting[1].clone();
        read_only["can_decide"] = false.into();
        let response = json!({
            "questions": [ask("first", "beta", "design"), secret, denied, expired, ask("gone", "hidden", "other")],
            "actions": [s.waiting[0], read_only],
        });
        assert!(crate::controller::apply_panel(
            &mut s,
            crate::model::WAITING.into(),
            Ok(response)
        ));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                sidebar(s, &crate::theme::kit(false), false, 280.0)
                    .w_full()
                    .h_full()
            },
            (280.0, 740.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("waiting-tray-item-first").is_some());
        assert!(rt.find("waiting-tray-item-secret").is_some());
        assert!(rt.find("waiting-tray-item-a1").is_some());
        for id in ["a2", "denied", "gone", "expired"] {
            assert!(rt.find(&format!("waiting-tray-item-{id}")).is_none());
        }
        assert!(rt.elements().iter().all(|el| {
            !el.text.as_deref().unwrap_or("").contains("private prompt")
                && !el.label.as_deref().unwrap_or("").contains("private prompt")
        }));
        assert!(rt.find("waiting-batch-approve").is_none());
        assert!(rt.find("waiting-batch-reject").is_none());
        tap(&mut rt, "waiting-tray-item-first");
        assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        assert_eq!(rt.state.thread.as_deref(), Some("design"));
        rt.update(|s, _| {
            s.fixture = true;
            s.messages = vec![
                json!({"entry":42,"role":"question","action":{"id":"first","status":"pending"}}),
            ];
        });
        rt.frame(0.);
        tap(&mut rt, "waiting-tray-item-first");
        // The question is on the page already: it is marked there and no older page is asked for.
        assert_eq!(rt.state.search.highlight.map(|(entry, _)| entry), Some(42));
        assert!(rt.state.search.location.is_none());
        tap(&mut rt, "waiting-tray-item-secret");
        assert_eq!(rt.state.thread.as_deref(), Some("other"));
    }

    #[test]
    fn waiting_batch_confirmation_stays_in_its_own_tray() {
        let mut s = waiting_state();
        s.bots.push(json!({
            "id":"room", "name":"Room", "members":["alpha","beta"], "pending_actions":2
        }));
        for (index, id) in ["r1", "r2"].into_iter().enumerate() {
            let mut action = s.waiting[index].clone();
            action["id"] = json!(id);
            action["home"] = json!("room");
            s.waiting.push(action);
        }
        let mut rt = Runtime::new(s, crate::view::view, (1180., 800.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        tap(&mut rt, "waiting-batch-approve");
        tap(&mut rt, "island-bookmark-collaboration");
        assert!(rt.find("waiting-tray-item-a1").is_some());
        assert!(rt.find("rooms-waiting-tray-item-r1").is_some());
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| e
                    .key
                    .as_deref()
                    .is_some_and(|k| k.ends_with("waiting-batch-confirm")))
                .count(),
            1,
            "opening the other tray must not offer the same confirmation twice"
        );
        tap(&mut rt, "rooms-waiting-tray-toggle");
        assert!(rt.find("waiting-batch-confirm").is_some());
        tap(&mut rt, "rooms-waiting-tray-toggle");
        tap(&mut rt, "rooms-waiting-batch-approve");
        assert!(rt.find("waiting-batch-confirm").is_none());
        assert!(rt.find("waiting-batch-approve").is_some());
        assert!(
            !rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::BatchActions { .. }))
        );
        tap(&mut rt, "rooms-waiting-batch-confirm");
        assert!(matches!(
            rt.state.actions.iter().find(|a| matches!(a, Action::BatchActions { .. })),
            Some(Action::BatchActions { items, approve: true })
                if items.len() == 2 && items[0].id == "r1" && items[1].id == "r2"
        ));
    }

    #[test]
    fn waiting_tray_row_names_its_target_and_opens_it_from_the_keyboard() {
        let s = waiting_state();
        let name = s.bots[1]["name"].as_str().unwrap();
        let label = format!("{name}, {}", tray_action_summary(&s, &s.waiting[1]));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                sidebar(s, &crate::theme::kit(false), false, 280.)
                    .w_full()
                    .h_full()
            },
            (280., 720.),
            Env::new(false, 1.),
        );
        rt.set_full_keyboard_access(true);
        rt.frame(0.);
        rt.update(|_, tx| tx.focus("waiting-tray-item-a2", true));
        rt.frame(0.);
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("waiting-tray-item-a2"))
            .unwrap();
        assert_eq!(row.role, "button");
        assert_eq!(row.label.as_deref(), Some(label.as_str()));
        assert!(row.focused);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.);
        assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        assert_eq!(rt.state.thread.as_deref(), Some("thread-42"));
    }

    #[test]
    fn desktop_waiting_approvals_tray_jumps_to_thread_and_confirms_batch_actions() {
        let mut rt = Runtime::new(
            waiting_state(),
            |s, _| {
                let k = crate::theme::kit(false);
                sidebar(s, &k, false, 280.0).w_full().h_full()
            },
            (280.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("waiting-approvals-tray").is_some());
        assert!(rt.find("waiting-tray-item-a1").is_some());
        assert!(rt.find("waiting-tray-item-a2").is_some());
        assert!(rt.find("waiting-tray-item-q1").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("待审批 (2)"))
        );

        // Clicking an item jumps directly to its Bot and thread.
        tap(&mut rt, "waiting-tray-item-a2");
        assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        assert_eq!(rt.state.thread.as_deref(), Some("thread-42"));
        rt.state.actions.clear();

        tap(&mut rt, "waiting-batch-approve");
        assert!(rt.state.actions.is_empty());
        let prompt = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("waiting-batch-confirm-prompt"))
            .and_then(|e| e.text);
        assert_eq!(prompt.as_deref(), Some("确认全部批准 2 项？"));

        tap(&mut rt, "waiting-batch-cancel");
        assert!(rt.find("waiting-batch-confirm-bar").is_none());

        tap(&mut rt, "waiting-batch-reject");
        let reject_prompt = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("waiting-batch-confirm-prompt"))
            .and_then(|e| e.text);
        assert_eq!(reject_prompt.as_deref(), Some("确认全部拒绝 2 项？"));
        tap(&mut rt, "waiting-batch-confirm");
        let expected_items = vec![
            crate::model::BatchActionItem {
                id: "a1".into(),
                payload_hash: "h1".into(),
                bot: None,
            },
            crate::model::BatchActionItem {
                id: "a2".into(),
                payload_hash: "h2".into(),
                bot: None,
            },
        ];
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::BatchActions { items, approve: false }) if items == &expected_items
        ));

        rt.state.actions.clear();
        tap(&mut rt, "waiting-batch-approve");
        // Newly arrived card after arming confirm must never enter the frozen snapshot.
        rt.state.waiting.push(
            crate::presentation::waiting(&json!([{
                "id": "a3",
                "payload_hash": "h3",
                "bot_id": "alpha",
                "home": "alpha",
                "connector": "permission",
                "status": "pending",
                "request": {"method": "TOOL", "path": "/Bash", "body": {"rule": "Bash(pwd)", "input": {}}}
            }]))
            .pop()
            .unwrap(),
        );
        rt.frame(0.0);
        tap(&mut rt, "waiting-batch-confirm");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::BatchActions { items, approve: true }) if items == &expected_items
        ));

        // Collapsing hides the tray items.
        tap(&mut rt, "waiting-tray-toggle");
        assert!(rt.find("waiting-tray-item-a1").is_none());

        // Narrow/mobile view keeps inline waiting cards and does not render the desktop tray.
        let mut mobile = Runtime::new(
            waiting_state(),
            |s, _| {
                let k = crate::theme::kit(false);
                sidebar(s, &k, true, 390.0).w_full().h_full()
            },
            (390.0, 720.0),
            Env::new(false, 1.0),
        );
        mobile.frame(0.0);
        assert!(mobile.find("waiting-approvals-tray").is_none());
    }

    #[test]
    fn waiting_tray_excludes_high_risk_from_batch_approve_and_tags_team_bots() {
        let mut s = State {
            fixture: true,
            ready: true,
            bots_loaded: true,
            bots: vec![
                json!({"id":"alpha","name":"小助手","pending_actions":2,"main":true}),
                json!({"id":"tb1","name":"团队客服","pending_actions":1,"team":{"role":"admin","private":false}}),
            ],
            ..State::default()
        };
        s.waiting = crate::presentation::waiting(&json!([
            {
                "id": "safe-personal",
                "payload_hash": "h-safe-p",
                "bot_id": "alpha",
                "home": "alpha",
                "connector": "permission",
                "status": "pending",
                "request": {"method": "TOOL", "path": "/Bash", "body": {"rule": "Bash(ls)", "input": {"command": "ls"}}}
            },
            {
                "id": "safe-team",
                "payload_hash": "h-safe-t",
                "bot_id": "tb1",
                "home": "tb1",
                "connector": "github",
                "status": "pending",
                "request": {"method": "POST", "path": "/repos/o/r/issues", "body": {}}
            },
            {
                "id": "risky-ssh",
                "payload_hash": "h-ssh",
                "bot_id": "alpha",
                "home": "alpha",
                "connector": "ssh-deploy",
                "status": "pending",
                "request": {"method": "SSH", "path": "/ssh", "body": {"target": "prod"}}
            },
            {
                "id": "risky-unsandboxed",
                "payload_hash": "h-unsand",
                "bot_id": "alpha",
                "home": "alpha",
                "connector": "permission",
                "status": "pending",
                "request": {"method": "TOOL", "path": "/Bash", "body": {"input": {"command": "id", "dangerouslyDisableSandbox": true}}}
            },
            {
                "id": "risky-push",
                "payload_hash": "h-push",
                "bot_id": "alpha",
                "home": "alpha",
                "connector": "github",
                "status": "pending",
                "request": {"method": "PUSH", "path": "/repos/o/r/git/push", "body": {}}
            }
        ]));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                sidebar(s, &k, false, 280.0).w_full().h_full()
            },
            (280.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Batch approve includes ONLY the 2 safe items, with team bot tagged as Some("tb1").
        tap(&mut rt, "waiting-batch-approve");
        let prompt = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("waiting-batch-confirm-prompt"))
            .and_then(|e| e.text);
        assert_eq!(prompt.as_deref(), Some("确认全部批准 2 项？"));
        tap(&mut rt, "waiting-batch-confirm");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::BatchActions { items, approve: true })
                if items == &vec![
                    crate::model::BatchActionItem {
                        id: "safe-personal".into(),
                        payload_hash: "h-safe-p".into(),
                        bot: None,
                    },
                    crate::model::BatchActionItem {
                        id: "safe-team".into(),
                        payload_hash: "h-safe-t".into(),
                        bot: Some("tb1".into()),
                    },
                ]
        ));

        // Batch reject still includes all 5 decidable items.
        rt.state.actions.clear();
        tap(&mut rt, "waiting-batch-reject");
        let reject_prompt = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("waiting-batch-confirm-prompt"))
            .and_then(|e| e.text);
        assert_eq!(reject_prompt.as_deref(), Some("确认全部拒绝 5 项？"));
        tap(&mut rt, "waiting-batch-confirm");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::BatchActions { items, approve: false }) if items.len() == 5
        ));
    }

    #[test]
    fn hidden_bots_section_expands_and_unhides_with_icon_button() {
        let s = State {
            ready: true,
            backend_session: Some(1),
            bots_loaded: true,
            bots: vec![
                json!({"id": "main", "name": "主助手", "main": true}),
                json!({"id": "h1", "name": "隐藏助手", "hidden": true}),
            ],
            selected: Some("main".into()),
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                sidebar(s, &k, false, 230.0).w_full().h_full()
            },
            (230.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);

        // Collapsed by default.
        assert!(rt.find("group-hidden").is_some());
        assert!(rt.find("sidebar-unhide-h1").is_none());

        // Expand hidden section -> compact 28pt icon button fits cleanly inside 230pt sidebar.
        tap(&mut rt, "group-hidden");
        rt.frame(0.0);
        assert!(rt.state.hidden_bots_open);
        let unhide_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("sidebar-unhide-h1"))
            .expect("compact unhide icon button rendered");
        assert!(
            (unhide_el.rect[2] - 28.0).abs() < 1.0 && (unhide_el.rect[3] - 28.0).abs() < 1.0,
            "sidebar unhide button must be a compact 28pt icon button, got {:?}",
            unhide_el.rect
        );
        assert_eq!(unhide_el.label.as_deref(), Some("放回侧边栏"));

        // Clicking unhide dispatches SetHidden { bot: "h1", hidden: false }.
        tap(&mut rt, "sidebar-unhide-h1");
        assert!(rt.state.actions.iter().any(|a| {
            let inner = match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            };
            matches!(
                inner,
                Action::BotOperation(crate::bot_operations::BotAction::SetHidden {
                    bot,
                    hidden: false,
                }) if bot == "h1"
            )
        }));
    }
}
