//! Market: one card for what a Bot can be given. Apps (connectors), Assistants (starter Bot
//! templates) and Skills (the Bots' skills). It is a Workbench as Company is (`stage`), laid out
//! the same way.
use super::*;
use crate::model::{Action, TeamChange, TeamReply};
use crate::view::panels::{self, connections};
use genmubot_client_core::i18n::t;
use rune::ScrollSpec;
use rune_kit::Kit;

pub(crate) const APPS: &str = "apps";
pub(crate) const ASSISTANTS: &str = "assistants";
pub(crate) const TEMPLATES: &str = "templates";
pub(crate) const SKILLS: &str = "skills";
/// Every Bot's skills, and the Bots a skill can be added to.
pub(crate) const PATH: &str = "/skills";
/// Team curated Bot templates.
pub(crate) const TEMPLATES_PATH: &str = "/team/templates";
const TEMPLATE_SAVED: &str = "/team/templates-saved";
/// A deleted template's answer: the one being written stays.
const TEMPLATE_DELETED: &str = "/team/templates-deleted";
/// Where a skill added from GitHub lands.
const ADDED: &str = "/skills/added";
/// Shared skill created/saved inline reply sentinel.
const SHARED_SAVED: &str = "/skills/shared-saved";
/// Skill enable/disable, delete, or promote-to-shared inline reply sentinel.
const SKILL_CHANGED: &str = "/skills/changed";
pub(in crate::view) const BOT_SKILL_SEARCH: &str = "bot-skill-search";
const SKILL_SEARCH: &str = "skill-search";
const SHARED_SKILL_DRAFT: &str = "shared-skill-draft";
const SHARED_SKILL_NAME: &str = "shared-skill-name";
const SHARED_SKILL_CONTENT: &str = "shared-skill-content";
const SHARED_SKILL_DELETE: &str = "shared-skill-delete";
const TEMPLATE_DRAFT: &str = "team-template-draft";
const TEMPLATE_NAME: &str = "team-template-name";
const TEMPLATE_EMOJI: &str = "team-template-emoji";
const TEMPLATE_SUMMARY: &str = "team-template-summary";
const TEMPLATE_SOUL: &str = "team-template-soul";

pub(crate) fn shown(s: &State) -> bool {
    super::super::stage::shows(s, super::super::stage::MARKET)
}

/// Official starter Bot templates are shown in Personal Edition; Team Edition uses internal team templates.
fn assistants(s: &State) -> bool {
    s.team().is_none()
}

type Page = (&'static str, &'static str, &'static rune::Icon);

fn pages(s: &State) -> [Page; 3] {
    [
        (APPS, "连接应用", &icons::GRID2_X2),
        if assistants(s) {
            (ASSISTANTS, "助手", &panels::icons::BOT)
        } else {
            (TEMPLATES, "团队模板", &panels::icons::BOT)
        },
        (SKILLS, "技能", &icons::ZAP),
    ]
}

fn current(s: &State) -> &'static str {
    match s.stage.market {
        ASSISTANTS if !assistants(s) => TEMPLATES,
        TEMPLATES if assistants(s) => ASSISTANTS,
        page => page,
    }
}

/// The owner bar's Market key: opens the card on Apps (a phone, on its list of pages), or closes
/// it.
pub(crate) fn press(s: &mut State) {
    if shown(s) {
        super::super::stage::close(s);
    } else {
        open(s, APPS);
        s.stage.reading = false;
    }
}

/// Straight to one page, a phone's too.
pub(crate) fn open(s: &mut State, page: &'static str) {
    s.stage.market = page;
    super::super::stage::open(s, super::super::stage::MARKET);
    s.stage.reading = true;
}

/// The card opened: read what its page shows.
pub(crate) fn visited(s: &mut State) {
    s.stage.market = current(s);
    if s.stage.market == SKILLS {
        s.dispatch(Action::ReadPanel(PATH.into()));
    } else if s.stage.market == TEMPLATES {
        s.dispatch(Action::ReadPanel(TEMPLATES_PATH.into()));
    }
}

pub(crate) fn leave(s: &mut State) {
    crate::view::notice::repair::clear(s, crate::view::notice::repair::Page::Connector);
    connections::leave_page(s);
    s.edits.remove(SHARED_SKILL_DELETE);
    s.edits.remove(TEAM_TEMPLATE_DELETE);
    s.stage.reading = false;
}

fn choose(s: &mut State, page: &'static str) {
    if current(s) == APPS && page != APPS {
        connections::leave_page(s);
    }
    s.edits.remove(SHARED_SKILL_DELETE);
    s.edits.remove(TEAM_TEMPLATE_DELETE);
    s.error = None;
    s.stage.market = page;
    s.stage.reading = true;
    visited(s);
}

/// Esc: one step back inside the page, if there is one.
pub(crate) fn step_back(s: &mut State) -> bool {
    match current(s) {
        APPS => connections::back(s),
        TEMPLATES => s.edits.remove(TEAM_TEMPLATE_DELETE).is_some(),
        SKILLS => s.edits.remove(SHARED_SKILL_DELETE).is_some(),
        _ => false,
    }
}

fn editing_bot_skills(s: &State) -> bool {
    crate::view::bot_details::showing(s)
        && s.bot_details.tab == Some(crate::view::bot_details::Tab::Memory)
}

/// Which failed reads the card says out, above its page.
pub(crate) fn reads(s: &State, path: &str) -> bool {
    (shown(s)
        && (path.starts_with(PATH)
            || path == connections::TEAM
            || path.starts_with(TEMPLATES_PATH)))
        || (matches!(path, ADDED | SKILL_CHANGED) && editing_bot_skills(s))
}

/// A skill added from GitHub, shared skill saved/toggled, or a saved team template: clear form and reload.
pub(crate) fn answered(s: &mut State, path: &str) {
    if matches!(path, ADDED | SKILL_CHANGED) {
        let active = editing_bot_skills(s);
        if path == ADDED {
            s.edits.remove(if active {
                BOT_SKILL_SEARCH
            } else {
                SKILL_SEARCH
            });
        } else {
            s.edits.remove(SHARED_SKILL_DELETE);
        }
        if active && let Some(id) = s.bot_details.bot.as_deref() {
            s.dispatch(Action::ReadPanel(bot_skills_path(id)));
        } else if shown(s) && current(s) == SKILLS {
            s.dispatch(Action::ReadPanel(PATH.into()));
        }
    } else if path == SHARED_SAVED {
        for key in [
            SHARED_SKILL_DRAFT,
            SHARED_SKILL_NAME,
            SHARED_SKILL_CONTENT,
            SHARED_SKILL_DELETE,
        ] {
            s.edits.remove(key);
        }
        s.dispatch(Action::ReadPanel(PATH.into()));
    } else if path == TEMPLATE_DELETED {
        s.dispatch(Action::ReadPanel(TEMPLATES_PATH.into()));
    } else if path == TEMPLATE_SAVED {
        for key in [
            TEMPLATE_DRAFT,
            TEMPLATE_NAME,
            TEMPLATE_EMOJI,
            TEMPLATE_SUMMARY,
            TEMPLATE_SOUL,
            TEAM_TEMPLATE_DELETE,
        ] {
            s.edits.remove(key);
        }
        s.dispatch(Action::ReadPanel(TEMPLATES_PATH.into()));
    }
}

fn nav(s: &State, k: &Kit, narrow: bool, entries: &[Page]) -> El {
    let page = current(s);
    let mut nav = col()
        .w_full()
        .h_full()
        .key("market-nav")
        .role("navigation")
        .label(tr("市场页面"))
        .gap(1.0)
        .padding(if narrow { 12.0 } else { 8.0 })
        .pt(if narrow { 8.0 } else { 10.0 })
        .fill(if narrow {
            rune::Color::TRANSPARENT
        } else {
            crate::theme::tint(k)
        });
    let heading = text(tr("市场"))
        .role("heading")
        .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
        .color(k.c.text_base)
        .pl(8.0)
        .pt(if narrow { 17.0 } else { 5.0 })
        .pb(11.0);
    nav = nav.child(if narrow {
        row()
            .w_full()
            .gap(8.0)
            .items_start()
            .child(col().grow(1.0).min_w(0.0).child(heading))
            .child(super::super::stage::close_key(k).mt(8.0))
    } else {
        heading
    });
    for &(id, name, glyph) in entries {
        nav = nav.child(super::super::nav_choice(
            super::super::nav_row(
                k,
                format!("market-page-{id}"),
                &tr(name),
                glyph,
                page == id && !narrow,
                if narrow {
                    super::super::panels::MOBILE_ROW
                } else {
                    32.0
                },
            )
            .role("button"),
            move |s, _| choose(s, id),
        ));
    }
    super::super::parts::bare_dialog_scroll(
        k,
        nav.min_h(0.0).scroll(ScrollSpec {
            stick_bottom: false,
        }),
    )
}

/// The card's content: the pages beside the one chosen; on a phone, the list until a page is
/// chosen, then that page with the way back.
pub(crate) fn page(s: &State, k: &Kit, narrow: bool) -> El {
    let entries = pages(s);
    if narrow && !s.stage.reading {
        return col().key("market-sheet").w_full().h_full().child(
            nav(s, k, true, &entries)
                .instant_changes()
                .transition(super::super::motion::page_enter(-14.0, 0.0))
                .enter_in_instant(),
        );
    }
    let page = current(s);
    let (width, nav_width) = if narrow {
        (super::super::island_dock::window_width(s) - 20.0, 0.0)
    } else {
        let rail = super::super::nav_width(k, 176.0, entries.iter().map(|entry| entry.1));
        (s.stage.card.get()[2] - rail - 0.5, rail)
    };
    let inner = (width - 32.0 - super::super::parts::SCROLL_ROOM).max(240.0);
    let iconic = width < 520.0;
    let (crumb, tabs, tools, body) = match page {
        APPS => (
            connections::crumb(s),
            connections::tabs(s, k, iconic),
            connections::tools(s, k),
            connections::body(s, k, inner),
        ),
        ASSISTANTS => (None, None, None, starter_templates(s, k).instant_changes()),
        TEMPLATES => (
            None,
            None,
            template_tools(s, k),
            team_templates(s, k).instant_changes(),
        ),
        _ => (
            None,
            None,
            Some(skill_tools(s, k, SKILL_SEARCH)),
            skills(s, k).instant_changes(),
        ),
    };
    let title = entries
        .into_iter()
        .find(|(id, ..)| *id == page)
        .map_or("连接应用", |(_, name, _)| name);
    // A page with tabs keeps its tools on the row under the title; one without, beside ×.
    let (tabs, tools) = match tabs {
        Some(tabs) => (Some(tabs), tools),
        None => (tools, None),
    };
    let tabs_in_header = width >= 500.0;
    let (tabs, tabs_under) = if tabs_in_header {
        (tabs, None)
    } else {
        (None, tabs)
    };
    let mut header = super::super::stage::header("market-header");
    if crumb.is_some() || narrow {
        header = header.pl(8.0).child(
            super::super::icon_button(
                "market-back",
                tr("返回"),
                &super::super::icons::ARROW_LEFT,
                super::super::panels::KEY,
                k,
                |_| {},
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if !step_back(s) {
                    s.stage.reading = false;
                }
                tx.instant();
            }),
        );
    }
    let heading = text(tr(title))
        .key("market-title")
        .min_w(0.0)
        .shrink()
        .truncate()
        // The window is dragged by its title.
        .unselectable()
        .role("heading")
        .font(crate::theme::title_font(s, k));
    let header = header
        .child(if crumb.is_some() {
            heading
                .color(k.c.text_muted)
                .hover(crate::theme::hover_fill(k))
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    // Back to the page's own list: an app's category, too.
                    for _ in 0..2 {
                        if crumb_of(s).is_none() || !step_back(s) {
                            break;
                        }
                    }
                    tx.instant();
                })
        } else {
            heading.color(k.c.text_base)
        })
        .children(crumb.map(|crumb| {
            row()
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .shrink()
                .child(
                    rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                )
                .child(
                    text(crumb)
                        .key("market-crumb")
                        .truncate()
                        .font(crate::theme::title_font(s, k))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .min_w(0.0)
                        .shrink(),
                )
        }))
        .child(super::super::stage::header_tools(tabs))
        .child(super::super::stage::close_key(k).self_start())
        .key(format!("market-header-{page}"))
        .transition(rune::Transition::none());
    let under = col()
        .key("market-under")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(tabs_under.map(|tabs| {
            row()
                .w_full()
                .px(16.0)
                .pb(4.0)
                .justify_end()
                .child(tabs.shrink())
        }))
        .children(tools.map(|tools| row().w_full().px(16.0).pb(10.0).child(tools)))
        .children(super::super::panels::page_alert(s, k, 16.0))
        .child(super::super::parts::dialog_scroll(
            k,
            col()
                .key(format!("market-scroll-{page}"))
                .transition(if narrow {
                    super::super::motion::page_enter(14.0, 0.0)
                } else {
                    super::super::motion::page_enter(0.0, 8.0)
                })
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .key("market-content")
                        .w_full()
                        .gap(10.0)
                        .px(16.0)
                        .pb(16.0)
                        .child(body),
                ),
        ));
    let shown = col()
        .key("market-page")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(under);
    if narrow {
        return shown.key("market-sheet");
    }
    row()
        .key("market-sheet")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(nav(s, k, false, &entries).w(nav_width))
        .child(rune::el().w(0.5).h_full().fill(crate::theme::separator(k)))
        .child(shown)
}

fn crumb_of(s: &State) -> Option<String> {
    match current(s) {
        APPS => connections::crumb(s),
        _ => None,
    }
}

const STARTER_TEMPLATES: &[(&str, &str, &rune::Icon, &str, &str, &str)] = &[
    (
        "daily-brief",
        "📰",
        &icons::NEWSPAPER,
        "每日简报助手",
        "汇总待办、重点动态与日程提醒",
        "每天帮我整理关键待办、近期进展与需要优先处理的事项，用精炼要点输出。",
    ),
    (
        "code-reviewer",
        "🔍",
        &icons::SEARCH,
        "代码审查助手",
        "检查代码改动中的缺陷、边界与可维护性问题",
        "负责审查代码变更，重点指出潜在缺陷、安全隐患、边界条件遗漏与更简洁的实现方式。",
    ),
    (
        "writer",
        "✍️",
        &super::super::panels::icons::PENCIL,
        "写作与润色助手",
        "起草文档、邮件与多语言地道翻译",
        "帮我起草和润色文档、公告与往来邮件，保持表达自然清晰，并按需提供地道的多语言翻译。",
    ),
    (
        "researcher",
        "🧭",
        &icons::GLOBE,
        "调研分析助手",
        "围绕课题搜集资料、对比方案并提炼结论",
        "针对我给出的主题或问题展开深入调研，梳理关键事实、对比不同方案优劣并给出明确建议。",
    ),
    (
        "ops-monitor",
        "🛡️",
        &super::super::panels::icons::SHIELD_CHECK,
        "巡检监控助手",
        "定时检查服务状态或关键指标，有异常才提醒",
        "按计划巡检我指定的服务、接口或数据变化，平时保持静默，发现异常或重要变化时及时提醒并给出排查建议。",
    ),
    (
        "widget-maker",
        "🧩",
        &icons::LAYOUT_DASHBOARD,
        "桌面挂件助手",
        "根据需求设计并持续迭代原生桌面挂件",
        "根据我想关注的信息和交互方式，帮我构思、生成并优化工作台原生桌面挂件。",
    ),
];

/// Name, icon and editable purpose. The team and personal catalogs never mix.
pub(in crate::view) fn bot_templates(s: &State) -> Vec<(String, String, String)> {
    if assistants(s) {
        STARTER_TEMPLATES
            .iter()
            .map(|(_, emoji, _, name, _, purpose)| (tr(name), emoji.to_string(), tr(purpose)))
            .collect()
    } else {
        s.panel_cache
            .get(TEMPLATES_PATH)
            .into_iter()
            .flat_map(|page| array(page, "templates"))
            .map(template_fields)
            .collect()
    }
}

fn template_fields(item: &Value) -> (String, String, String) {
    let emoji = item.str_nonempty("emoji").unwrap_or("🤖");
    let purpose = item
        .str_nonempty("soul")
        .unwrap_or_else(|| str_at(item, "summary"));
    (
        str_at(item, "name").to_owned(),
        emoji.to_owned(),
        purpose.to_owned(),
    )
}

fn starter_templates(s: &State, k: &Kit) -> El {
    let rows = STARTER_TEMPLATES
        .iter()
        .map(|item| starter_template_row(s, k, item))
        .collect();
    super::super::grouped(k, rows).key("starter-template-list")
}

/// A template to install: its face, its name with what it does beside it, and its keys.
fn template_row(k: &Kit, key: String, emoji: &str, name: &str, summary: String, keys: El) -> El {
    let face = text(emoji.to_owned())
        .font(crate::theme::font(k, 20.0, 400.0))
        .color(k.c.text_base);
    template_row_with_face(k, key, face, name, summary, keys)
}

fn template_row_with_face(
    k: &Kit,
    key: String,
    face: El,
    name: &str,
    summary: String,
    keys: El,
) -> El {
    let title = text(name.to_owned())
        .font(crate::theme::font(k, 13.0, 600.0))
        .color(k.c.text_base)
        .wrap_anywhere();
    let words = if summary.is_empty() {
        title.grow(1.0).min_w(0.0)
    } else {
        // Nowhere else says what it does, so a phone reads it whole under the name.
        super::super::titled_or_under(
            title,
            text(summary)
                .font(crate::theme::font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
    };
    // Keep the face and the description together. Reserve a dozen letters beside the
    // 32 pt face before letting translated actions share the line.
    let details = row()
        .grow(1.0)
        .flex_basis(40.0 + 12.0 * crate::theme::line(k, 13.0))
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(face)
        .child(words);
    row()
        .key(key)
        .w_full()
        .min_h(32.0)
        .py(4.0)
        .gaps(4.0, 8.0)
        .flex_wrap()
        .justify_end()
        .center_y()
        .child(details)
        .child(keys)
}

fn install_key(
    k: &Kit,
    key: String,
    name: &str,
    busy: bool,
    install: impl Fn(&mut State) + 'static,
) -> El {
    let action = tr("安装");
    row().child(
        crate::theme::Button::new(action.clone())
            .control_size(rune_kit::ControlSize::Small)
            .disabled(busy)
            .on_press(install)
            .build(k)
            .label(format!("{action}, {name}"))
            .key(key),
    )
}

fn starter_template_row(
    s: &State,
    k: &Kit,
    &(id, emoji, glyph, name, summary, purpose): &(
        &'static str,
        &'static str,
        &'static rune::Icon,
        &'static str,
        &'static str,
        &'static str,
    ),
) -> El {
    let install = install_key(
        k,
        format!("starter-template-install-{id}"),
        &tr(name),
        s.busy,
        move |s| {
            s.error = None;
            super::super::stage::close(s);
            s.dispatch(Action::CreateBot {
                name: tr(name),
                emoji: emoji.to_owned(),
                appearance: serde_json::Map::new(),
                group: None,
                approval: None,
                purpose: tr(purpose),
                provider: None,
            });
        },
    );
    let face = el()
        .size(32.0, 32.0)
        .radius(crate::theme::radius::XS)
        .fill(k.c.layer_02)
        .center()
        .child(rune::icon(glyph, 16.0).color(k.c.icon_base))
        .a11y_hidden();
    template_row_with_face(
        k,
        format!("starter-template-{id}"),
        face,
        &tr(name),
        tr(summary),
        install,
    )
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn skill_query(s: &State) -> &str {
    s.edits
        .get(SKILL_SEARCH)
        .map_or("", |edit| edit.text.trim())
}

/// A link pasted in the search: what Add copies from.
fn github_link(s: &State) -> Option<&str> {
    Some(skill_query(s)).filter(|query| query.starts_with("https://github.com/"))
}

fn skill_tools(s: &State, k: &Kit, key: &str) -> El {
    row().w_full().child(super::super::panels::search_width(
        s,
        super::super::panels::search_well(s, k, key, "搜索，或粘贴 GitHub 链接", Vec::new()),
    ))
}

/// Skills: shared skills library at top, then every Bot's skills under its name, or, for a pasted
/// GitHub link, which Bot to add it to.
fn skills(s: &State, k: &Kit) -> El {
    let Some(listed) = s.panel_cache.get(PATH) else {
        return crate::view::reading(s, k);
    };
    if let Some(url) = github_link(s) {
        return add_card(s, k, listed, url, None);
    }
    let query = skill_query(s).to_lowercase();
    let shared_all = array(listed, "shared_skills");
    let shared_found: Vec<&Value> = shared_all
        .iter()
        .filter(|skill| {
            query.is_empty()
                || ["name", "title", "description"]
                    .iter()
                    .any(|field| str_at(skill, field).to_lowercase().contains(&query))
        })
        .collect();
    let all = array(listed, "skills");
    let found: Vec<&Value> = all
        .iter()
        .filter(|skill| matches_skill(skill, &query))
        .collect();
    let mut out = col()
        .key("skill-list")
        .w_full()
        .gap(16.0)
        .child(shared_skills_section(s, k, &shared_found));
    if found.is_empty() {
        if shared_found.is_empty() {
            out = out.child(
                super::super::empty_note(
                    k,
                    if all.is_empty() && shared_all.is_empty() {
                        "还没有技能"
                    } else {
                        "没有找到"
                    },
                )
                .key("skill-none"),
            );
        }
        return out;
    }
    // The server returns each workspace contiguously. Preserve the server order.
    for mine in found.chunk_by(|a, b| a["bot"] == b["bot"]) {
        let name = str_at(mine[0], "bot_name").to_owned();
        out = out.child(panels::section_named(
            k,
            name,
            None,
            skill_rows(s, k, mine, true),
        ));
    }
    out
}

fn skill_rows(s: &State, k: &Kit, mine: &[&Value], can_share: bool) -> Vec<El> {
    mine.iter()
        .map(|skill| {
            row()
                .w_full()
                .pr(8.0)
                .child(skill_row(s, skill, k, can_share))
        })
        .collect()
}

pub(crate) fn bot_skills_path(bot: &str) -> String {
    format!("{PATH}?bot={}", crate::model::segment(bot))
}

pub(in crate::view) fn bot_skills(s: &State, k: &Kit, bot: &Value, path: &str) -> El {
    let id = str_at(bot, "id");
    let Some(listed) = s.panel_cache.get(path) else {
        return crate::view::reading(s, k);
    };
    // Older servers may send the full list. Never offer another Bot as a target here.
    let all = array(listed, "skills");
    if !array(listed, "bots").iter().any(|b| b["id"] == id) {
        return el();
    }
    let query = s.edits.get(BOT_SKILL_SEARCH).map_or("", |e| e.text.trim());
    let search = skill_tools(s, k, BOT_SKILL_SEARCH).px(10.0).py(6.0);
    if query.starts_with("https://github.com/") {
        return col()
            .w_full()
            .gap(8.0)
            .child(panels::section(k, "技能", None, [search]))
            .child(add_card(s, k, listed, query, Some(id)));
    }
    let q = query.to_lowercase();
    let found: Vec<_> = all
        .iter()
        .filter(|skill| skill["bot"] == id && matches_skill(skill, &q))
        .collect();
    let mut items = vec![search];
    if found.is_empty() {
        let label = if q.is_empty() {
            "还没有技能"
        } else {
            "没有找到"
        };
        items.push(super::super::muted(tr(label), k).px(10.0).py(8.0));
    } else {
        items.extend(skill_rows(s, k, &found, !bot["team"].is_object()));
    }
    panels::section(k, "技能", None, items)
}

fn matches_skill(skill: &Value, query: &str) -> bool {
    query.is_empty()
        || ["name", "description"]
            .iter()
            .any(|field| str_at(skill, field).to_lowercase().contains(query))
}

fn clear_shared_skill_draft(s: &mut State) {
    s.error = None;
    s.edits.remove(SHARED_SKILL_DELETE);
    for key in [SHARED_SKILL_DRAFT, SHARED_SKILL_NAME, SHARED_SKILL_CONTENT] {
        s.edits.remove(key);
    }
}

fn shared_skills_section(s: &State, k: &Kit, found: &[&Value]) -> El {
    let creating = s.edits.contains_key(SHARED_SKILL_DRAFT);
    let toggle_label = tr(if creating { "取消" } else { "新建" });
    let toggle_glyph = if creating {
        &super::super::icons::X
    } else {
        &super::super::icons::PLUS
    };
    let toggle_look = if creating {
        super::super::icon_key::Look::default()
    } else {
        super::super::icon_key::Look::accent()
    }
    .disabled(s.busy);
    let add = super::super::icon_key::icon_key(
        "shared-skill-new",
        toggle_label,
        toggle_glyph,
        super::super::panels::heading_key(s),
        k,
        toggle_look,
        move |s| {
            if creating {
                clear_shared_skill_draft(s);
            } else {
                s.error = None;
                s.edits.remove(SHARED_SKILL_DELETE);
                s.edits
                    .insert(SHARED_SKILL_DRAFT.into(), rune::TextEdit::new("1"));
            }
        },
    );
    let scope = crate::view::muted(tr("所有 Bot 都会加载已启用的共享技能"), k)
        .px(10.0)
        .py(8.0);
    let form = creating.then(|| shared_skill_form(s, k));
    let rows = found.iter().map(|skill| shared_skill_row(s, skill, k));
    panels::section(
        k,
        "共享技能",
        Some(add),
        std::iter::once(scope).chain(form).chain(rows),
    )
    .key("shared-skills-section")
}

fn shared_skill_form(s: &State, k: &Kit) -> El {
    let content_edit = s
        .edits
        .get(SHARED_SKILL_CONTENT)
        .cloned()
        .unwrap_or_default();
    let busy = s.busy;
    let content_field = super::super::field::field(
        k,
        tr("技能内容"),
        false,
        super::super::parts::Textarea::new(&content_edit)
            .label(tr("技能内容"))
            .placeholder(tr("用 Markdown 写明适用场景与步骤…"))
            .rows(3)
            .asked(s, SHARED_SKILL_CONTENT)
            .disabled(busy)
            .on_edit(|s: &mut State| s.edits.entry(SHARED_SKILL_CONTENT.to_owned()).or_default())
            .build(k)
            .key("field-shared-skill-content"),
    );
    col()
        .key("shared-skill-form")
        .w_full()
        .padding(12.0)
        .gap(3.5)
        .child(super::super::panels::field_with(
            s,
            k,
            SHARED_SKILL_NAME,
            "技能名称",
            "",
            |input| input.placeholder(tr("例如：weekly-report")).disabled(busy),
        ))
        .child(crate::theme::hairline(k))
        .child(content_field)
        .child(crate::theme::hairline(k))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(super::super::panels::quiet_action(
                    k,
                    "shared-skill-cancel",
                    "取消",
                    busy,
                    clear_shared_skill_draft,
                ))
                .child(super::super::panels::small_primary(
                    k,
                    "shared-skill-save",
                    "保存",
                    busy,
                    |s| {
                        let name = super::super::panels::value(s, SHARED_SKILL_NAME, "")
                            .trim()
                            .to_owned();
                        let content = super::super::panels::value(s, SHARED_SKILL_CONTENT, "")
                            .trim()
                            .to_owned();
                        for (key, words) in
                            [(SHARED_SKILL_NAME, &name), (SHARED_SKILL_CONTENT, &content)]
                        {
                            if words.is_empty() {
                                return super::super::field::ask_for(s, key, |s| {
                                    s.edits.entry(key.to_owned()).or_default()
                                });
                            }
                        }
                        s.error = None;
                        s.dispatch(Action::Team {
                            path: "/shared-skills".into(),
                            change: TeamChange::Post(serde_json::json!({
                                "name": name,
                                "content": content,
                                "enabled": true,
                            })),
                            reply: TeamReply::Inline(SHARED_SAVED.into()),
                        });
                    },
                )),
        )
}

fn skill_lead(s: &State, k: &Kit, title: String, description: &str, enabled: bool) -> (El, El) {
    let icon_box = el()
        .size(32.0, 32.0)
        .radius(crate::theme::radius::XS)
        .fill(k.c.layer_02)
        .center()
        .child(
            rune::icon(&icons::ZAP, 16.0)
                .color(k.c.icon_base)
                .opacity(if enabled { 1.0 } else { 0.5 }),
        );
    let title = text(title)
        .font(crate::theme::font(k, 13.0, 500.0))
        .color(if enabled {
            k.c.text_base
        } else {
            k.c.text_muted
        })
        .max_lines(1);
    let body = if description.is_empty() {
        title.grow(1.0).min_w(0.0)
    } else {
        let words = text(description.to_owned())
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(if enabled {
                k.c.text_weak
            } else {
                k.c.text_muted
            })
            .max_lines(1);
        // Beside a phone row's keys there is no room for both: what it does goes under its name.
        if super::super::island_dock::narrow(s) {
            crate::view::titled_or_under(title, words)
        } else {
            crate::view::titled_with(k, title, description, words)
        }
    };
    (icon_box, body)
}

fn skill_toggle(
    k: &Kit,
    key: String,
    label_key: &str,
    target: &str,
    enabled: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    let label = tr(label_key);
    crate::theme::Toggle::new(enabled)
        .label(format!("{label}, {target}"))
        .hide_label()
        .disabled(disabled)
        .on_toggle(on_toggle)
        .build(k)
        .help(label)
        .key(key)
}

fn shared_skill_row(s: &State, skill: &Value, k: &Kit) -> El {
    let name = str_at(skill, "name").to_owned();
    let title = {
        let t = str_at(skill, "title");
        if t.is_empty() {
            name.clone()
        } else {
            t.to_owned()
        }
    };
    let description = str_at(skill, "description");
    let enabled = skill["enabled"].as_bool().unwrap_or(true);
    let busy = s.busy;
    let confirming = !name.is_empty()
        && s.edits
            .get(SHARED_SKILL_DELETE)
            .is_some_and(|edit| edit.text == name);
    let toggle_name = name.clone();
    let delete_name = name.clone();
    let row_actions = (!confirming).then(|| {
        row()
            .gap(6.0)
            .center_y()
            .child(skill_toggle(
                k,
                format!("shared-skill-toggle-{name}"),
                "启用共享技能",
                &title,
                enabled,
                busy || name.is_empty(),
                move |s: &mut State| {
                    s.error = None;
                    s.edits.remove(SHARED_SKILL_DELETE);
                    s.dispatch(Action::Team {
                        path: format!("/shared-skills/{}", crate::model::segment(&toggle_name)),
                        change: TeamChange::Patch(serde_json::json!({
                            "enabled": !enabled,
                        })),
                        reply: TeamReply::Inline(SKILL_CHANGED.into()),
                    });
                },
            ))
            .child(super::super::icon_button_off_corner(
                format!("shared-skill-delete-{name}"),
                format!("{}, {title}", tr("删除")),
                &icons::TRASH_2,
                28.0,
                crate::theme::radius::XS,
                k,
                busy || name.is_empty(),
                move |s: &mut State| {
                    s.error = None;
                    s.edits.insert(
                        SHARED_SKILL_DELETE.into(),
                        rune::TextEdit::new(&delete_name),
                    );
                },
            ))
    });
    let confirm_name = name.clone();
    let confirm_bar = confirming.then(|| {
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .flex_wrap()
            .center_y()
            .child(super::super::panels::quiet_action(
                k,
                &format!("shared-skill-delete-cancel-{name}"),
                "取消",
                busy,
                |s| {
                    s.edits.remove(SHARED_SKILL_DELETE);
                },
            ))
            .child(
                crate::theme::Button::new(tr("删除"))
                    .control_size(rune_kit::ControlSize::Small)
                    .variant(rune_kit::ButtonVariant::Danger)
                    .disabled(busy || name.is_empty())
                    .on_press(move |s: &mut State| {
                        s.error = None;
                        s.edits.remove(SHARED_SKILL_DELETE);
                        s.dispatch(Action::Team {
                            path: format!(
                                "/shared-skills/{}",
                                crate::model::segment(&confirm_name)
                            ),
                            change: TeamChange::Delete,
                            reply: TeamReply::Inline(SKILL_CHANGED.into()),
                        });
                    })
                    .build(k)
                    .label(format!("{}, {title}", tr("删除")))
                    .key(format!("shared-skill-delete-confirm-{name}")),
            )
    });
    let (icon_box, body) = skill_lead(s, k, title, description, enabled);
    col()
        .key(format!("shared-skill-{name}"))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .min_h(46.0)
                .gap(8.0)
                .center_y()
                .child(icon_box)
                .child(body)
                .children(row_actions),
        )
        .children(confirm_bar)
}

fn skill_stem(skill: &Value, path: &str) -> String {
    let raw = str_at(skill, "stem");
    if !raw.is_empty() {
        return raw.to_owned();
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    file.strip_suffix(".md").unwrap_or(file).to_owned()
}

fn skill_row(s: &State, skill: &Value, k: &Kit, can_share: bool) -> El {
    let bot = str_at(skill, "bot").to_owned();
    let path = str_at(skill, "path").to_owned();
    let stem = skill_stem(skill, &path);
    let name = str_at(skill, "name").to_owned();
    let description = str_at(skill, "description");
    let enabled = skill["enabled"].as_bool().unwrap_or(true);
    let can_mutate = !s.busy && !bot.is_empty() && !stem.is_empty();
    let open_path = path.clone();
    let target = match skill.str_nonempty("bot_name") {
        Some(bot_name) => format!("{name}, {bot_name}"),
        None => name.clone(),
    };
    let (icon_box, body) = skill_lead(s, k, name, description, enabled);
    let open = crate::view::list_row::boxed(
        k,
        row().px(8.0).focusable(true).cursor(rune::Cursor::Pointer),
    )
    .key(format!("skill-open-{path}"))
    .role("button")
    .label(target.clone())
    .min_h(46.0)
    .min_w(0.0)
    .grow(1.0)
    .w(0.0)
    .gap(8.0)
    .center_y()
    .child(icon_box)
    .child(body)
    .child(
        rune::icon(&icons::CHEVRON_RIGHT, 14.0)
            .color(k.c.icon_base)
            .a11y_hidden(),
    )
    .on_press(move |s: &mut State| {
        if shown(s) {
            super::super::stage::close(s);
        }
        crate::view::space::show(s, &open_path);
    });
    let share = can_share.then(|| {
        let (share_bot, share_stem) = (bot.clone(), stem.clone());
        let key = format!("skill-share-{path}");
        let press = move |s: &mut State| {
            s.error = None;
            s.dispatch(Action::Team {
                path: format!(
                    "/bots/{}/skills/{}/share",
                    crate::model::segment(&share_bot),
                    crate::model::segment(&share_stem)
                ),
                change: TeamChange::Post(serde_json::json!({})),
                reply: TeamReply::Inline(SKILL_CHANGED.into()),
            });
        };
        super::super::icon_button_off_corner(
            key,
            format!("{}, {target}", tr("设为共享")),
            &super::super::panels::icons::USERS_GROUP,
            28.0,
            crate::theme::radius::XS,
            k,
            !can_mutate,
            press,
        )
    });
    let (toggle_bot, toggle_stem) = (bot, stem);
    row()
        .key(format!("skill-{path}"))
        .min_h(46.0)
        .min_w(0.0)
        .grow(1.0)
        .w(0.0)
        .gap(6.0)
        .center_y()
        .child(open)
        .children(share)
        .child(skill_toggle(
            k,
            format!("skill-toggle-{path}"),
            "启用技能",
            &target,
            enabled,
            !can_mutate,
            move |s: &mut State| {
                s.error = None;
                s.dispatch(Action::Team {
                    path: format!(
                        "/bots/{}/skills/{}",
                        crate::model::segment(&toggle_bot),
                        crate::model::segment(&toggle_stem)
                    ),
                    change: TeamChange::Patch(serde_json::json!({
                        "enabled": !enabled,
                    })),
                    reply: TeamReply::Inline(SKILL_CHANGED.into()),
                });
            },
        ))
}

/// A pasted GitHub link: one key per Bot that can take the skill.
fn add_card(s: &State, k: &Kit, listed: &Value, url: &str, only: Option<&str>) -> El {
    let bots = array(listed, "bots")
        .iter()
        .filter(|bot| only.is_none_or(|id| bot["id"] == id))
        .collect::<Vec<_>>();
    let mut keys = row().w_full().gap(6.0).flex_wrap();
    for bot in &bots {
        let id = str_at(bot, "id").to_owned();
        let url = url.to_owned();
        keys = keys.child(super::super::panels::small_action(
            k,
            &format!("skill-add-{id}"),
            &t("添加到 {0}", &[str_at(bot, "name")]),
            s.busy,
            move |s| {
                s.error = None;
                s.dispatch(Action::Team {
                    path: "/skills/github".into(),
                    change: TeamChange::Post(serde_json::json!({"bot": id, "url": url})),
                    reply: TeamReply::Inline(ADDED.into()),
                });
            },
        ));
    }
    crate::theme::card(k)
        .key("skill-add")
        .padding(12.0)
        .gap(8.0)
        .child(
            text(url.to_owned())
                .font(crate::theme::font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .wrap_anywhere(),
        )
        .child(if bots.is_empty() {
            crate::view::muted(tr("没有能加技能的 Bot"), k)
        } else {
            keys
        })
}

fn is_team_admin(s: &State) -> bool {
    s.hooks.session().is_team_admin(s)
}

fn clear_template_draft(s: &mut State) {
    s.error = None;
    s.edits.remove(TEAM_TEMPLATE_DELETE);
    for key in [
        TEMPLATE_DRAFT,
        TEMPLATE_NAME,
        TEMPLATE_EMOJI,
        TEMPLATE_SUMMARY,
        TEMPLATE_SOUL,
    ] {
        s.edits.remove(key);
    }
}

fn template_tools(s: &State, k: &Kit) -> Option<El> {
    let admin = is_team_admin(s);
    if !admin {
        return None;
    }
    let creating = s.edits.contains_key(TEMPLATE_DRAFT);
    let key_el = if creating {
        super::super::icon_key::icon_key(
            "team-template-new",
            tr("取消"),
            &super::super::icons::X,
            super::super::panels::KEY,
            k,
            super::super::icon_key::Look::default().disabled(s.busy),
            clear_template_draft,
        )
    } else {
        super::super::panels::primary_key(
            k,
            "team-template-new",
            "发布模板",
            &super::super::icons::PLUS,
            s.busy,
            |s| {
                s.error = None;
                s.edits.remove(TEAM_TEMPLATE_DELETE);
                s.edits
                    .insert(TEMPLATE_DRAFT.into(), rune::TextEdit::new("1"));
            },
        )
    };
    Some(
        row()
            .w_full()
            .center_y()
            .justify_end()
            .gap(8.0)
            .child(key_el),
    )
}

fn team_templates(s: &State, k: &Kit) -> El {
    let admin = is_team_admin(s);
    let creating = admin && s.edits.contains_key(TEMPLATE_DRAFT);
    let Some(listed) = s.panel_cache.get(TEMPLATES_PATH) else {
        return if creating {
            template_form(s, k)
        } else {
            crate::view::reading(s, k)
        };
    };
    let all = array(listed, "templates");
    let mut out = col().key("team-template-list").w_full().gap(10.0);
    if creating {
        out = out.child(template_form(s, k));
    }
    if all.is_empty() {
        return out.child(
            super::super::empty_note(k, "团队还没有发布 Bot 模板").key("team-template-none"),
        );
    }
    let rows = all
        .iter()
        .map(|item| team_template_row(s, k, item, admin))
        .collect();
    out.child(super::super::grouped(k, rows))
}

fn template_form(s: &State, k: &Kit) -> El {
    let busy = s.busy;
    crate::theme::card(k)
        .key("team-template-form")
        .w_full()
        .padding(12.0)
        .gap(3.5)
        .child(super::super::panels::field_with(
            s,
            k,
            TEMPLATE_EMOJI,
            "图标",
            "🤖",
            |input| input.disabled(busy),
        ))
        .child(crate::theme::hairline(k))
        .child(super::super::panels::field_with(
            s,
            k,
            TEMPLATE_NAME,
            "模板名称",
            "如：周报助手",
            |input| input.disabled(busy),
        ))
        .child(crate::theme::hairline(k))
        .child(super::super::panels::field_with(
            s,
            k,
            TEMPLATE_SUMMARY,
            "简介",
            "一句话说明这个 Bot 做什么",
            |input| input.disabled(busy),
        ))
        .child(crate::theme::hairline(k))
        .child(super::super::panels::field_with(
            s,
            k,
            TEMPLATE_SOUL,
            "职责与指令",
            "安装时会作为这个 Bot 的默认职责说明",
            |input| input.disabled(busy),
        ))
        .child(crate::theme::hairline(k))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(super::super::panels::quiet_action(
                    k,
                    "team-template-cancel",
                    "取消",
                    busy,
                    clear_template_draft,
                ))
                .child(super::super::panels::small_primary(
                    k,
                    "team-template-save",
                    "保存模板",
                    busy,
                    |s| {
                        let name = super::super::panels::value(s, TEMPLATE_NAME, "")
                            .trim()
                            .to_owned();
                        if name.is_empty() {
                            return super::super::field::ask_for(s, TEMPLATE_NAME, |s| {
                                s.edits.entry(TEMPLATE_NAME.to_owned()).or_default()
                            });
                        }
                        let emoji = super::super::panels::value(s, TEMPLATE_EMOJI, "")
                            .trim()
                            .to_owned();
                        let summary = super::super::panels::value(s, TEMPLATE_SUMMARY, "")
                            .trim()
                            .to_owned();
                        let soul = super::super::panels::value(s, TEMPLATE_SOUL, "")
                            .trim()
                            .to_owned();
                        s.error = None;
                        s.dispatch(Action::Team {
                            path: TEMPLATES_PATH.into(),
                            change: TeamChange::Post(serde_json::json!({
                                "name": name,
                                "emoji": emoji,
                                "summary": summary,
                                "soul": soul,
                            })),
                            reply: TeamReply::Inline(TEMPLATE_SAVED.into()),
                        });
                    },
                )),
        )
}

const TEAM_TEMPLATE_DELETE: &str = "team-template-delete-confirm";

fn team_template_row(s: &State, k: &Kit, item: &Value, admin: bool) -> El {
    let id = str_at(item, "id").to_owned();
    let (name, emoji, install_purpose) = template_fields(item);
    let summary = str_at(item, "summary").to_owned();
    let install_name = name.clone();
    let install_emoji = emoji.clone();
    let confirming = admin
        && !id.is_empty()
        && s.edits
            .get(TEAM_TEMPLATE_DELETE)
            .is_some_and(|e| e.text == id);
    let delete_id = id.clone();
    let confirm_id = id.clone();
    let mut actions = row().gap(6.0).flex_wrap().center_y();
    if confirming {
        actions = actions
            .child(super::super::panels::quiet_action(
                k,
                &format!("team-template-delete-cancel-{id}"),
                "取消",
                s.busy,
                |s| {
                    s.edits.remove(TEAM_TEMPLATE_DELETE);
                },
            ))
            .child(
                crate::theme::Button::new(tr("删除"))
                    .control_size(rune_kit::ControlSize::Small)
                    .variant(rune_kit::ButtonVariant::Danger)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        s.error = None;
                        s.edits.remove(TEAM_TEMPLATE_DELETE);
                        s.dispatch(Action::Team {
                            path: format!("{TEMPLATES_PATH}/{confirm_id}"),
                            change: TeamChange::Delete,
                            reply: TeamReply::Inline(TEMPLATE_DELETED.into()),
                        });
                    })
                    .build(k)
                    .label(format!("{}, {name}", tr("删除")))
                    .key(format!("team-template-delete-confirm-{id}")),
            );
    } else {
        actions = actions
            .children(admin.then(|| {
                super::super::icon_button_off(
                    format!("team-template-delete-{delete_id}"),
                    format!("{}, {name}", tr("删除")),
                    &super::super::icons::TRASH_2,
                    super::super::panels::KEY,
                    k,
                    s.busy,
                    move |s| {
                        s.error = None;
                        s.edits
                            .insert(TEAM_TEMPLATE_DELETE.into(), rune::TextEdit::new(&delete_id));
                    },
                )
            }))
            .child(install_key(
                k,
                format!("team-template-install-{id}"),
                &name,
                s.busy,
                move |s| {
                    s.error = None;
                    s.edits.remove(TEAM_TEMPLATE_DELETE);
                    super::super::stage::close(s);
                    s.dispatch(Action::CreateBot {
                        name: install_name.clone(),
                        emoji: install_emoji.clone(),
                        appearance: serde_json::Map::new(),
                        group: None,
                        approval: None,
                        purpose: install_purpose.clone(),
                        provider: None,
                    });
                },
            ));
    }
    template_row(
        k,
        format!("team-template-{id}"),
        &emoji,
        &name,
        summary,
        actions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn action_name(rt: &Runtime<State>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
            .unwrap_or_else(|| panic!("missing action label: {key}"))
    }

    #[test]
    fn a_long_template_summary_wraps_beside_its_key_on_a_phone() {
        const SUMMARY: &str = "Checks service health or key metrics on schedule and alerts only \
                               on anomalies";
        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                let k = crate::theme::kit(false);
                let key =
                    super::super::super::panels::small_action(&k, "go", "安装", false, |_| {});
                rune::col().w(320.0).child(template_row(
                    &k,
                    "row".into(),
                    "🛡️",
                    "Ops Monitor Assistant",
                    SUMMARY.into(),
                    key,
                ))
            },
            (390.0, 300.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let all = rt.elements();
        let words = all.iter().find(|e| e.text.as_deref() == Some(SUMMARY));
        let words = words.expect("the whole summary").rect;
        let key = rt.presented("go").unwrap().0;
        assert!(words[0] + words[2] <= key[0], "{words:?} {key:?}");
        assert!(words[3] > 24.0, "on two lines: {words:?}");
    }

    #[test]
    fn narrow_templates_keep_the_name_and_summary_together_above_wide_actions() {
        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                rune::col().w_full().child(template_row_with_face(
                    &crate::theme::kit(false),
                    "row".into(),
                    el().size(32.0, 32.0),
                    "Recherche- und Analyseassistent",
                    "Sammelt Informationen und vergleicht Optionen".into(),
                    el().key("action").size(96.0, 32.0),
                ))
            },
            (240.0, 740.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let [x, y, w, _] = rt.presented("action").unwrap().0;
        let elements = rt.elements();
        let summary = elements
            .iter()
            .find(|e| e.text.as_deref().is_some_and(|s| s.starts_with("Sammelt")))
            .unwrap();
        let [_, top, width, height] = summary.rect;
        assert!(
            width >= 195.0 && top + height <= y,
            "{:?}, {y}",
            summary.rect
        );
        assert!((x + w - 240.0).abs() < 0.5);
    }

    #[test]
    fn shared_skills_section_create_toggle_delete_and_bot_skill_controls() {
        fn unwrap(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }

        let mut s = State {
            ready: true,
            backend_session: Some(1),
            ..State::default()
        };
        s.stage.card.set([0.0, 0.0, 860.0, 640.0]);
        open(&mut s, SKILLS);
        s.panel_cache.insert(
            PATH.into(),
            json!({
                "bots": [{"id": "b1", "name": "研发助手"}],
                "shared_skills": [
                    {
                        "name": "weekly",
                        "title": "周报模板",
                        "description": "统一输出团队周报",
                        "content": "# 周报",
                        "enabled": true
                    }
                ],
                "skills": [
                    {
                        "bot": "b1",
                        "bot_name": "研发助手",
                        "stem": "deploy",
                        "name": "自动发布",
                        "description": "检查构建并发布",
                        "path": "bots/b1/skills/deploy.md",
                        "enabled": true
                    }
                ]
            }),
        );

        let mut rt = Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false), false),
            (860.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("shared-skills-section").is_some());
        assert!(rt.find("shared-skill-weekly").is_some());
        assert!(rt.find("shared-skill-toggle-weekly").is_some());
        assert!(rt.find("shared-skill-delete-weekly").is_some());
        assert!(rt.find("skill-share-bots/b1/skills/deploy.md").is_some());
        assert!(rt.find("skill-toggle-bots/b1/skills/deploy.md").is_some());
        // The bare switches beside the share and delete actions name themselves on hover.
        let help = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.help)
        };
        assert_eq!(
            help("skill-toggle-bots/b1/skills/deploy.md").as_deref(),
            Some("启用技能")
        );
        assert_eq!(
            help("shared-skill-toggle-weekly").as_deref(),
            Some("启用共享技能")
        );

        for key in ["shared-skill-toggle-weekly", "shared-skill-delete-weekly"] {
            assert!(action_name(&rt, key).contains("周报模板"));
        }
        for key in ["skill-open", "skill-share", "skill-toggle"] {
            let name = action_name(&rt, &format!("{key}-bots/b1/skills/deploy.md"));
            assert!(name.contains("自动发布") && name.contains("研发助手"));
        }

        // Toggle shared skill -> PATCH /shared-skills/weekly
        let (tx, ty) = rt.find("shared-skill-toggle-weekly").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::Team {
                path,
                change: TeamChange::Patch(body),
                reply: TeamReply::Inline(r),
            } if path == "/shared-skills/weekly" && body["enabled"] == false && r == SKILL_CHANGED
        )));

        // Delete shared skill requires inline two-click confirmation (cancel works, confirm deletes).
        rt.update(|s, _| s.actions.clear());
        let (dx, dy) = rt.find("shared-skill-delete-weekly").unwrap();
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        assert!(
            rt.state.actions.is_empty(),
            "first delete click must only open confirmation"
        );
        assert!(rt.find("shared-skill-delete-confirm-weekly").is_some());
        assert!(action_name(&rt, "shared-skill-delete-confirm-weekly").contains("周报模板"));
        let (cx, cy) = rt.find("shared-skill-delete-cancel-weekly").unwrap();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("shared-skill-delete-confirm-weekly").is_none());

        let (dx, dy) = rt.find("shared-skill-delete-weekly").unwrap();
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        let (fx, fy) = rt.find("shared-skill-delete-confirm-weekly").unwrap();
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::Team {
                path,
                change: TeamChange::Delete,
                reply: TeamReply::Inline(r),
            } if path == "/shared-skills/weekly" && r == SKILL_CHANGED
        )));

        // Toggle bot skill -> PATCH /bots/b1/skills/deploy
        rt.update(|s, _| s.actions.clear());
        let (bx, by) = rt.find("skill-toggle-bots/b1/skills/deploy.md").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::Team {
                path,
                change: TeamChange::Patch(body),
                reply: TeamReply::Inline(r),
            } if path == "/bots/b1/skills/deploy" && body["enabled"] == false && r == SKILL_CHANGED
        )));

        // Promote bot skill to shared -> POST /bots/b1/skills/deploy/share
        rt.update(|s, _| s.actions.clear());
        let (sx, sy) = rt.find("skill-share-bots/b1/skills/deploy.md").unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::Team {
                path,
                change: TeamChange::Post(_),
                reply: TeamReply::Inline(r),
            } if path == "/bots/b1/skills/deploy/share" && r == SKILL_CHANGED
        )));

        // Open create shared skill form, fill fields, save -> POST /shared-skills
        rt.update(|s, _| s.actions.clear());
        let (nx, ny) = rt.find("shared-skill-new").unwrap();
        rt.pointer_down(nx, ny);
        rt.pointer_up(nx, ny);
        rt.frame(0.0);
        assert!(rt.find("shared-skill-form").is_some());
        let scope = tr("所有 Bot 都会加载已启用的共享技能");
        assert!(rt.elements().iter().any(|e| {
            e.text.as_deref() == Some(scope.as_str()) && e.rect[2] > 0.0 && e.rect[3] > 0.0
        }));

        rt.update(|s, _| {
            s.edits.insert(
                SHARED_SKILL_NAME.into(),
                rune::TextEdit::new("release-check"),
            );
            s.edits.insert(
                SHARED_SKILL_CONTENT.into(),
                rune::TextEdit::new("# 发布检查\n1. 跑测试"),
            );
        });
        rt.frame(0.0);

        let (px, py) = rt.find("shared-skill-save").unwrap();
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::Team {
                path,
                change: TeamChange::Post(body),
                reply: TeamReply::Inline(r),
            } if path == "/shared-skills"
                && body["name"] == "release-check"
                && body["content"] == "# 发布检查\n1. 跑测试"
                && body["enabled"] == true
                && r == SHARED_SAVED
        )));

        // Answering SHARED_SAVED clears form edits and refreshes /skills
        rt.update(|s, _| {
            s.actions.clear();
            answered(s, SHARED_SAVED);
        });
        assert!(!rt.state.edits.contains_key(SHARED_SKILL_DRAFT));
        assert!(!rt.state.edits.contains_key(SHARED_SKILL_NAME));
        assert!(!rt.state.edits.contains_key(SHARED_SKILL_CONTENT));
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::ReadPanel(p) if p == PATH
        )));
    }

    #[test]
    fn a_refused_template_write_is_said() {
        let mut s = State {
            ready: true,
            boot: json!({"team": {"admin": true}}),
            ..State::default()
        };
        open(&mut s, TEMPLATES);
        crate::controller::apply_panel(&mut s, TEMPLATE_SAVED.into(), Err("refused".into()));
        assert_eq!(s.error.as_deref(), Some("refused"));
    }

    #[test]
    fn deleting_a_template_keeps_the_one_being_written() {
        let mut s = State {
            ready: true,
            fixture: true,
            ..State::default()
        };
        for (key, words) in [
            (TEAM_TEMPLATE_DELETE, "old"),
            (TEMPLATE_DRAFT, ""),
            (TEMPLATE_NAME, "New"),
            (TEMPLATE_SOUL, "Half written"),
        ] {
            s.edits.insert(key.into(), rune::TextEdit::new(words));
        }
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let item = json!({"id": "old", "name": "Old"});
                team_template_row(s, &crate::theme::kit(false), &item, true)
            },
            (640.0, 200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(action_name(&rt, "team-template-delete-confirm-old").contains("Old"));
        crate::view::market::tests::tap(&mut rt, "team-template-delete-confirm-old");
        let Some(Action::Team {
            reply: TeamReply::Inline(reply),
            ..
        }) = rt.state.actions.pop()
        else {
            panic!("nothing was deleted");
        };
        rt.update(|s, _| answered(s, &reply));
        assert_eq!(rt.state.edits[TEMPLATE_NAME].text, "New");
        assert_eq!(rt.state.edits[TEMPLATE_SOUL].text, "Half written");
        assert!(rt.state.edits.contains_key(TEMPLATE_DRAFT));
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::ReadPanel(path)] if path == TEMPLATES_PATH
        ));
    }

    #[test]
    fn skill_none_empty_note_respects_shared_skills() {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            ..State::default()
        };
        s.stage.card.set([0.0, 0.0, 860.0, 640.0]);
        open(&mut s, SKILLS);
        s.panel_cache.insert(
            PATH.into(),
            json!({
                "bots": [],
                "shared_skills": [{
                    "name": "weekly",
                    "title": "周报模板",
                    "description": "统一输出团队周报",
                    "enabled": true
                }],
                "skills": []
            }),
        );

        let mut rt = Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false), false),
            (860.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Shared skill present -> no misleading `skill-none` empty note.
        assert!(rt.find("shared-skill-weekly").is_some());
        assert!(rt.find("skill-none").is_none());

        rt.update(|s, _| {
            s.edits
                .insert(SKILL_SEARCH.into(), rune::TextEdit::new("nonexistent"));
        });
        rt.frame(0.0);
        assert!(rt.find("shared-skill-weekly").is_none());
        assert!(rt.find("skill-none").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("没有找到"))
        );
    }

    #[test]
    fn skill_description_contrast_and_narrow_confirm_layout() {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            ..State::default()
        };
        s.stage.card.set([0.0, 0.0, 760.0, 640.0]);
        open(&mut s, SKILLS);
        s.panel_cache.insert(
            PATH.into(),
            json!({
                "bots": [{"id": "b1", "name": "Dev Bot"}],
                "shared_skills": [
                    {
                        "name": "weekly",
                        "title": "周报模板",
                        "description": "启用态共享描述",
                        "enabled": true
                    },
                    {
                        "name": "paused",
                        "title": "停用模板",
                        "description": "停用态共享描述",
                        "enabled": false
                    }
                ],
                "skills": [
                    {
                        "bot": "b1",
                        "bot_name": "Dev Bot",
                        "path": "bots/b1/skills/on.md",
                        "stem": "on",
                        "name": "上线",
                        "description": "启用态技能描述",
                        "enabled": true
                    },
                    {
                        "bot": "b1",
                        "bot_name": "Dev Bot",
                        "path": "bots/b1/skills/off.md",
                        "stem": "off",
                        "name": "下线",
                        "description": "停用态技能描述",
                        "enabled": false
                    }
                ]
            }),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false), false),
            (760.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let glyph_ink_strength = |rt: &Runtime<State>, words: &str| {
            let rect = rt
                .elements()
                .into_iter()
                .find(|el| el.text.as_deref() == Some(words))
                .expect(words)
                .rect;
            let spatial = rt.spatial_nodes();
            rt.instances
                .iter()
                .filter(|inst| inst.kind() == Some(rune::render::Kind::Glyph))
                .filter(|inst| {
                    // Scroll contents use local coordinates, while element bounds are in the window.
                    let [dx, dy] = spatial
                        .get(usize::from(inst.spatial_id()))
                        .map_or([0.0; 2], |node| node.offset);
                    let [x, y, w, h] = inst.rect;
                    let cx = x + dx + w * 0.5;
                    let cy = y + dy + h * 0.5;
                    (rect[0]..=rect[0] + rect[2]).contains(&cx)
                        && (rect[1]..=rect[1] + rect[3]).contains(&cy)
                })
                .map(|inst| {
                    let [r, g, b, a] = inst.fill;
                    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    a * (1.0 - luma)
                })
                .reduce(f32::max)
                .unwrap_or_else(|| panic!("missing glyphs for {words} at {rect:?}"))
        };
        let enabled_shared = glyph_ink_strength(&rt, "启用态共享描述");
        let disabled_shared = glyph_ink_strength(&rt, "停用态共享描述");
        assert!(
            enabled_shared > disabled_shared,
            "enabled shared skill description ({enabled_shared}) must be higher contrast than disabled ({disabled_shared})"
        );
        let enabled_bot = glyph_ink_strength(&rt, "启用态技能描述");
        let disabled_bot = glyph_ink_strength(&rt, "停用态技能描述");
        assert!(
            enabled_bot > disabled_bot,
            "enabled bot skill description ({enabled_bot}) must be higher contrast than disabled ({disabled_bot})"
        );

        // Opening delete confirmation on a 2-column card hides Toggle and keeps title readable.
        let (dx, dy) = rt.find("shared-skill-delete-weekly").unwrap();
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        assert!(rt.find("shared-skill-toggle-weekly").is_none());
        assert!(rt.find("shared-skill-delete-confirm-weekly").is_some());
        assert!(rt.find("shared-skill-delete-cancel-weekly").is_some());
        let title_rect = rt
            .elements()
            .into_iter()
            .find(|el| el.text.as_deref() == Some("周报模板"))
            .unwrap()
            .rect;
        assert!(
            title_rect[2] > 40.0,
            "title width must not be crushed while confirming delete: {title_rect:?}"
        );
        assert!(step_back(&mut rt.state));
        assert!(!rt.state.edits.contains_key(SHARED_SKILL_DELETE));
        assert!(!step_back(&mut rt.state));
    }

    #[test]
    fn assistants_page_renders_starter_templates_and_installs_bot() {
        fn unwrap(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }

        let mut s = State {
            ready: true,
            backend_session: Some(1),
            error: Some("stale error".into()),
            ..State::default()
        };
        s.stage.card.set([0.0, 0.0, 860.0, 640.0]);
        open(&mut s, ASSISTANTS);
        assert!(!step_back(&mut s));
        assert!(crumb_of(&s).is_none());

        let mut rt = Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false), false),
            (860.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        for (id, _, _, name, ..) in STARTER_TEMPLATES {
            assert!(
                rt.find(&format!("starter-template-{id}")).is_some(),
                "missing starter template card {id}"
            );
            let key = format!("starter-template-install-{id}");
            assert!(
                rt.find(&key).is_some(),
                "missing starter template install button {id}"
            );
            let label = action_name(&rt, &key);
            assert_eq!(label, format!("{}, {}", tr("安装"), tr(name)));
        }

        rt.update(|s, _| s.error = Some("stale error".into()));
        rt.frame(0.0);
        let (x, y) = rt.find("starter-template-install-daily-brief").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        assert!(rt.state.error.is_none());
        assert!(!shown(&rt.state));
        assert!(rt.state.actions.iter().any(|action| matches!(
            unwrap(action),
            Action::CreateBot {
                name,
                emoji,
                appearance,
                group: None,
                approval: None,
                purpose,
                provider: None,
            } if name == &tr("每日简报助手")
                && emoji == "📰"
                && appearance.is_empty()
                && purpose == &tr("每天帮我整理关键待办、近期进展与需要优先处理的事项，用精炼要点输出。")
        )));
    }
}
