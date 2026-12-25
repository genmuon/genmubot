//! Developer-only GitHub repository picker. Project updates are the GitHub widget's
//! (`connector_widget`); `chosen` stays here, saved with the other preferences.
use super::*;
use crate::composition::Scope;
use genmubot_client_core::Api;
use rune_kit::TextInput;

const LIMIT: usize = 8;
pub(super) const PICKER: &str = "repository-picker";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    session: u32,
    sequence: u64,
    scope: Scope,
}

#[derive(Default)]
pub(crate) struct RepositoryState {
    sequence: u64,
    pending: Option<Read>,
    scope: Option<Scope>,
    repositories: Option<Vec<String>>,
    pub(crate) chosen: Vec<String>,
    /// How many PRs each chosen repository shows, 1 to 100; `None` is all 100.
    pub(crate) pr_count: Option<u8>,
    /// Where the count's slider is while it is held.
    pub(crate) pr_preview: Option<u8>,
    query: rune::TextEdit,
    error: Option<String>,
}

impl RepositoryState {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.query.preedit().is_some()
    }
}

pub(crate) fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    repo.len() <= 140
        && !owner.is_empty()
        && !name.is_empty()
        && !matches!(name, "." | "..")
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn restore(prefs: &Value) -> Vec<String> {
    let mut chosen: Vec<String> = Vec::new();
    for repo in prefs.as_list().iter().filter_map(Value::as_str) {
        if valid_repo(repo) && !chosen.iter().any(|item| item.eq_ignore_ascii_case(repo)) {
            chosen.push(repo.into());
            if chosen.len() == LIMIT {
                break;
            }
        }
    }
    chosen
}

pub(crate) fn fetch(api: &Api, read: &Read) -> Result<Value, String> {
    if api.session() != Some(read.session) || !api.is_current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    api.get_slow("/connectors/github/repositories", 30)
}

pub(super) fn github(s: &State) -> Option<&Value> {
    s.developer.then_some(())?;
    s.boot["connectors"]
        .as_array()?
        .iter()
        .find(|item| item["id"] == "github" && item["status"] == "connected")
}

fn begin(s: &mut State, scope: Scope) {
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        s.repositories.error = Some(tr("后台尚未连接。"));
        return;
    };
    if !s.ready || s.repositories.pending.is_some() {
        return;
    }
    s.repositories.sequence = s.repositories.sequence.wrapping_add(1);
    let read = Read {
        session,
        sequence: s.repositories.sequence,
        scope,
    };
    s.repositories.error = None;
    s.repositories.pending = Some(read.clone());
    s.dispatch(Action::ReadRepositories(read));
}

pub(crate) fn reset(s: &mut State) {
    let state = &mut s.repositories;
    *state = RepositoryState {
        sequence: state.sequence,
        chosen: std::mem::take(&mut state.chosen),
        pr_count: state.pr_count,
        ..RepositoryState::default()
    };
    if s.panel.as_deref() == Some(PICKER) {
        s.panel = None;
    }
}

pub(in crate::view) fn open_picker(s: &mut State) {
    if github(s).is_some()
        && let Some(scope) = s.composition_scope()
    {
        reset(s);
        open_panel(s, PICKER, None);
        s.repositories.scope = Some(scope.clone());
        begin(s, scope);
    }
}

fn insert(s: &mut State, repo: &str) {
    if s.ready
        && !s.busy
        && github(s).is_some()
        && s.repositories.scope.is_some()
        && s.repositories.scope == s.composition_scope()
        && s.repositories
            .repositories
            .as_ref()
            .is_some_and(|names| names.iter().any(|name| name == repo))
    {
        let repos = s.draft_repositories.entry(s.draft_key()).or_default();
        if !repos.iter().any(|name| name == repo) {
            repos.push(repo.to_owned());
        }
        reset(s);
    }
}

pub(crate) fn apply(s: &mut State, read: Read, reply: Result<Value, String>) -> bool {
    if s.repositories.pending.as_ref() != Some(&read)
        || s.backend_session.or(s.fixture.then_some(0)) != Some(read.session)
    {
        return false;
    }
    s.repositories.pending = None;
    let valid = s.developer
        && popout::menu_open(s, PICKER)
        && s.composition_scope().as_ref() == Some(&read.scope)
        && github(s).is_some();
    if !valid {
        return false;
    }
    match reply {
        Ok(value) => {
            let Some(rows) = value.as_array() else {
                s.repositories.error = Some(tr("无法读取仓库。"));
                return true;
            };
            let mut names: Vec<String> = rows
                .iter()
                .filter_map(|row| row["name"].as_str())
                .filter(|name| valid_repo(name))
                .map(str::to_owned)
                .collect();
            names.sort_unstable();
            names.dedup();
            s.repositories.repositories = Some(names);
        }
        Err(error) => s.repositories.error = Some(error),
    }
    true
}

fn link(k: &Kit, key: String, caption: String, url: String) -> El {
    button(key, caption, k, move |s| {
        s.dispatch(Action::OpenUrl(url.clone()))
    })
    .role("link")
}

pub(super) fn picker(s: &State, k: &Kit) -> super::menu::Menu {
    let state = &s.repositories;
    let busy = state.pending.is_some();
    let mut content = col().key("repository-content").min_h(0.0).gap(8.0);
    if let Some(error) = &state.error {
        content = content.child(super::notice::danger(k, error.as_str()));
    } else if state.repositories.is_none() && busy {
        content = content.child(super::loading(k));
    }
    if let Some(repos) = &state.repositories {
        if repos.is_empty() {
            content = content.child(super::empty_note(k, "还没有已授权的 GitHub 仓库。"));
            let mut empty_actions = row().gap(8.0).center_y().flex_wrap();
            if let Some(url) = github(s)
                .and_then(|item| item["repositories"].as_str())
                .and_then(|url| url::Url::parse(url).ok())
                .filter(|url| {
                    url.scheme() == "https"
                        && url.host_str() == Some("github.com")
                        && url.port().is_none()
                        && url.username().is_empty()
                        && url.password().is_none()
                })
            {
                empty_actions = empty_actions.child(link(
                    k,
                    "github-manage-repositories".into(),
                    tr("选择仓库"),
                    url.into(),
                ));
            }
            empty_actions = empty_actions.child(super::icon_button_off(
                "repository-refresh",
                tr("刷新"),
                &icons::REFRESH,
                super::panels::KEY,
                k,
                busy || !s.ready,
                |s| {
                    if let Some(scope) = s.repositories.scope.clone() {
                        begin(s, scope);
                    }
                },
            ));
            content = content.child(empty_actions);
        } else {
            content = content.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        crate::theme::search(
                            k,
                            TextInput::new(&state.query)
                                .label(tr("搜索仓库"))
                                .placeholder(tr("搜索仓库"))
                                .on_edit(|s: &mut State| &mut s.repositories.query)
                                .on_key(|s: &mut State, event, _| {
                                    crate::theme::escape_clears(&mut s.repositories.query, event)
                                }),
                            state.query.focused,
                        )
                        .key("repository-filter")
                        .min_w(0.0)
                        .grow(1.0),
                    )
                    .child(super::icon_button_off(
                        "repository-refresh",
                        tr("刷新"),
                        &icons::REFRESH,
                        super::panels::KEY,
                        k,
                        busy || !s.ready,
                        |s| {
                            if let Some(scope) = s.repositories.scope.clone() {
                                begin(s, scope);
                            }
                        },
                    )),
            );
            let query = state.query.text.trim().to_ascii_lowercase();
            let added_repos = s.draft_repositories.get(&s.draft_key());
            let lines: Vec<El> = repos
                .iter()
                .filter(|repo| repo.to_ascii_lowercase().contains(&query))
                .map(|repo| {
                    let off = busy || !s.ready || s.busy;
                    let is_added =
                        added_repos.is_some_and(|list| list.iter().any(|name| name == repo));
                    let mut line = row()
                        .key(format!("repository-{repo}"))
                        .role("menuitem")
                        .label(if is_added {
                            format!("{repo}, {}", tr("已添加"))
                        } else {
                            repo.clone()
                        })
                        .focusable(!off)
                        .disabled(off)
                        .gap(8.0)
                        .center_y()
                        .child(rune::icon(&icons::GITHUB, 14.0).color(k.c.icon_base))
                        .child(
                            text(repo.clone())
                                .font(font(k, 13.0, 400.0))
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0)
                                .max_lines(1)
                                .truncate()
                                .a11y_hidden(),
                        );
                    if is_added {
                        line = line.child(
                            row()
                                .gap(4.0)
                                .center_y()
                                .a11y_hidden()
                                .child(rune::icon(&icons::CHECK, 14.0).color(k.c.text_accent))
                                .child(
                                    text(tr("已添加"))
                                        .font(font(k, 12.0, 500.0))
                                        .color(k.c.text_accent),
                                ),
                        );
                    }
                    if off {
                        return line.opacity(0.45);
                    }
                    let repo = repo.clone();
                    super::list_row::boxed(k, line).on_press(move |s: &mut State| insert(s, &repo))
                })
                .collect();
            content = content.child(if lines.is_empty() {
                super::empty_note(k, "没有找到")
            } else {
                crate::view::parts::list_box(k, "repository-list", 8.5, lines)
                    .role("group")
                    .label(tr("已授权仓库"))
            });
        }
    } else if !busy {
        content = content.child(
            super::compact_off("repository-retry", tr("重试"), k, !s.ready, |s| {
                if let Some(scope) = s.repositories.scope.clone() {
                    begin(s, scope);
                }
            })
            .self_start(),
        );
    }
    let content = super::panels::dialog_sheet(
        s,
        k,
        "repository-dialog",
        &tr("GitHub 仓库"),
        content,
        Vec::new(),
        Some(reset),
    );
    super::menu::Menu::new(280.).raw(content, 272., 372.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_keeps_up_to_eight_valid_unique_repositories() {
        let prefs = serde_json::json!([
            "org/r1",
            "org/r2",
            "ORG/R2",
            "org/r3",
            "org/../bad",
            "org/r4",
            "org/r5",
            "org/r6",
            "org/r7",
            "org/r8",
            "org/r9"
        ]);
        let restored = restore(&prefs);
        assert_eq!(restored.len(), 8);
        assert_eq!(restored[0], "org/r1");
        assert_eq!(restored[7], "org/r8");
    }

    #[test]
    fn empty_repository_picker_fits_manage_and_refresh_within_menu_width() {
        let mut s = State {
            ready: true,
            developer: true,
            boot: serde_json::json!({
                "connectors": [{
                    "id": "github",
                    "status": "connected",
                    "repositories": "https://github.com/settings/installations/1"
                }]
            }),
            ..State::default()
        };
        s.repositories.repositories = Some(Vec::new());
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                picker(s, &k).build(&k)
            },
            (280.0, 420.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for key in ["github-manage-repositories", "repository-refresh"] {
            let elem = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert!(
                elem.rect[0] + elem.rect[2] <= 280.0,
                "{key} {:?} clips past 280pt repository picker menu",
                elem.rect
            );
        }
    }
}
