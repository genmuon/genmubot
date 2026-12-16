//! The model providers settings page. The worker owns every side effect.
use super::{note, on_submit, tr};
use crate::model::{Action, State, machine_cli_subscriptions, work_computer_online};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextInput};
use serde_json::{Value, json};

#[derive(serde::Serialize, serde::Deserialize)]
struct CodeSubmission {
    session: u32,
    job: String,
    output: usize,
    revision: u64,
    accepted: bool,
}

fn submission_key(id: &str) -> String {
    format!("provider-submission-{id}")
}
fn revision_key(id: &str) -> String {
    format!("provider-input-revision-{id}")
}
fn input_revision(s: &State, id: &str) -> u64 {
    s.edits
        .get(&revision_key(id))
        .and_then(|edit| edit.text.parse().ok())
        .unwrap_or(0)
}

fn submitted(s: &State, id: &str, job: &str) -> Option<CodeSubmission> {
    let record: CodeSubmission =
        serde_json::from_str(&s.edits.get(&submission_key(id))?.text).ok()?;
    (record.job == job
        && s.backend_session.or(s.fixture.then_some(0)) == Some(record.session)
        && active_login(s, id, job).is_some())
    .then_some(record)
}

impl State {
    pub(crate) fn provider_code_edited(&mut self, id: &str) {
        let revision = input_revision(self, id).saturating_add(1);
        self.edits
            .insert(revision_key(id), TextEdit::new(revision.to_string()));
    }

    pub(crate) fn provider_code_submitted(&mut self, id: &str, job: &str) -> bool {
        let Some(current) = active_login(self, id, job).filter(|job| job["takes_code"] == true)
        else {
            return false;
        };
        let Some(session) = self.backend_session.or(self.fixture.then_some(0)) else {
            return false;
        };
        let record = CodeSubmission {
            session,
            job: job.to_owned(),
            output: current["output"].as_str().unwrap_or("").len(),
            revision: input_revision(self, id),
            accepted: false,
        };
        self.edits.insert(
            submission_key(id),
            TextEdit::new(serde_json::to_string(&record).expect("code submission metadata")),
        );
        true
    }

    pub(crate) fn provider_code_saved(&mut self, id: &str, job: &str) {
        let Some(mut record) = submitted(self, id, job) else {
            return;
        };
        if input_revision(self, id) == record.revision {
            self.edits.remove(&format!("provider-code-{id}"));
        }
        record.accepted = true;
        self.edits.insert(
            submission_key(id),
            TextEdit::new(serde_json::to_string(&record).expect("code submission metadata")),
        );
    }

    pub(crate) fn provider_code_feedback(&self, id: &str, job: &str) -> Option<String> {
        let record = submitted(self, id, job).filter(|record| record.accepted)?;
        let output = active_login(self, id, job)?["output"]
            .as_str()
            .unwrap_or("");
        let answer = output.get(record.output..).unwrap_or(output).trim();
        Some(if answer.is_empty() {
            tr("已提交，等 CLI 确认…")
        } else {
            answer.to_owned()
        })
    }
}

pub(super) mod brands;
pub(crate) use brands::mark as provider_mark;
pub(crate) use brands::mark_at as provider_mark_at;
mod choices;
mod vendor;

pub const TEAM_SYNC_NODES: &str = "/team/nodes";

pub(super) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let mut layer = choices::overlays(s, k);
    layer.extend(computer_menu(s, k).into_iter().flatten());
    layer.extend(add_menu(s, k).into_iter().flatten());
    layer.extend(more_menu(s, k).into_iter().flatten());
    layer.extend(cli_confirmations(s, k, view));
    layer.extend(vendor::confirmations(s, k, view));
    layer.extend(vendor::sync_dialog(s, k, view));
    layer
}

/// Closes the detail view's `⋯` overflow menu (for example when stepping back to the list).
pub fn close_more_menu(s: &mut State) {
    if crate::view::select_open(s, MORE) {
        crate::view::toggle_select(s, MORE);
    }
}

/// The open provider's display name for the settings header bar when drilled into a detail page.
pub fn header_title(s: &State) -> Option<String> {
    let open = opened(s);
    if open.is_empty() {
        return None;
    }
    if open == "new" {
        return Some(tr("自定义"));
    }
    let data = s.providers_data();
    if let Some(name) = data["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == open)
        .map(|p| p["name"].as_str().unwrap_or(open))
    {
        return Some(name.to_owned());
    }
    data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(data["vendors"].as_array().into_iter().flatten())
        .find(|v| v["id"] == open)
        .map(|v| tr(v["name"].as_str().unwrap_or(open)))
}

/// Group providers by connection type. The selected provider opens in the same pane.
pub fn providers(s: &State, k: &Kit, mobile: bool) -> El {
    let listing = listing(s, k, mobile);
    let tabs = toolbar(s, k);
    let data = s.providers_data();
    let needs_update =
        s.providers_computer.is_some() && crate::model::node_catalogue_needs_api_upgrade(data);
    // Its owner manages its CLIs below, as on any computer; only an API-key Mac needs a word.
    let isolated = isolated_primary(s) && !machine_cli_subscriptions(data);
    if tabs.is_none() && !needs_update && !isolated {
        return listing;
    }
    col()
        .w_full()
        .gap(14.0)
        .children(tabs)
        .children(isolated.then(|| {
            note(
                "这台 Mac 同时是个人主服务器，团队 Bot 在这里用独立的 Codex API Key。",
                k,
            )
            .key("providers-isolated-primary")
            .role("status")
        }))
        .children(needs_update.then(|| {
            note(crate::model::NODE_API_UPGRADE, k)
                .key("providers-node-api-upgrade")
                .role("status")
        }))
        .child(listing)
}

fn isolated_primary(s: &State) -> bool {
    s.providers_computer.is_some() && s.providers_data()["isolated_primary"] == true
}

fn allows_local_presets(s: &State) -> bool {
    let data = s.providers_data();
    s.team().is_none()
        && s.providers_computer.is_none()
        && data["company"] != true
        && data["isolated_primary"] != true
}

/// One tab per computer the owner signed in on (work computers): each has its own CLIs, sign-ins
/// and model choices. None while this is the only one.
fn other_computers(s: &State) -> impl Iterator<Item = &Value> {
    s.panel_cache
        .get("/computers")
        .and_then(|value| value["computers"].as_array())
        .into_iter()
        .flatten()
        .skip(1)
}

const COMPUTER: &str = "providers-computer";
/// The widest the computer key gets in the title row, which a phone shares with the title.
const COMPUTER_KEY: f32 = 168.0;

/// The work computers the owner signed in on, after the primary: (id, name, online).
fn work_computers(s: &State) -> Vec<(String, String, bool)> {
    if !s.moves_bots() {
        return Vec::new();
    }
    other_computers(s)
        .filter_map(|computer| {
            let id = computer["id"].as_str()?.to_owned();
            let name = computer["name"].as_str().unwrap_or(&id).to_owned();
            Some((id, name, work_computer_online(computer)))
        })
        .collect()
}

/// A computer's name as its select and list write it: an offline one says so.
fn computer_name(name: &str, online: bool) -> String {
    if online {
        name.to_owned()
    } else {
        format!("{name} · {}", tr("离线"))
    }
}

/// Which computer's providers the page shows: one select in the title row beside ×, however
/// many computers the owner signs in on, the primary first. None while the primary is the only
/// one.
pub fn computer_select(s: &State, k: &Kit) -> Option<El> {
    let others = work_computers(s);
    if !s.moves_bots() || (others.is_empty() && s.providers_computer.is_none()) {
        return None;
    }
    let mut names: Vec<_> = std::iter::once(tr("主服务器"))
        .chain(
            others
                .iter()
                .map(|(_, name, online)| computer_name(name, *online)),
        )
        .collect();
    // A failed turn can open a node before /computers responds. Show its own
    // identity until we know the name, never the primary's label or a guessed status.
    let current = s.providers_computer.as_ref().map_or(0, |chosen| {
        others.iter().position(|(id, ..)| id == chosen).map_or_else(
            || {
                names.push(chosen.clone());
                names.len() - 1
            },
            |at| at + 1,
        )
    });
    // The list is `computer_menu`'s, for its dots; the key only opens it. Wrapped, so a title row
    // that grows its tools to push them right (the company card's) can: the key itself stops
    // at its widest.
    Some(
        row().min_w(0.0).shrink().justify_end().child(
            crate::view::select_sm(
                s,
                k,
                COMPUTER,
                &tr("电脑"),
                names,
                current,
                false,
                |_, _| {},
                None,
            )
            // A computer's name runs to 100 bytes: the key cuts it short, the list shows it whole.
            .max_w(COMPUTER_KEY)
            .min_w(0.0)
            .shrink(),
        ),
    )
}

/// The select's open list: each computer with a dot, green while it is connected.
fn computer_menu(s: &State, k: &Kit) -> Option<[El; 2]> {
    if !crate::view::select_open(s, COMPUTER) {
        return None;
    }
    let dot = |online: bool| {
        row().size(16.0, 16.0).center().child(
            el().size(8.0, 8.0)
                .radius(crate::theme::radius::PILL)
                .fill(if online {
                    k.c.success.fg
                } else {
                    k.c.text_faint
                })
                .role("status")
                .label(tr(if online { "在线" } else { "离线" })),
        )
    };
    let mut list = crate::view::menu::Menu::new(368.0)
        .item("option0", tr("主服务器"), |s: &mut State| {
            crate::view::toggle_select(s, COMPUTER);
            choose_computer(s, None);
        })
        .lead(dot(true))
        .checked(s.providers_computer.is_none());
    for (at, (id, name, online)) in work_computers(s).into_iter().enumerate() {
        let chosen = s.providers_computer.as_deref() == Some(id.as_str());
        list = list
            .item(
                format!("option{}", at + 1),
                computer_name(&name, online),
                move |s: &mut State| {
                    crate::view::toggle_select(s, COMPUTER);
                    choose_computer(s, Some(id.clone()));
                },
            )
            .lead(dot(online))
            .checked(chosen);
    }
    Some(crate::view::hung_menu(
        s,
        k,
        COMPUTER,
        &tr("电脑"),
        list,
        132.0,
    ))
}

/// The row under the title: what the chosen work computer's page can do to it, at the right.
fn toolbar(s: &State, k: &Kit) -> Option<El> {
    // Another desktop's CLIs have their own upgrade.
    let upgrade = (s.providers_computer.is_some()
        && (!isolated_primary(s) || machine_cli_subscriptions(s.providers_data())))
    .then(|| upgrade_of(s, s.cli_source()))
    .flatten()
    .map(|(title, ready)| {
        crate::theme::Button::new(title)
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .disabled(!ready)
            .on_press(|s: &mut State| request(s, "", "cli-updates", json!({})))
            .build(k)
            .key("providers-computer-upgrade")
    });
    upgrade.map(|upgrade| {
        row()
            .w_full()
            .min_h(super::TOOLBAR)
            .center_y()
            .child(el().grow(1.0))
            .child(upgrade)
    })
}

/// A key on a list heading: the smallest one, so the heading keeps its height and stays quiet.
const HEADING_KEY: f32 = 22.0;

/// Another desktop's CLI list is not polled; this key on the CLI heading re-reads it.
fn refresh_key(s: &State, k: &Kit) -> Option<El> {
    (isolated_primary(s) && machine_cli_subscriptions(s.providers_data())).then(|| {
        crate::view::icon_key::icon_key(
            "providers-refresh-machine-cli",
            tr("刷新"),
            &crate::view::icons::REFRESH,
            HEADING_KEY,
            k,
            crate::view::icon_key::Look::default().disabled(!s.ready || s.busy),
            |s: &mut State| {
                s.error = None;
                s.dispatch(Action::ReadPanel(s.providers_page()));
            },
        )
        .help(tr("刷新"))
    })
}

/// Chat and the model picker must show the catalogue of the Bot's execution node.
pub(in crate::view) fn open_on(s: &mut State, computer: Option<String>, source: Option<&str>) {
    clear_node_edits(s);
    s.providers_computer = computer;
    s.edits.remove("providers-open");
    if let Some(id) = source.filter(|id| !id.is_empty() && *id != "new") {
        s.edits.insert("providers-open".into(), TextEdit::new(id));
    }
    let path = s.providers_page();
    super::open(s, "providers", Some(&path));
}

fn choose_computer(s: &mut State, computer: Option<String>) {
    if s.providers_computer == computer {
        return;
    }
    s.providers_computer = computer;
    clear_node_edits(s);
    s.error = None;
    s.dispatch(Action::ReadPanel(s.providers_page()));
}

pub fn clear_node_edits(s: &mut State) {
    close_more_menu(s);
    // Draft keys and confirmations belong to the computer where the form was opened.
    s.edits.retain(|key, _| !node_edit(key));
}

pub(crate) fn clear_session_edits(s: &mut State) {
    s.edits.retain(|key, _| {
        !node_edit(key) || key.starts_with("vendor-name-") || key.starts_with("vendor-engine-")
    });
}

fn node_edit(key: &str) -> bool {
    key.starts_with("vendor-") || key.starts_with("provider-")
}

fn listing(s: &State, k: &Kit, mobile: bool) -> El {
    let data = s.providers_data();
    let Some(providers) = data["providers"].as_array() else {
        return row()
            .w_full()
            .gap(8.0)
            .center_y()
            .children(
                s.error
                    .is_none()
                    .then(|| note("正在读取模型供应商…", k).grow(1.0)),
            )
            .child(
                crate::theme::Button::new(tr("重试"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .disabled(!s.ready || s.busy)
                    .on_press(|s: &mut State| {
                        s.error = None;
                        s.dispatch(Action::ReadPanel(s.providers_page()));
                    })
                    .build(k)
                    .key("providers-retry"),
            );
    };
    let job = |provider: &Value| cli_job(s, provider["id"].as_str().unwrap_or_default());
    let primary = s.providers_computer.is_none();
    let api_editable = can_edit_api(s);
    let presets = data["presets"].as_array();
    let vendors = api_editable.then(|| data["vendors"].as_array()).flatten();
    // The company's shared catalogue offers presets. Its desktops can also have their own APIs.
    let isolated = isolated_primary(s);
    let custom_vendors =
        api_editable && !isolated && (!primary || crate::capabilities::node_custom_vendors(s));
    let clis = providers.as_slice();
    let cli_detail = |provider: &Value| {
        let console = provider["team_console"] == true;
        // `opencode-console` remains CLI-gated for initial setup (matching `server/src/providers.rs`);
        // server `api-bridge` only provides a runtime fallback if the binary disappears post-setup.
        let preset = presets
            .filter(|_| console && provider["installed"] == true && provider["enabled"] == true)
            .and_then(|presets| presets.iter().find(|p| p["id"] == vendor::OPENCODE_CONSOLE));
        let saved = preset.and_then(|p| vendors?.iter().find(|v| v["id"] == p["id"]));
        cli_row(s, k, provider, job(provider), !mobile)
            .children(preset.map(|p| vendor::row(s, k, saved, Some(p), providers, true, !mobile)))
    };
    let local_presets = allows_local_presets(s);
    // The presets, saved or not, then the saved custom ones: (saved, preset).
    let mut apis: Vec<(Option<&Value>, Option<&Value>)> = presets
        .into_iter()
        .flatten()
        .filter(|preset| {
            preset["id"] != vendor::OPENCODE_CONSOLE
                && (local_presets || !vendor::is_key_optional_vendor(preset))
        })
        .map(|preset| {
            let saved = vendors.and_then(|items| items.iter().find(|v| v["id"] == preset["id"]));
            (saved, Some(preset))
        })
        .collect();
    if custom_vendors {
        apis.extend(
            vendors
                .into_iter()
                .flatten()
                .filter(|v| {
                    (local_presets || !vendor::is_key_optional_vendor(v))
                        && !presets.is_some_and(|items| items.iter().any(|p| p["id"] == v["id"]))
                })
                .map(|saved| (Some(saved), None)),
        );
    }
    fn api_id<'a>((saved, preset): &(Option<&'a Value>, Option<&'a Value>)) -> &'a str {
        preset
            .or(*saved)
            .and_then(|v| v["id"].as_str())
            .unwrap_or("")
    }
    let open = opened(s);
    // The list is the three most used, what is set up on this computer, and the one being set
    // up; the rest wait behind the heading's plus (`add_menu`).
    let listed = |entry: &(Option<&Value>, Option<&Value>)| {
        entry.0.is_some() || api_id(entry) == open || PINNED.contains(&api_id(entry))
    };
    let unlisted = apis.iter().filter(|entry| !listed(entry)).count();
    apis.retain(listed);
    apis.sort_by_key(|(saved, _)| saved.is_none());
    let adding = custom_vendors && open == "new";
    let cli = clis.iter().find(|p| p["id"] == open);
    let api = apis.iter().find(|entry| api_id(entry) == open);
    // Drill-down detail (BoltAI / macOS System Settings style): clicking any provider opens a
    // clean, full-width configuration page with `<` in the header bar to return to the list.
    if let Some(provider) = cli {
        return cli_detail(provider).instant_changes();
    }
    if let Some((saved, preset)) = api {
        return vendor::row(s, k, *saved, *preset, providers, false, !mobile).instant_changes();
    }
    if adding {
        return vendor::row(s, k, None, None, providers, false, !mobile).instant_changes();
    }
    let mut sections = col().key("providers-list").w_full().gap(18.0);
    if !clis.is_empty() {
        let mut ordered: Vec<_> = clis.iter().collect();
        ordered.sort_by_key(|p| {
            let installed = p["installed"] == true;
            let configured = p["signed_in"] == true || p["account"].is_string();
            (!installed, !configured)
        });
        let mut cli_rows = Vec::with_capacity(ordered.len());
        for provider in ordered {
            let id = provider["id"].as_str().unwrap_or("");
            let current_job = job(provider);
            let failed = cli_job_failed(provider, current_job);
            let is_default = default_provider(s) == Some(id);
            let subtitle = cli_status(provider, current_job);
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let subtitle = if supports_edge_limits(s, id)
                && s.usage_edge_hidden.iter().any(|entry| entry == id)
            {
                format!("{subtitle} · {}", tr("侧边栏已隐藏"))
            } else {
                subtitle
            };
            let console = (provider["team_console"] == true)
                .then(|| {
                    vendors?
                        .iter()
                        .find(|v| v["id"] == vendor::OPENCODE_CONSOLE)
                })
                .flatten();
            let badge = if is_default {
                Some(default_badge(k))
            } else {
                console.and_then(|v| team_badge(s, k, v))
            };
            let models = console.unwrap_or(provider);
            let count = (provider["installed"] == true
                && choices::listed_models(models).next().is_some())
            .then(|| choices::summary(s, models));
            cli_rows.push(list_row(
                k,
                format!("provider-toggle-{id}"),
                id,
                provider["name"].as_str().unwrap_or(id),
                badge,
                &subtitle,
                failed,
                count.map(|count| {
                    text(count)
                        .font(crate::theme::font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                }),
            ));
        }
        sections = sections.child(
            col()
                .w_full()
                .gap(6.0)
                .child(section_heading(k, "CLI · 订阅登录", refresh_key(s, k)))
                .child(group(k, cli_rows)),
        );
    }
    if !apis.is_empty() || unlisted > 0 || custom_vendors {
        let add = (unlisted > 0 || custom_vendors).then(|| {
            crate::view::icon_key::icon_key(
                format!("{ADD}-trigger"),
                tr("添加"),
                &crate::view::icons::PLUS,
                HEADING_KEY,
                k,
                crate::view::icon_key::Look::default(),
                |s: &mut State| crate::view::toggle_select(s, ADD),
            )
            .help(tr("添加"))
        });
        let mut api_rows = Vec::with_capacity(apis.len());
        for entry_of in &apis {
            let (saved, preset) = *entry_of;
            let id = api_id(entry_of).to_owned();
            let failed = saved
                .and_then(|v| v["error"].as_str())
                .is_some_and(|e| !e.is_empty());
            let stale = !failed && saved.is_some_and(|v| v["stale"] == true);
            let name = tr(preset
                .or(saved)
                .and_then(|v| v["name"].as_str())
                .unwrap_or(&id));
            let subtitle = if let Some(error) = saved.and_then(vendor::error) {
                error
            } else if stale {
                tr(vendor::STALE)
            } else if let Some(v) = saved {
                choices::summary(s, v)
            } else {
                tr("未配置")
            };
            api_rows.push(list_row(
                k,
                format!("vendor-toggle-{id}"),
                &id,
                &name,
                saved.and_then(|v| team_badge(s, k, v)),
                &subtitle,
                failed,
                stale.then(|| {
                    rune::icon(&crate::view::icons::CIRCLE_ALERT, 13.0)
                        .color(k.c.warning.fg)
                        .role("status")
                        .label(tr(vendor::STALE))
                        .key(format!("vendor-stale-mark-{id}"))
                }),
            ));
        }
        let mut api_section =
            col()
                .w_full()
                .gap(6.0)
                .child(section_heading(k, "API · 密钥直连", add));
        if !api_rows.is_empty() {
            api_section = api_section.child(group(k, api_rows));
        }
        sections = sections.child(api_section);
    }
    sections
}

/// Default provider: which signed-in CLI a new Bot runs on, the primary's own (Primary server).
/// None on another computer's page, and where the server names none.
fn default_provider(s: &State) -> Option<&str> {
    if s.providers_computer.is_some() {
        return None;
    }
    s.providers_data()["default_provider"].as_str()
}

/// Whether new Bots could run on this CLI: installed, signed in, and open to Bots here.
fn can_be_default(provider: &Value) -> bool {
    provider["installed"] == true
        && provider["enabled"] == true
        && provider["signed_in"] != false
        && provider["login_unconfirmed"] != true
        && provider["team_console"] != true
        && provider["bots_unavailable"]
            .as_str()
            .is_none_or(str::is_empty)
}

fn default_badge(k: &Kit) -> El {
    crate::view::badge::badge(tr("默认"), crate::view::badge::Tone::Iris, k)
}

pub(super) fn section_heading(k: &Kit, title: &str, action: Option<El>) -> El {
    super::heading_with(k, title, action)
}

/// Only shared API catalogues have a team revision. CLI preferences and node-local
/// API preferences remain local even when an administrator is signed in.
fn shared_vendor(s: &State, p: &Value) -> bool {
    s.providers_computer.is_none() && s.team().is_some() && p.get("team_revision").is_some()
}

fn team_badge(s: &State, k: &Kit, p: &Value) -> Option<El> {
    (shared_vendor(s, p) && s.providers_data()["default_model"]["vendor"] == p["id"])
        .then(|| crate::view::badge::badge(tr("团队默认"), crate::view::badge::Tone::Iris, k))
}

/// A CLI can offer models without having an account. Use one status on both surfaces.
fn cli_status(provider: &Value, job: Option<&Value>) -> String {
    let id = provider["id"].as_str().unwrap_or("");
    match job.and_then(|j| j["stage"].as_str()).unwrap_or("") {
        "installing" => return tr("正在安装…"),
        "upgrading" => return tr("正在升级…"),
        "signing_in" if job.is_some_and(|j| j["confirming"] == true) => {
            return tr("已提交，等 CLI 确认…");
        }
        "signing_in" => return tr("等你登录"),
        "failed" if cli_job_failed(provider, job) && !opencode_check_failed(provider, job) => {
            return job
                .and_then(|j| j["error"].as_str())
                .filter(|e| !e.is_empty())
                .map(genmubot_client_core::i18n::t_server)
                .unwrap_or_else(|| tr("出错了"));
        }
        _ => {}
    }
    if provider["installed"] == false {
        return tr("未安装");
    }
    if provider["login_unconfirmed"] == true {
        return tr("登录未完成");
    }
    let account = provider["account"].as_str().filter(|a| !a.is_empty());
    if provider["signed_in"] == true {
        return match account {
            Some(account) => format!("{} · {account}", tr("已登录")),
            None if id == "opencode" && provider["team_console"] != true => tr("免费模型可用"),
            None if id == "antigravity" => tr("可用"),
            None => tr("已登录"),
        };
    }
    if id == "opencode"
        && let Some(account) = account
    {
        return format!("{} · {account}", tr("已安装"));
    }
    if provider["signed_in"] == false {
        tr("未登录")
    } else {
        tr("已安装")
    }
}

const ADD: &str = "vendor-add";
pub(super) const MORE: &str = "provider-more";
/// The vendors most people use: in the list from the start, key or no key.
const PINNED: [&str; 3] = ["anthropic", "openai", "deepseek"];

pub(super) fn more_trigger(k: &Kit) -> El {
    crate::view::icon_key::icon_key(
        format!("{MORE}-trigger"),
        tr("更多操作"),
        &crate::view::icons::DOTS,
        28.0,
        k,
        crate::view::icon_key::Look::default(),
        |s: &mut State| crate::view::toggle_select(s, MORE),
    )
    .help(tr("更多操作"))
}

fn more_menu(s: &State, k: &Kit) -> Option<[El; 2]> {
    if !crate::view::select_open(s, MORE) {
        return None;
    }
    let open = opened(s);
    if open.is_empty() {
        return None;
    }
    let data = s.providers_data();
    let mut list = crate::view::menu::Menu::new(320.0);
    let mut has_items = false;

    if let Some(provider) = data["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == open)
    {
        let id = provider["id"].as_str().unwrap_or("").to_owned();
        let CliManagement {
            can_logout,
            can_uninstall,
            failed_output,
            ..
        } = cli_management(s, provider, cli_job(s, &id));

        if failed_output.is_some() {
            let output_key = format!("provider-output-{id}");
            list = list.item(
                format!("provider-output-toggle-{id}"),
                tr("查看输出"),
                move |s: &mut State| {
                    close_more_menu(s);
                    if s.edits.remove(&output_key).is_none() {
                        s.edits.insert(output_key.clone(), TextEdit::new("on"));
                    }
                },
            );
            has_items = true;
        }
        if can_logout {
            let flag = format!("provider-confirm-logout-{id}");
            list = list
                .item(
                    format!("provider-logout-{id}"),
                    tr("退出登录"),
                    move |s: &mut State| {
                        close_more_menu(s);
                        cancel_cli_confirm(s);
                        s.edits.insert(flag.clone(), TextEdit::new("on"));
                    },
                )
                .icon(&crate::view::icons::LOG_OUT)
                .disabled(locked(s));
            has_items = true;
        }
        if can_uninstall {
            if has_items {
                list = list.sep();
            }
            let flag = format!("provider-confirm-uninstall-{id}");
            list = list
                .item(
                    format!("provider-uninstall-{id}"),
                    tr("卸载 CLI"),
                    move |s: &mut State| {
                        close_more_menu(s);
                        cancel_cli_confirm(s);
                        s.edits.insert(flag.clone(), TextEdit::new("on"));
                    },
                )
                .icon(&crate::view::icons::TRASH_2)
                .danger()
                .disabled(locked(s));
            has_items = true;
        }
    } else if let Some(saved_vendor) = data["vendors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["id"] == open)
    {
        let id = saved_vendor["id"].as_str().unwrap_or("").to_owned();
        let is_preset = data["presets"]
            .as_array()
            .is_some_and(|items| items.iter().any(|p| p["id"] == open));
        let key_optional = vendor::is_key_optional_vendor(saved_vendor);
        let has_key = saved_vendor["has_key"] == true;
        let unsaved = vendor::pending_changes(s, &id);
        if has_key
            && !key_optional
            && s.providers_computer.is_none()
            && id != vendor::OPENCODE_CONSOLE
            && vendor::has_sync_targets(s)
        {
            let vid = id.clone();
            list = list
                .item(
                    format!("vendor-sync-{id}"),
                    tr("同步到节点"),
                    move |s: &mut State| {
                        close_more_menu(s);
                        vendor::open_sync(s, &vid);
                    },
                )
                .disabled(locked(s) || unsaved);
            has_items = true;
        }
        if let Some(computer) = s
            .providers_computer
            .clone()
            .filter(|_| saved_vendor["stale"] == true)
        {
            let vid = id.clone();
            list = list
                .item(
                    format!("vendor-resync-{id}"),
                    tr("重新同步"),
                    move |s: &mut State| {
                        close_more_menu(s);
                        if locked(s)
                            || vendor::pending_changes(s, &vid)
                            || s.providers_computer.as_ref() != Some(&computer)
                        {
                            return;
                        }
                        s.edits.remove(&format!("vendor-sync-done-{vid}"));
                        s.dispatch(Action::ProviderOperation {
                            id: vid.clone(),
                            operation: "sync-key".into(),
                            body: json!({}),
                            computer: Some(computer.clone()),
                        });
                    },
                )
                .disabled(locked(s) || unsaved);
            has_items = true;
        }
        if has_items && unsaved {
            list = list.detail(tr(vendor::SAVE_FIRST));
        }
        if has_items {
            list = list.sep();
        }
        let flag = format!("vendor-confirm-{id}");
        list = list
            .item(
                format!("vendor-delete-{id}"),
                tr(if is_preset { "移除" } else { "删除" }),
                move |s: &mut State| {
                    close_more_menu(s);
                    s.edits.insert(flag.clone(), TextEdit::new("on"));
                },
            )
            .icon(&crate::view::icons::TRASH_2)
            .danger()
            .disabled(locked(s));
        has_items = true;
    }

    if !has_items {
        return None;
    }
    Some(crate::view::hung_menu(
        s,
        k,
        MORE,
        &tr("更多操作"),
        list,
        164.0,
    ))
}

/// What the API list does not show: the presets with no key saved here, then a custom one.
/// Choosing one opens its card, and saving a key puts it in the list.
fn add_menu(s: &State, k: &Kit) -> Option<[El; 2]> {
    if !crate::view::select_open(s, ADD) {
        return None;
    }
    let data = s.providers_data();
    let (unlisted, custom) = unlisted_vendors(s, data);
    let open = |id: String| {
        move |s: &mut State, tx: &mut rune::Tx| {
            crate::view::toggle_select(s, ADD);
            s.edits.insert("providers-open".into(), TextEdit::new(&id));
            tx.instant();
        }
    };
    let mut list = crate::view::menu::Menu::new(368.0);
    for preset in unlisted {
        let id = preset["id"].as_str().unwrap_or_default();
        let name = tr(preset["name"].as_str().unwrap_or(id));
        list = list
            .item_tx(format!("vendor-add-{id}"), name, open(id.to_owned()))
            .lead(brands::mark(id, k));
    }
    if custom {
        list = list.item_tx("vendor-add-new", tr("自定义"), open("new".into()));
    }
    Some(crate::view::hung_menu(s, k, ADD, &tr("添加"), list, 176.0))
}

/// The presets the API list leaves to its Add menu (none saved here, not the open one), and
/// whether this computer takes a custom vendor too.
fn unlisted_vendors<'a>(s: &State, data: &'a Value) -> (Vec<&'a Value>, bool) {
    let api_editable = can_edit_api(s);
    let vendors = api_editable.then(|| data["vendors"].as_array()).flatten();
    let open = opened(s);
    let local_presets = allows_local_presets(s);
    let unlisted = data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|preset| {
            preset["id"] != vendor::OPENCODE_CONSOLE
                && (local_presets || !vendor::is_key_optional_vendor(preset))
        })
        .filter(|preset| preset["id"] != open)
        .filter(|preset| !preset["id"].as_str().is_some_and(|id| PINNED.contains(&id)))
        .filter(|preset| !vendors.is_some_and(|all| all.iter().any(|v| v["id"] == preset["id"])))
        .collect();
    let custom = api_editable
        && !isolated_primary(s)
        && (s.providers_computer.is_some() || crate::capabilities::node_custom_vendors(s));
    (unlisted, custom)
}

/// Keep the status next to the name instead of at the far edge of a wide pane.
#[allow(clippy::too_many_arguments)]
fn list_row(
    k: &Kit,
    key: String,
    id: &str,
    name: &str,
    badge: Option<El>,
    subtitle: &str,
    failed: bool,
    detail: Option<El>,
) -> El {
    let pid = id.to_owned();
    let title_row = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(name.to_owned())
                .font(crate::theme::font(k, 14.0, 500.0))
                .color(k.c.text_base)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .children(badge);
    let copy = col().grow(1.0).min_w(0.0).gap(2.0).child(title_row).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text(subtitle.to_owned())
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(if failed {
                        crate::theme::danger(k)
                    } else {
                        k.c.text_muted
                    })
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            )
            .children(detail),
    );
    let line = row()
        .key(key)
        .role("button")
        .label(name.to_owned())
        .focusable(true)
        .w_full()
        .min_h(48.0)
        .px(14.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .hover(crate::theme::hover_fill(k))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            close_more_menu(s);
            s.edits.insert("providers-open".into(), TextEdit::new(&pid));
            tx.instant();
        })
        .child(brands::mark_at(id, k, 20.0))
        .child(copy)
        .child(
            rune::icon(&crate::view::icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.text_faint)
                .a11y_hidden(),
        );
    crate::theme::focus_ring(k, line, crate::theme::radius::SM)
}

/// The provider name is already in the navigation header. Give its actions a second
/// line if they would squeeze the status into a few letters.
fn head(
    k: &Kit,
    mark: &str,
    default: Option<El>,
    subtitle: &str,
    failed: bool,
    tail: Vec<El>,
) -> El {
    let status = row()
        .grow(1.0)
        .min_w(116.0)
        .gap(10.0)
        .center_y()
        .child(brands::mark_at(mark, k, 20.0))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(subtitle.to_owned())
                        .role("status")
                        .font(crate::theme::font(k, 13.0, 500.0))
                        .color(if failed {
                            crate::theme::danger(k)
                        } else {
                            k.c.text_base
                        })
                        .wrap_anywhere()
                        .min_w(0.0)
                        .shrink(),
                )
                .children(default),
        );
    row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .justify_end()
        .child(status)
        .children((!tail.is_empty()).then(|| {
            row()
                .gap(8.0)
                .flex_wrap()
                .justify_end()
                .center_y()
                .min_w(0.0)
                .shrink()
                .children(tail)
        }))
}

fn caption(line: &str, k: &Kit) -> El {
    text(tr(line))
        .font(crate::theme::font(k, 12.0, 400.0))
        .color(k.c.text_muted)
}
fn label(line: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(line)
        .font(crate::theme::font(k, 13.0, 400.0))
        .color(k.c.text_base)
        .wrap_anywhere()
}
fn group(k: &Kit, rows: impl IntoIterator<Item = El>) -> El {
    let mut card = crate::theme::card(k);
    for (at, line) in rows.into_iter().enumerate() {
        if at > 0 {
            card = card.child(crate::theme::hairline(k));
        }
        card = card.child(line);
    }
    card
}

fn can_edit_api(s: &State) -> bool {
    s.providers_computer.is_none() || s.providers_data()["node_vendors"] == true
}

fn locked(s: &State) -> bool {
    !s.ready
        || s.busy
        || s.actions.iter().any(|a| {
            let action = if let Action::Scoped { action, .. } = a {
                action.as_ref()
            } else {
                a
            };
            action.is_mutation() || matches!(action, Action::Send { .. })
        })
}

/// A card's key, as a page toolbar's quiet ones: its words at the icon keys' height, no fill.
fn button(s: &State, k: &Kit, key: &str, name: &str, press: impl Fn(&mut State) + 'static) -> El {
    keyed(s, k, key, name, ButtonVariant::Ghost, press)
}

fn danger_button(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(tr(name))
        .control_size(ControlSize::Small)
        .danger_ghost()
        .disabled(locked(s))
        .on_press(press)
        .build(k)
        .key(key)
}

fn primary(s: &State, k: &Kit, key: &str, name: &str, press: impl Fn(&mut State) + 'static) -> El {
    keyed(s, k, key, name, ButtonVariant::Submit, press)
}

fn keyed(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    variant: ButtonVariant,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(tr(name))
        .control_size(ControlSize::Small)
        .variant(variant)
        .disabled(locked(s))
        .on_press(press)
        .build(k)
        .key(key)
}

fn request(s: &mut State, id: &str, operation: &str, body: Value) {
    if locked(s) {
        return;
    }
    if isolated_primary(s) {
        // Only its owner manages this Mac's CLIs; its model choices are its API vendors'.
        let data = s.providers_data();
        let allowed = match operation {
            // Its CLIs' models are its owner's to choose, as on their own providers page.
            "choices" => {
                data["vendors"]
                    .as_array()
                    .is_some_and(|vendors| vendors.iter().any(|vendor| vendor["id"] == id))
                    || data["providers"].as_array().is_some_and(|providers| {
                        providers
                            .iter()
                            .any(|provider| provider["id"] == id && installable(s, provider))
                    })
            }
            "cli-updates" => {
                machine_cli_subscriptions(data)
                    && data["providers"].as_array().is_some_and(|providers| {
                        providers.iter().any(|provider| installable(s, provider))
                    })
            }
            _ => data["providers"].as_array().is_some_and(|providers| {
                providers
                    .iter()
                    .any(|provider| provider["id"] == id && installable(s, provider))
            }),
        };
        if !allowed {
            return;
        }
    }
    s.dispatch(Action::ProviderOperation {
        id: id.to_owned(),
        operation: operation.to_owned(),
        body,
        computer: s.providers_computer.clone(),
    });
}

/// The pending CLI upgrade: what to call it, and whether it can be started now.
pub(in crate::view) fn cli_upgrade(s: &State) -> Option<(String, bool)> {
    upgrade_of(s, &s.boot)
}

/// [`cli_upgrade`] for the CLIs whose jobs and updates `source` lists.
fn upgrade_of(s: &State, source: &Value) -> Option<(String, bool)> {
    // A team's engines are its admins' to upgrade.
    if !s.moves_bots() {
        return None;
    }
    let upgrading = source["cli_jobs"]
        .as_array()
        .is_some_and(|jobs| jobs.iter().any(|job| job["stage"] == "upgrading"));
    let names = source["cli_updates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cli| cli["name"].as_str())
        .collect::<Vec<_>>()
        .join(&tr("、"));
    if s.fixture || (!upgrading && names.is_empty()) {
        return None;
    }
    let title = if upgrading {
        tr("正在升级…")
    } else {
        genmubot_client_core::i18n::t("升级 {0}", &[&names])
    };
    Some((title, !upgrading && !locked(s)))
}

/// This computer's CLIs, whichever computer the providers page is on.
pub(in crate::view) fn start_cli_upgrade(s: &mut State) {
    if !locked(s) {
        s.dispatch(Action::ProviderOperation {
            id: String::new(),
            operation: "cli-updates".into(),
            body: json!({}),
            computer: None,
        });
    }
}

pub(in crate::view) fn cli_upgrade_button(s: &State, k: &Kit) -> Option<El> {
    let (title, ready) = cli_upgrade(s)?;
    Some(
        IconButton::new(&crate::view::icons::DOWNLOAD)
            .help(title)
            .control_size(ControlSize::Large)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(!ready)
            .on_press(start_cli_upgrade)
            .build(k)
            .key("cli-upgrade"),
    )
}

/// On a phone, one provider's page: the header's back key returns to the list.
pub(super) fn back_key(s: &State) -> Option<&'static str> {
    (!opened(s).is_empty()).then_some("providers-back")
}

fn opened(s: &State) -> &str {
    s.edits
        .get("providers-open")
        .map(|e| e.text.as_str())
        .unwrap_or("")
}

pub fn field(s: &State, k: &Kit, key: String, label_text: &str, initial: &str, secure: bool) -> El {
    field_with(s, k, key, label_text, initial, secure, |input| input)
}

pub fn field_with(
    s: &State,
    k: &Kit,
    key: String,
    label_text: &str,
    initial: &str,
    secure: bool,
    configure: impl FnOnce(TextInput) -> TextInput,
) -> El {
    let edit = s
        .edits
        .get(&key)
        .cloned()
        .unwrap_or_else(|| TextEdit::new(initial));
    let edit = if secure { edit.secure() } else { edit };
    let element_key = key.clone();
    let initial = initial.to_owned();
    let input = TextInput::new(&edit)
        .label(tr(label_text))
        .width(None)
        .disabled(locked(s))
        .on_edit(move |s: &mut State| {
            if let Some(provider) = key.strip_prefix("provider-code-") {
                s.provider_code_edited(provider);
            }
            let edit = s
                .edits
                .entry(key.clone())
                .or_insert_with(|| TextEdit::new(&initial));
            edit.set_secure(secure);
            edit
        });
    let focused = edit.focused;
    crate::theme::well(
        k,
        configure(if secure { input.secure() } else { input })
            .plain()
            .build(k),
        focused,
    )
    .key(element_key)
}

fn settings_default(s: &State, button: El) -> El {
    if s.panel.as_deref() == Some("providers") {
        button.default_button()
    } else {
        button
    }
}

fn current(s: &State, key: &str, initial: &str) -> String {
    s.edits
        .get(key)
        .map(|e| e.text.clone())
        .unwrap_or_else(|| initial.into())
}

pub(super) const OPENCODE_KEY: &str = "provider-key-opencode";

fn opencode_key_form(s: &State, k: &Kit) -> El {
    let empty = s
        .edits
        .get(OPENCODE_KEY)
        .is_none_or(|edit| edit.text.trim().is_empty());
    let enabled = !empty && !locked(s);
    let save = |s: &mut State| {
        if locked(s) {
            return;
        }
        let Some(edit) = s.edits.remove(OPENCODE_KEY) else {
            return;
        };
        let key = edit.text.trim();
        if !key.is_empty() {
            request(s, "opencode", "login-key", json!({ "key": key }));
        }
    };
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .child(
            field_with(
                s,
                k,
                OPENCODE_KEY.into(),
                "OpenCode Console API 密钥",
                "",
                true,
                |input| {
                    input
                        .placeholder(tr("OpenCode Console API 密钥"))
                        .on_submit(on_submit(enabled, save))
                },
            )
            .grow(1.0),
        )
        .child(button(
            s,
            k,
            "provider-key-cancel-opencode",
            "取消",
            |s| {
                s.edits.remove(OPENCODE_KEY);
            },
        ))
        .child(settings_default(
            s,
            primary(s, k, "provider-key-save-opencode", "保存", save).disabled(!enabled),
        ))
}

fn cli_job<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    s.cli_source()["cli_jobs"]
        .as_array()?
        .iter()
        .find(|job| job["provider"] == id)
}

fn installable(s: &State, provider: &Value) -> bool {
    provider["installable"]
        .as_bool()
        .unwrap_or_else(|| !isolated_primary(s))
}

fn requires_confirmed_login(id: &str) -> bool {
    matches!(id, "codex" | "claude" | "cursor" | "antigravity")
}

fn cli_job_failed(provider: &Value, job: Option<&Value>) -> bool {
    job.is_some_and(|job| {
        job["stage"] == "failed"
            && !(job["sign_in_failed"] == true
                && provider["signed_in"] == true
                && provider["id"]
                    .as_str()
                    .is_some_and(|id| matches!(id, "codex" | "claude" | "cursor")))
    })
}

/// OpenCode can report a failed free-model check alongside a working Console account.
fn opencode_check_failed(provider: &Value, job: Option<&Value>) -> bool {
    provider["id"] == "opencode"
        && provider["installed"] == true
        && provider["team_console"] != true
        && job.is_some_and(|job| job["stage"] == "failed" && job["error"].is_string())
}

/// Keep the detail row, overflow menu and any pending confirmation on the same snapshot.
struct CliManagement<'a> {
    can_configure: bool,
    active: bool,
    can_logout: bool,
    can_uninstall: bool,
    uninstall_reason: Option<&'a str>,
    failed_output: Option<&'a str>,
}

fn cli_management<'a>(s: &State, provider: &'a Value, job: Option<&'a Value>) -> CliManagement<'a> {
    let console = provider["team_console"] == true;
    let can_configure = !console && (!isolated_primary(s) || installable(s, provider));
    let active = matches!(
        job.and_then(|j| j["stage"].as_str()),
        Some("installing" | "signing_in" | "upgrading")
    );
    let ready = provider["installed"] == true && !active;
    let signed_in = if provider["id"] == "opencode" {
        !provider["account"].is_null()
    } else {
        provider["signed_in"]
            .as_bool()
            .unwrap_or_else(|| provider["account"].is_string())
    };
    let manages_install = ready
        && (can_configure
            || (console
                && s.team().is_some_and(|team| team["admin"] == true)
                && s.providers_computer.is_none()));
    let uninstall_reason = provider["uninstall_reason"]
        .as_str()
        .filter(|text| manages_install && !text.is_empty());
    CliManagement {
        can_configure,
        active,
        can_logout: can_configure && ready && signed_in,
        can_uninstall: manages_install && uninstall_reason.is_none(),
        uninstall_reason,
        failed_output: job
            .and_then(|j| j["output"].as_str())
            .filter(|text| !text.is_empty() && cli_job_failed(provider, job)),
    }
}

fn cli_row(s: &State, k: &Kit, provider: &Value, job: Option<&Value>, wide: bool) -> El {
    let id = provider["id"].as_str().unwrap_or("");
    // Whether Bots may run it (`enabled`) is the model menu's to say, not this page's.
    let usable = provider["installed"] == true;
    let CliManagement {
        can_configure,
        active,
        can_logout,
        can_uninstall,
        uninstall_reason,
        failed_output,
    } = cli_management(s, provider, job);
    let stage = job.and_then(|job| job["stage"].as_str()).unwrap_or("");
    let opencode = id == "opencode";
    let needs_key = opencode && provider["account"].is_null();
    let key_open =
        can_configure && needs_key && usable && !active && s.edits.contains_key(OPENCODE_KEY);
    let free_check_failed = opencode_check_failed(provider, job);
    let failed = cli_job_failed(provider, job);
    let subtitle = cli_status(provider, job);
    let mut actions = Vec::new();
    let target = id.to_owned();
    if active {
        if stage != "upgrading" && (can_configure || installable(s, provider)) {
            actions.push(button(
                s,
                k,
                &format!("provider-cancel-{id}"),
                "取消",
                move |s| request(s, &target, "cancel", json!({})),
            ));
        }
    } else if provider["installed"] == false && installable(s, provider) {
        actions.push(primary(
            s,
            k,
            &format!("provider-install-{id}"),
            "安装",
            move |s| request(s, &target, "install", json!({})),
        ));
    } else if can_configure && usable && opencode {
        if !key_open {
            if s.boot["platform"] == "windows" && provider["signed_in"] == false {
                actions.push(button(
                    s,
                    k,
                    "provider-check-opencode",
                    "检查免费模型",
                    |s| request(s, "opencode", "login", json!({})),
                ));
            }
            if needs_key {
                actions.push(primary(
                    s,
                    k,
                    "provider-login-opencode",
                    "登录 Console",
                    |s| {
                        s.edits
                            .insert(OPENCODE_KEY.into(), TextEdit::new("").secure());
                    },
                ));
            }
        }
    } else if can_configure
        && usable
        && (provider["signed_in"] == false
            || (provider["signed_in"].is_null() && requires_confirmed_login(id))
            || (id == "antigravity"
                && failed
                && job.is_some_and(|job| job["sign_in_failed"] == true)))
    {
        actions.push(primary(
            s,
            k,
            &format!("provider-login-{id}"),
            if provider["login_unconfirmed"] == true {
                "重新登录"
            } else {
                "登录"
            },
            move |s| request(s, &target, "login", json!({})),
        ));
    }
    // The default a new Bot runs on is chosen here, on the CLI itself.
    let default = default_provider(s);
    let is_default = default == Some(id);
    if default.is_some() && !is_default && !active && can_be_default(provider) {
        let target = id.to_owned();
        actions.push(button(
            s,
            k,
            &format!("provider-default-{id}"),
            "设为默认",
            move |s| request(s, &target, "default", json!({})),
        ));
    }
    if failed_output.is_some() || can_logout || can_uninstall {
        actions.push(more_trigger(k));
    }
    let reason = provider["unavailable_reason"]
        .as_str()
        .filter(|reason| !reason.is_empty())
        .or(uninstall_reason);
    let mut hero_rows = vec![head(
        k,
        id,
        is_default.then(|| default_badge(k)),
        &subtitle,
        failed && !free_check_failed,
        actions,
    )];
    if let Some(reason) = reason {
        hero_rows.push(
            col().w_full().px(16.0).py(10.0).child(
                label(genmubot_client_core::i18n::t_server(reason), k)
                    .w_full()
                    .key("provider-machine-unavailable"),
            ),
        );
    }
    if free_check_failed && let Some(error) = job.and_then(|job| job["error"].as_str()) {
        hero_rows.push(
            col()
                .w_full()
                .px(16.0)
                .py(10.0)
                .child(label(genmubot_client_core::i18n::t_server(error), k).w_full()),
        );
    }
    if key_open {
        hero_rows.push(opencode_key_form(s, k));
    }
    if can_configure
        && stage == "signing_in"
        && let Some(job) = job
        && job["confirming"] != true
    {
        hero_rows.push(sign_in(s, k, id, job));
    }
    if let Some(output) = failed_output
        && s.edits.contains_key(&format!("provider-output-{id}"))
    {
        hero_rows.push(col().w_full().px(16.0).py(12.0).child(label(output, k)));
    }
    let choosing = can_configure && usable;
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "windows")),
        allow(unused_mut)
    )]
    let mut content = col().w_full().gap(16.0).child(group(k, hero_rows));
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if usable && supports_edge_limits(s, id) {
        content = content.child(edge_usage_section(s, k, id));
    }
    let choices = choosing
        .then(|| choices::choices(s, k, provider, false, false, wide))
        .filter(|rows| !rows.is_empty());
    content.children(choices.map(|rows| {
        col()
            .w_full()
            .gap(6.0)
            .child(section_heading(k, "模型", None))
            .child(group(k, rows))
    }))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn edge_limits_board(s: &State) -> Option<&Value> {
    if let Some(computer) = &s.providers_computer {
        let path = format!("{}?computer={computer}", crate::model::USAGE_LIMITS);
        s.panel_cache.get(&path)
    } else {
        s.panel_cache.get(crate::model::USAGE_LIMITS)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn supports_edge_limits(s: &State, id: &str) -> bool {
    matches!(id, "claude" | "codex" | "antigravity")
        || edge_limits_board(s)
            .is_some_and(|board| !crate::desktop::edge::provider_ring_choices(board, id).is_empty())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn edge_usage_section(s: &State, k: &Kit, id: &str) -> El {
    let rings = edge_limits_board(s)
        .map(|board| crate::desktop::edge::provider_ring_choices(board, id))
        .unwrap_or_default();
    let ring_keys: Vec<String> = rings.iter().map(|(key, ..)| key.clone()).collect();
    let shown = s.edge_provider_shown(id, &ring_keys);
    let pid = id.to_owned();
    let enable_edge = (!s.usage_edge).then(|| {
        crate::theme::Button::new(tr("开启侧边用量栏"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.usage_edge = true)
            .build(k)
            .key("provider-edge-enable-global")
    });
    let master_copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(label(tr("在侧边用量栏显示"), k))
        .children((!s.usage_edge).then(|| caption("全局侧边用量栏当前已关闭", k)));
    let master_row = row()
        .w_full()
        .min_h(44.0)
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(master_copy)
        .child(super::general::switch(
            k,
            &format!("provider-edge-toggle-{id}"),
            "在侧边用量栏显示",
            shown,
            false,
            move |s: &mut State| {
                s.set_edge_provider_visible(&pid, !shown);
            },
        ));
    let mut rows = vec![master_row];
    if shown {
        for (ring_key, display_label, left, color) in &rings {
            let checked = s.edge_ring_visible(id, ring_key);
            let pid = id.to_owned();
            let rk = ring_key.clone();
            let all_keys = ring_keys.clone();
            let dot_color = crate::theme::parse(color).unwrap_or(k.c.bg_accent);
            let remaining = genmubot_client_core::i18n::t("剩 {0}%", &[&left.to_string()]);
            rows.push(
                row()
                    .w_full()
                    .min_h(36.0)
                    .pl(28.0)
                    .pr(16.0)
                    .py(7.0)
                    .gap(10.0)
                    .center_y()
                    .child(
                        el().size(7.0, 7.0)
                            .min_w(7.0)
                            .radius(crate::theme::radius::PILL)
                            .fill(dot_color)
                            .a11y_hidden(),
                    )
                    .child(label(display_label.clone(), k).grow(1.0).min_w(0.0))
                    .child(
                        text(remaining)
                            .font(crate::theme::tnum(crate::theme::font(k, 12.0, 400.0)))
                            .color(k.c.text_muted),
                    )
                    .child(super::general::switch(
                        k,
                        &format!("provider-edge-ring-{ring_key}"),
                        display_label,
                        checked,
                        false,
                        move |s: &mut State| {
                            s.set_edge_ring_visible(&pid, &rk, &all_keys, !checked);
                        },
                    )),
            );
        }
    }
    col()
        .w_full()
        .gap(6.0)
        .child(section_heading(k, "侧边用量栏", enable_edge))
        .child(group(k, rows))
}

fn cancel_cli_confirm(s: &mut State) {
    s.edits.retain(|key, _| {
        !key.starts_with("provider-confirm-logout-")
            && !key.starts_with("provider-confirm-uninstall-")
    });
}

fn cli_confirmations(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let data = s.providers_data();
    let Some(providers) = data["providers"].as_array() else {
        return Vec::new();
    };
    let found = providers.iter().find_map(|provider| {
        let id = provider["id"].as_str()?;
        let actions = cli_management(s, provider, cli_job(s, id));
        if actions.can_logout
            && s.edits
                .contains_key(&format!("provider-confirm-logout-{id}"))
        {
            Some((provider, "logout"))
        } else if actions.can_uninstall
            && s.edits
                .contains_key(&format!("provider-confirm-uninstall-{id}"))
        {
            Some((provider, "uninstall"))
        } else {
            None
        }
    });
    let Some((provider, operation)) = found else {
        return Vec::new();
    };
    let id = provider["id"].as_str().unwrap_or("").to_owned();
    let name = provider["name"].as_str().unwrap_or(&id);
    let uninstall = operation == "uninstall";
    let title = if uninstall {
        format!("{} {name}", tr("卸载"))
    } else {
        format!("{} {name}", tr("退出登录"))
    };
    let details = tr(if uninstall {
        "只卸载所选电脑上当前使用的这份 CLI。保留登录状态和其他安装。"
    } else {
        "退出所选电脑上的 CLI 会影响共用这次登录的 Bot 和终端。可随时重新登录。"
    });
    let confirm_word = tr(if uninstall {
        "卸载 CLI"
    } else {
        "退出登录"
    });
    let computer = s.providers_computer.clone();
    let dialog = crate::view::confirm_dialog::Confirm {
        title: &title,
        body: crate::view::confirm_dialog::consequence(k, details.clone()),
        confirm: &confirm_word,
        danger: uninstall,
        busy: false,
        blocked: locked(s),
        cancel_key: if uninstall {
            "provider-uninstall-cancel"
        } else {
            "provider-logout-cancel"
        },
        confirm_key: if uninstall {
            "provider-uninstall-confirm"
        } else {
            "provider-logout-confirm"
        },
    }
    .build(s, k, cancel_cli_confirm, move |s| {
        if !locked(s) && s.providers_computer == computer {
            request(s, &id, operation, json!({}));
            cancel_cli_confirm(s);
        }
    });
    let width = 400.0_f32.min(view[0] - 40.0);
    let height = crate::view::confirm_dialog::height(s, k, &title, &details, width);
    vec![
        super::stacked(s, k, dialog, height, view, cancel_cli_confirm).key(if uninstall {
            "provider-uninstall-confirmation"
        } else {
            "provider-logout-confirmation"
        }),
    ]
}

fn sign_in(s: &State, k: &Kit, id: &str, job: &Value) -> El {
    let mut content = col().w_full().px(16.0).py(12.0).gap(10.0);
    let Some(url) = job["url"].as_str().filter(|v| !v.is_empty()) else {
        return content.child(note("等 CLI 给出登录链接…", k));
    };
    let url = url.to_owned();
    let job_id = job["id"].as_str().unwrap_or("").to_owned();
    let url_job = job_id.clone();
    let provider = id.to_owned();
    content = content.child(button(
        s,
        k,
        &format!("provider-login-url-{id}"),
        "打开登录页",
        move |s| {
            if active_login(s, &provider, &url_job).is_some_and(|job| job["url"] == url) {
                s.dispatch(Action::OpenUrl(url.clone()));
            }
        },
    ));
    if let Some(code) = job["code"].as_str().filter(|v| !v.is_empty()) {
        let copy = code.to_owned();
        let copy_job = job_id.clone();
        let provider = id.to_owned();
        let copy_key = format!("provider-login-code-{id}");
        content = content.child(caption("在登录页输入这个码：", k)).child(
            crate::view::copy_field::copy_field(s, k, &copy_key, "登录码", code).on_press(
                move |s: &mut State, tx: &mut rune::Tx| {
                    if active_login(s, &provider, &copy_job).is_some_and(|job| job["code"] == copy)
                    {
                        tx.copy(copy.clone());
                        s.mark_copied(&copy_key);
                        tx.wake_after(std::time::Duration::from_secs(2));
                    }
                },
            ),
        );
    }
    if job["takes_code"] == true {
        let key = format!("provider-code-{id}");
        let code = current(s, &key, "");
        let key_copy = key.clone();
        let pid = id.to_owned();
        let code_job = job_id.clone();
        let enabled = !locked(s)
            && !code.trim().is_empty()
            && code.len() <= 2048
            && !code.chars().any(char::is_control);
        let submit = move |s: &mut State| {
            let code = current(s, &key_copy, "").trim().to_owned();
            if !code.is_empty()
                && code.len() <= 2048
                && !code.chars().any(char::is_control)
                && active_login(s, &pid, &code_job).is_some_and(|job| job["takes_code"] == true)
                && !locked(s)
                && s.provider_code_submitted(&pid, &code_job)
            {
                request(s, &pid, "code", json!({"code":code,"job":code_job}));
            }
        };
        content = content
            .child(field_with(s, k, key, "授权码", "", true, |input| {
                input.on_submit(on_submit(enabled, submit.clone()))
            }))
            .child(settings_default(
                s,
                primary(
                    s,
                    k,
                    &format!("provider-code-submit-{id}"),
                    "提交授权码",
                    submit,
                )
                .disabled(!enabled),
            ));
    }
    if let Some(answer) = s.provider_code_feedback(id, &job_id) {
        content = content.child(label(answer, k));
    }
    content
}

fn active_login<'a>(s: &'a State, provider: &str, id: &str) -> Option<&'a Value> {
    if id.is_empty() || !s.ready {
        return None;
    }
    s.cli_source()["cli_jobs"]
        .as_array()?
        .iter()
        .find(|job| job["provider"] == provider && job["id"] == id && job["stage"] == "signing_in")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_turn_does_not_offer_an_unconfirmed_cli_as_the_default() {
        let row = json!({"id": "antigravity", "installed": true, "enabled": true, "signed_in": null, "login_unconfirmed": true});
        assert!(!can_be_default(&row));
        assert_eq!(cli_status(&row, None), tr("登录未完成"));
    }

    #[test]
    fn isolated_primary_cli_choices_require_installable_provider() {
        let mut s = State {
            ready: true,
            fixture: true,
            providers_computer: Some("studio".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers?computer=studio".into(),
            json!({
                "isolated_primary": true,
                "machine_cli_subscriptions": true,
                "node_vendors": true,
                "providers": [
                    {"id": "codex", "installed": true, "enabled": true, "signed_in": true, "installable": false},
                    {"id": "claude", "installed": true, "enabled": true, "signed_in": true, "installable": true}
                ],
                "vendors": [
                    {"id": "openai", "name": "OpenAI", "engine": "codex", "has_key": true, "models": []}
                ]
            }),
        );

        // Non-installable CLI cannot dispatch choices even when machine_cli_subscriptions is true.
        request(&mut s, "codex", "choices", json!({"preferred": "m1"}));
        assert!(s.actions.is_empty());

        // Installable CLI and configured API vendors can dispatch choices.
        request(&mut s, "claude", "choices", json!({"preferred": "sonnet"}));
        assert!(matches!(
            s.actions.last(),
            Some(Action::ProviderOperation { id, operation, computer: Some(computer), .. })
                if id == "claude" && operation == "choices" && computer == "studio"
        ));
        s.actions.clear();

        request(&mut s, "openai", "choices", json!({"preferred": "gpt-5"}));
        assert!(matches!(
            s.actions.last(),
            Some(Action::ProviderOperation { id, operation, computer: Some(computer), .. })
                if id == "openai" && operation == "choices" && computer == "studio"
        ));

        // When no provider is installable (non-owner admin view), cli-updates is also blocked.
        s.actions.clear();
        s.panel_cache.get_mut("/providers?computer=studio").unwrap()["providers"][1]["installable"] =
            false.into();
        request(&mut s, "", "cli-updates", json!({}));
        assert!(s.actions.is_empty());
    }

    fn render_providers(s: State) -> rune::Runtime<State> {
        render_providers_at(s, (1180.0, 900.0))
    }

    fn render_providers_at(s: State, size: (f32, f32)) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(
            s,
            |s: &State, _: &mut rune::Cx<State>| providers(s, &crate::theme::kit(false), false),
            size,
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn update_providers(rt: &mut rune::Runtime<State>, f: impl FnOnce(&mut State)) {
        rt.update(|s, _| f(s));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn has_text(rt: &rune::Runtime<State>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| !el.exiting && el.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    #[test]
    fn cards_carry_no_guidance_lines_and_zero_cli_vendors_never_ask_to_install_a_cli() {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [
                    {"id": "claude", "name": "Claude Code", "installed": false, "enabled": true, "signed_in": false, "models": []},
                    {"id": "codex", "name": "Codex", "installed": false, "enabled": true, "signed_in": false, "models": []},
                    {"id": "opencode", "name": "OpenCode", "installed": false, "enabled": true, "signed_in": false, "models": []}
                ],
                "presets": [
                    {"id": "deepseek", "name": "DeepSeek", "engine": "claude"},
                    {"id": "openai", "name": "OpenAI", "engine": "codex"},
                    {"id": "opencode-custom", "name": "OpenCode Custom", "engine": "opencode"}
                ],
                "vendors": []
            }),
        );

        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));
        let mut rt = render_providers(s);
        assert!(rt.find("provider-install-claude").is_some());
        assert!(!has_text(&rt, "API Key") && !has_text(&rt, "安装后"));

        for id in ["deepseek", "openai"] {
            update_providers(&mut rt, |s| {
                s.edits.insert("providers-open".into(), TextEdit::new(id));
            });
            assert!(!has_text(&rt, "需要先安装"), "{id} must not require CLI");
        }

        // Non-direct engine (custom opencode vendor) still requires installing OpenCode CLI.
        update_providers(&mut rt, |s| {
            s.edits
                .insert("providers-open".into(), TextEdit::new("opencode-custom"));
        });
        assert!(has_text(&rt, "需要先安装 OpenCode"));

        // Zero external CLI entries at all (`providers: []`): DeepSeek still asks for no CLI.
        update_providers(&mut rt, |s| {
            s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([]);
            s.edits
                .insert("providers-open".into(), TextEdit::new("deepseek"));
        });
        assert!(!has_text(&rt, "需要先安装"));

        // Nor once Claude Code CLI is installed.
        update_providers(&mut rt, |s| {
            s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
                {"id": "claude", "name": "Claude Code", "installed": true, "enabled": true, "signed_in": true, "models": []}
            ]);
        });
        assert!(!has_text(&rt, "需要先安装"));
    }

    #[test]
    fn google_and_vertex_zero_cli_cards_render_and_save() {
        use rune::{Env, Runtime};

        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.boot["platform"] = json!("windows");
        s.boot["team"] = json!({"admin": true});
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [
                    {
                        "id": "antigravity",
                        "name": "Antigravity",
                        "installed": false,
                        "enabled": false,
                        "installable": true,
                        "signed_in": false,
                        "models": []
                    }
                ],
                "presets": [
                    {
                        "id": "google",
                        "name": "Google",
                        "engine": "gemini",
                        "keys_page": "https://aistudio.google.com/apikey"
                    },
                    {
                        "id": "vertex",
                        "name": "Google Vertex AI",
                        "engine": "gemini",
                        "keys_page": "https://console.cloud.google.com/vertex-ai"
                    }
                ],
                "vendors": []
            }),
        );
        s.edits
            .insert("providers-open".into(), TextEdit::new("antigravity"));

        let mut rt = Runtime::new(
            s,
            |s, _| providers(s, &crate::theme::kit(false), false),
            (920.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let texts = |rt: &Runtime<State>| -> Vec<String> {
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.text)
                .collect()
        };

        // Google AI Studio card renders with zero external CLIs installed and no install prompt.
        rt.update(|s, _| {
            s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([]);
            s.edits
                .insert("providers-open".into(), TextEdit::new("google"));
        });
        rt.frame(0.0);
        assert!(rt.find("vendor-key-google").is_some());
        let google_texts = texts(&rt);
        assert!(
            !google_texts.iter().any(|t| t.contains(&tr("需要先安装"))),
            "{google_texts:?}"
        );

        // Google Vertex AI card renders with zero CLIs, accepts multiline Service Account JSON
        //    (masked & preserved verbatim), and dispatches SaveVendor.
        rt.update(|s, _| {
            s.edits
                .insert("providers-open".into(), TextEdit::new("vertex"));
        });
        rt.frame(0.0);
        assert!(rt.find("vendor-key-vertex").is_some());
        let vertex_texts = texts(&rt);
        assert!(
            !vertex_texts.iter().any(|t| t.contains(&tr("需要先安装"))),
            "{vertex_texts:?}"
        );

        let sa_json = "{\n  \"type\": \"service_account\",\n  \"project_id\": \"demo-proj\",\n  \"private_key\": \"-----BEGIN PRIVATE KEY-----\\nABC\\n-----END PRIVATE KEY-----\\n\"\n}";
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt
            .find("vendor-key-vertex/scroll/input")
            .expect("vertex multiline key input");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.state.edit("vendor-key-vertex").focused,
            "vertex input should be focused after click at ({x}, {y}); elements: {:?}",
            rt.elements()
                .into_iter()
                .filter(|e| e.path.contains("vendor-key-vertex"))
                .map(|e| (e.path, e.rect, e.visible))
                .collect::<Vec<_>>()
        );
        rt.paste(sa_json);
        rt.frame(0.0);
        assert_eq!(rt.state.edit("vendor-key-vertex").text, sa_json);
        assert!(
            !texts(&rt).iter().any(|t| t.contains("demo-proj")),
            "vertex secret must remain masked"
        );
        let (sx, sy) = rt.find("vendor-save-vertex").expect("vertex save button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveVendor { id: Some(id), body, computer: None })
                if id == "vertex" && body == &json!({"api_key": sa_json})
        ));

        // Single-line Vertex Express API Key also saves cleanly.
        rt.update(|s, _| {
            s.actions.clear();
            s.edits.insert(
                "vendor-key-vertex".into(),
                TextEdit::new("AQ.Ab8RN6-express-key").secure(),
            );
        });
        rt.frame(0.0);
        let (sx, sy) = rt.find("vendor-save-vertex").expect("vertex save button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveVendor { id: Some(id), body, computer: None })
                if id == "vertex" && body == &json!({"api_key": "AQ.Ab8RN6-express-key"})
        ));

        // Brand marks for gemini, google, and vertex render official artwork (never PLUS).
        let k = crate::theme::kit(false);
        for id in ["gemini", "google", "vertex"] {
            let _ = brands::mark(id, &k);
        }
        assert!(crate::view::panels::connections::brands::glyph("gemini").is_some());
    }

    #[test]
    fn vertex_sync_dialog_keeps_action_buttons_inside_bounds_with_multiline_service_account_json() {
        use rune::{Env, Runtime};

        let sa_json = "{\n  \"type\": \"service_account\",\n  \"project_id\": \"demo-proj\",\n  \"private_key_id\": \"key-1\",\n  \"private_key\": \"-----BEGIN PRIVATE KEY-----\\nABC\\n-----END PRIVATE KEY-----\\n\",\n  \"client_email\": \"svc@demo-proj.iam.gserviceaccount.com\",\n  \"client_id\": \"1234567890\",\n  \"auth_uri\": \"https://accounts.google.com/o/oauth2/auth\",\n  \"token_uri\": \"https://oauth2.googleapis.com/token\",\n  \"auth_provider_x509_cert_url\": \"https://www.googleapis.com/oauth2/v1/certs\",\n  \"client_x509_cert_url\": \"https://www.googleapis.com/robot/v1/metadata/x509/svc\",\n  \"universe_domain\": \"googleapis.com\"\n}";

        for (w, h) in [(920.0_f32, 720.0_f32), (920.0_f32, 340.0_f32)] {
            let mut s = State {
                ready: true,
                fixture: true,
                panel: Some("providers".into()),
                ..State::default()
            };
            s.boot["team"] = json!({"admin": true});
            s.panel_cache.insert(
                "/providers".into(),
                json!({
                    "providers": [],
                    "presets": [
                        {
                            "id": "vertex",
                            "name": "Google Vertex AI",
                            "engine": "gemini"
                        }
                    ],
                    "vendors": [
                        {
                            "id": "vertex",
                            "name": "Google Vertex AI",
                            "engine": "gemini",
                            "has_key": true,
                            "models": []
                        }
                    ]
                }),
            );
            s.panel_cache.insert(
                TEAM_SYNC_NODES.into(),
                json!({
                    "nodes": [
                        {"id": "member-node", "name": "Member", "personal_provider_sync": true}
                    ]
                }),
            );
            s.edits
                .insert("providers-open".into(), TextEdit::new("vertex"));
            s.edits
                .insert("vendor-sync-open".into(), TextEdit::new("vertex"));
            s.edits
                .insert("vendor-sync-computer".into(), TextEdit::new("member-node"));
            s.edits.insert(
                "vendor-sync-node-key".into(),
                TextEdit::new(sa_json).secure(),
            );

            thread_local! {
                static SYNC_VP: std::cell::Cell<[f32; 2]> =
                    const { std::cell::Cell::new([920.0, 720.0]) };
            }
            SYNC_VP.with(|vp| vp.set([w, h]));
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::kit(false);
                    let vp = SYNC_VP.with(std::cell::Cell::get);
                    el().w_full()
                        .h_full()
                        .child(providers(s, &k, false))
                        .children(overlays(s, &k, vp))
                },
                (w, h),
                Env::new(false, 1.0),
            );
            rt.settle_all();
            rt.frame(0.0);

            let elements = rt.elements();
            let dialog = elements
                .iter()
                .find(|e| e.role == "dialog" && e.path.contains("vendor-sync-dialog"))
                .expect("vertex sync dialog surface");
            let dialog_bottom = dialog.rect[1] + dialog.rect[3];

            for button_key in ["vendor-sync-cancel", "vendor-sync-confirm"] {
                let button = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(button_key))
                    .unwrap_or_else(|| panic!("missing {button_key} at viewport ({w}, {h})"));
                assert!(
                    button.rect[1] >= dialog.rect[1] - 0.5
                        && button.rect[1] + button.rect[3] <= dialog_bottom + 0.5,
                    "{button_key} overflows dialog bounds at ({w}, {h}): button={:?}, dialog={:?}",
                    button.rect,
                    dialog.rect
                );
                assert!(
                    (button.visible[2] - button.rect[2]).abs() < 0.5
                        && (button.visible[3] - button.rect[3]).abs() < 0.5,
                    "{button_key} was clipped at ({w}, {h}): rect={:?}, visible={:?}",
                    button.rect,
                    button.visible
                );
            }

            let (cx, cy) = rt
                .find("vendor-sync-confirm")
                .expect("vertex sync confirm button clickable");
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(0.0);
            assert!(matches!(
                rt.state.actions.last(),
                Some(Action::ProviderOperation { id, operation, body, computer })
                    if id == "vertex"
                        && operation == "sync-key"
                        && body == &json!({"api_key": sa_json})
                        && computer.as_deref() == Some("member-node")
            ));
        }
    }

    #[test]
    fn ollama_and_lmstudio_cards_connect_without_api_key_and_validate_local_url() {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [],
                "presets": [
                    {"id": "ollama", "name": "Ollama", "engine": "codex", "keys_page": "https://ollama.com", "key_optional": true},
                    {"id": "lmstudio", "name": "LM Studio", "engine": "codex", "keys_page": "https://lmstudio.ai", "key_optional": true}
                ],
                "vendors": []
            }),
        );
        s.edits
            .insert("providers-open".into(), TextEdit::new("ollama"));
        let mut rt = render_providers(s);

        assert!(rt.find("vendor-key-ollama").is_none());
        assert!(rt.find("vendor-key-page-ollama").is_none());
        assert!(!has_text(&rt, "获取 API Key"));
        assert!(rt.find("vendor-url-ollama").is_some());
        assert!(has_text(&rt, "连接本地模型"));
        assert!(!has_text(&rt, "需要先安装"));

        let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveVendor { id: Some(id), body, computer: None })
                if id == "ollama" && body == &json!({"api_key": "", "base_url": ""})
        ));

        // Custom loopback URL saves cleanly; non-loopback URL is rejected.
        update_providers(&mut rt, |s| {
            s.actions.clear();
            s.edits.insert(
                "vendor-url-ollama".into(),
                TextEdit::new("http://127.0.0.1:11435/v1"),
            );
        });
        let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveVendor { id: Some(id), body, computer: None })
                if id == "ollama" && body == &json!({"api_key": "", "base_url": "http://127.0.0.1:11435/v1"})
        ));

        update_providers(&mut rt, |s| {
            s.actions.clear();
            s.edits.insert(
                "vendor-url-ollama".into(),
                TextEdit::new("https://remote.example/v1"),
            );
        });
        let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());

        update_providers(&mut rt, |s| {
            s.actions.clear();
            s.panel_cache.get_mut("/providers").unwrap()["vendors"] = json!([{
                "id": "lmstudio",
                "name": "LM Studio",
                "engine": "codex",
                "key_optional": true,
                "has_key": false,
                "base_url": "http://127.0.0.1:1234/v1",
                "models": [{"id": "qwen2.5", "name": "Qwen 2.5", "listed": true}],
                "hidden": [],
                "added": [],
                "preferred": null
            }]);
            s.edits
                .insert("providers-open".into(), TextEdit::new("lmstudio"));
        });
        assert!(rt.find("vendor-key-lmstudio").is_none());
        assert!(rt.find("vendor-key-page-lmstudio").is_none());
        assert!(!has_text(&rt, "获取 API Key"));
        assert!(rt.find("vendor-sync-lmstudio").is_none());
        assert!(has_text(&rt, "刷新模型"));
        assert!(has_text(&rt, "已显示 1 / 1"));

        // Brand marks for ollama and lmstudio render custom icons.
        let k = crate::theme::kit(false);
        for id in ["ollama", "lmstudio"] {
            let _ = brands::mark(id, &k);
        }
    }

    #[test]
    fn local_presets_are_hidden_on_team_company_remote_and_isolated_catalogues() {
        let presets = json!([
            {"id": "openai", "name": "OpenAI", "engine": "codex", "keys_page": "https://platform.openai.com/api-keys"},
            {"id": "ollama", "name": "Ollama", "engine": "codex", "keys_page": "https://ollama.com", "key_optional": true},
            {"id": "lmstudio", "name": "LM Studio", "engine": "codex", "keys_page": "https://lmstudio.ai", "key_optional": true}
        ]);

        // 1. Team member on primary
        let mut team_state = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        team_state.boot["team"] = json!({"user": "owner", "admin": true});
        team_state.panel_cache.insert(
            "/providers".into(),
            json!({"providers": [], "presets": presets.clone(), "vendors": []}),
        );
        let (unlisted, _) = unlisted_vendors(&team_state, team_state.providers_data());
        assert!(unlisted.iter().all(|p| !vendor::is_key_optional_vendor(p)));
        team_state
            .edits
            .insert("providers-open".into(), TextEdit::new("ollama"));
        let rt = render_providers(team_state);
        assert!(rt.find("vendor-save-ollama").is_none());

        // 2. Company catalogue on primary
        let mut company_state = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        company_state.panel_cache.insert(
            "/providers".into(),
            json!({"company": true, "providers": [], "presets": presets.clone(), "vendors": []}),
        );
        let (unlisted, _) = unlisted_vendors(&company_state, company_state.providers_data());
        assert!(unlisted.iter().all(|p| !vendor::is_key_optional_vendor(p)));

        // 3. Remote work computer & isolated primary
        for isolated in [false, true] {
            let mut remote = State {
                ready: true,
                fixture: true,
                panel: Some("providers".into()),
                providers_computer: Some("studio".into()),
                ..State::default()
            };
            remote.panel_cache.insert(
                "/providers?computer=studio".into(),
                json!({
                    "isolated_primary": isolated,
                    "node_vendors": true,
                    "providers": [],
                    "presets": presets.clone(),
                    "vendors": []
                }),
            );
            let (unlisted, _) = unlisted_vendors(&remote, remote.providers_data());
            assert!(unlisted.iter().all(|p| !vendor::is_key_optional_vendor(p)));
            remote
                .edits
                .insert("providers-open".into(), TextEdit::new("ollama"));
            let rt = render_providers(remote);
            assert!(rt.find("vendor-save-ollama").is_none());
        }
    }

    #[test]
    fn an_external_install_explains_removal_without_a_doomed_action() {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..Default::default()
        };
        let reason = "无法确认此 CLI 的安装来源，未更改任何文件。";
        let mut provider = json!({"id":"claude","name":"Claude Code","installed":true,
            "enabled":true,"signed_in":true,"uninstall_reason":reason,"models":[]});
        let actions = cli_management(&s, &provider, None);
        assert!(actions.can_logout && !actions.can_uninstall);
        assert_eq!(actions.uninstall_reason, Some(reason));
        provider["signed_in"] = false.into();
        // A stale account label must not bring back the sign-out action.
        provider["account"] = "previous".into();
        s.panel_cache
            .insert("/providers".into(), json!({"providers":[provider]}));
        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));
        s.edits.insert(
            "provider-confirm-uninstall-claude".into(),
            TextEdit::new("on"),
        );
        let k = crate::theme::kit(false);
        assert!(cli_confirmations(&s, &k, [920.0, 720.0]).is_empty());
        // A longer localized message needs to fit inside the narrow card.
        s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["uninstall_reason"] =
            reason.repeat(2).into();
        let rt = render_providers_at(s, (390.0, 760.0));
        let info = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("provider-machine-unavailable"))
            .unwrap();
        let [x, _, width, height] = info.rect;
        assert!(
            x >= 0.0 && x + width <= 390.0 && height > 30.0,
            "{:?}",
            info.rect
        );
        assert!(rt.find("provider-more-trigger").is_none());
        assert!(rt.find("provider-login-claude").is_some());
    }

    #[test]
    fn cli_logout_and_uninstall_confirmations_dispatch_and_effort_pills_stay_single_line() {
        use rune::{Env, Runtime};

        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "default_provider": "claude",
                "providers": [
                    {
                        "id": "claude",
                        "name": "Claude Code",
                        "installed": true,
                        "enabled": true,
                        "signed_in": true,
                        "account": "you@example.com",
                        "models": [{"id": "opus", "name": "Opus", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "opus"
                    },
                    {
                        "id": "codex",
                        "name": "Codex",
                        "installed": false,
                        "enabled": true,
                        "signed_in": false,
                        "models": []
                    }
                ],
                "presets": [
                    {"id": "openai", "name": "OpenAI", "engine": "codex", "keys_page": "https://platform.openai.com/api-keys"}
                ],
                "vendors": [
                    {
                        "id": "openai",
                        "name": "OpenAI",
                        "engine": "codex",
                        "has_key": true,
                        "efforts": ["low", "medium", "high"],
                        "fast": false,
                        "can_fast": true,
                        "models": [{"id": "gpt-5.4", "name": "GPT-5.4", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "gpt-5.4"
                    },
                    {
                        "id": "custom-relay",
                        "name": "My Relay",
                        "engine": "codex",
                        "base_url": "https://relay.example.com/v1",
                        "has_key": true,
                        "efforts": ["low", "medium", "high"],
                        "fast": false,
                        "can_fast": true,
                        "models": [{"id": "gpt-5.4", "name": "GPT-5.4", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "gpt-5.4"
                    }
                ]
            }),
        );
        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full()
                    .h_full()
                    .child(providers(s, &k, false))
                    .children(overlays(s, &k, [920.0, 720.0]))
            },
            (920.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        // Signed-in CLI puts logout & uninstall quietly inside the top-right `⋯` overflow menu.
        assert!(rt.find("provider-logout-claude").is_none());
        let (mx, my) = rt
            .find("provider-more-trigger")
            .expect("overflow menu trigger for signed-in CLI");
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (lx, ly) = rt
            .find("provider-logout-claude")
            .expect("logout menu item for signed-in CLI");
        assert!(rt.find("provider-uninstall-claude").is_some());

        // Clicking logout opens confirmation dialog, confirming dispatches logout action.
        rt.pointer_down(lx, ly);
        rt.pointer_up(lx, ly);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (cx, cy) = rt
            .find("provider-logout-confirm")
            .expect("logout confirm button");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ProviderOperation { id, operation, computer: None, .. })
                if id == "claude" && operation == "logout"
        ));

        // Clicking uninstall from the `⋯` menu opens confirmation dialog and dispatches uninstall.
        rt.update(|s, _| s.actions.clear());
        rt.frame(0.0);
        let (mx, my) = rt.find("provider-more-trigger").unwrap();
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (ux, uy) = rt
            .find("provider-uninstall-claude")
            .expect("uninstall menu item for installed CLI");
        rt.pointer_down(ux, uy);
        rt.pointer_up(ux, uy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (cx, cy) = rt
            .find("provider-uninstall-confirm")
            .expect("uninstall confirm button");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ProviderOperation { id, operation, computer: None, .. })
                if id == "claude" && operation == "uninstall"
        ));

        // Uninstalled CLI hides the `⋯` overflow trigger (no logout or uninstall actions).
        rt.update(|s, _| {
            s.actions.clear();
            s.edits
                .insert("providers-open".into(), TextEdit::new("codex"));
        });
        rt.frame(0.0);
        assert!(rt.find("provider-more-trigger").is_none());
        assert!(rt.find("provider-logout-codex").is_none());
        assert!(rt.find("provider-uninstall-codex").is_none());

        // Official presets hide manual effort checkboxes (each model's real capabilities apply automatically).
        rt.update(|s, _| {
            s.edits
                .insert("providers-open".into(), TextEdit::new("openai"));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("vendor-efforts-toggle-openai").is_none());
        assert!(rt.find("vendor-effort-openai-low").is_none());

        rt.update(|s, _| {
            s.edits
                .insert("providers-open".into(), TextEdit::new("custom-relay"));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("vendor-effort-custom-relay-low").is_none());
        let (tx, ty) = rt
            .find("vendor-efforts-toggle-custom-relay")
            .expect("custom relay effort disclosure");
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.settle_all();
        rt.frame(0.0);
        let ys: Vec<f32> = ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .map(|level| {
                rt.find(&format!("vendor-effort-custom-relay-{level}"))
                    .unwrap_or_else(|| panic!("missing effort chip {level}"))
                    .1
            })
            .collect();
        let min_y = ys.iter().copied().fold(f32::INFINITY, f32::min);
        let max_y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max_y - min_y).abs() < 2.0,
            "effort chips wrapped onto multiple lines: ys={ys:?}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn cli_detail_toggles_edge_usage_bar_by_provider_and_sub_quota() {
        use rune::{Env, Runtime};

        let mut s = State {
            ready: true,
            fixture: true,
            usage_edge: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "default_provider": "claude",
                "providers": [{
                    "id": "claude",
                    "name": "Claude Code",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "account": "you@example.com",
                    "models": []
                }],
                "presets": [],
                "vendors": []
            }),
        );
        let board = json!({
            "groups": [
                {
                    "id": "claude",
                    "name": "Claude",
                    "provider": "claude",
                    "color": "#D97757",
                    "rows": [
                        {"label": "5 小时", "left": 90, "reset": "4 小时后重置"},
                        {"label": "每周", "left": 42, "reset": "5 天后重置"}
                    ]
                },
                {
                    "id": "codex",
                    "name": "Codex",
                    "provider": "codex",
                    "color": "#10A37F",
                    "rows": [
                        {"label": "5 小时", "left": 62, "reset": "2 小时后重置"}
                    ]
                }
            ]
        });
        s.panel_cache
            .insert(crate::model::USAGE_LIMITS.into(), board.clone());
        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));

        let mut rt = Runtime::new(
            s,
            |s, _| providers(s, &crate::theme::kit(false), false),
            (640.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        // Unchecking Claude's weekly sub-ring hides only that ring while keeping Claude 5h & Codex.
        let (rx, ry) = rt
            .find("provider-edge-ring-claude#每周")
            .expect("weekly sub-quota checkbox");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        let visible_keys: Vec<String> =
            crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
                .into_iter()
                .map(|r| r.key)
                .collect();
        assert_eq!(visible_keys, vec!["claude#5 小时", "codex#5 小时"]);

        // Toggling Claude's master switch off hides all Claude rings while preserving Codex.
        let (tx, ty) = rt
            .find("provider-edge-toggle-claude")
            .expect("provider master edge switch");
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(rt.find("provider-edge-ring-claude#每周").is_none());
        let visible_keys: Vec<String> =
            crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
                .into_iter()
                .map(|r| r.key)
                .collect();
        assert_eq!(visible_keys, vec!["codex#5 小时"]);

        // Toggling Claude's master switch back on restores all Claude rings.
        let (tx, ty) = rt.find("provider-edge-toggle-claude").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        let visible_keys: Vec<String> =
            crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
                .into_iter()
                .map(|r| r.key)
                .collect();
        assert_eq!(
            visible_keys,
            vec!["claude#5 小时", "claude#每周", "codex#5 小时"]
        );
    }
}
