//! Who can see and change a company folder (docs/space.md): the whole company or some
//! departments see it, some departments change it, each counting the departments under it. A
//! Company files folder (`files/<name>`) only reads, so it has only who sees it. Only for a
//! top-level folder whose item says `manage`; the entry checks that again.
use crate::model::{Action, State, TeamChange, TeamReply};
use crate::theme::tr;
use crate::view::choice_group::{Choice, ChoiceGroup};
use rune::{El, col};
use rune_kit::Kit;
use serde_json::{Value, json};

const PERMISSIONS_PATH: &str = "/team/permissions";

fn folder(path: &str) -> &str {
    path.strip_prefix("company/").unwrap_or(path)
}

fn key(path: &str) -> String {
    let folder = crate::model::segment(folder(path));
    format!("{PERMISSIONS_PATH}?folder={folder}")
}

fn picking_key(path: &str) -> String {
    format!("space-access-pick:{}", folder(path))
}

pub fn close(s: &mut State) {
    if let Some(path) = s
        .space
        .shown
        .as_ref()
        .filter(|item| item["kind"] == "access")
        .and_then(|item| item["path"].as_str())
        .map(str::to_owned)
    {
        s.edits.remove(&picking_key(&path));
        s.space.shown = None;
    }
}

pub(crate) fn showing(s: &State, read_path: &str) -> bool {
    s.space.shown.as_ref().is_some_and(|item| {
        item["kind"] == "access"
            && item["path"]
                .as_str()
                .is_some_and(|path| key(path) == read_path)
    })
}

/// Asks the entry who may see and change `path` (`company/<folder>` or `files/<folder>`): call
/// it as the page opens.
pub(crate) fn read(s: &mut State, path: &str) {
    s.edits.remove(&picking_key(path));
    s.dispatch(Action::ReadPanel(key(path)));
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

fn save(s: &mut State, path: &str, base: &Value, read: Option<Vec<String>>, write: Vec<String>) {
    s.dispatch(Action::Team {
        path: PERMISSIONS_PATH.into(),
        change: TeamChange::Put(json!({
            "scope": "folder", "id": folder(path), "base": base,
            "rules": {"read": read, "write": write},
        })),
        reply: TeamReply::ReloadOnError(key(path)),
    });
}

/// Ticks for the departments in `chosen`; a tick sends the list with that one in or out.
fn picker(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    all: &[(String, String)],
    chosen: &[String],
    change: impl Fn(&mut State, Vec<String>) + Clone + 'static,
) -> El {
    let mut group = ChoiceGroup::new(key, tr(label))
        .multiple(true)
        .disabled(s.busy);
    for (id, name) in all {
        let on = chosen.contains(id);
        let mut next: Vec<String> = chosen.iter().filter(|c| *c != id).cloned().collect();
        if !on {
            next.push(id.clone());
        }
        let change = change.clone();
        group = group.choice(Choice::new(
            format!("{key}-{id}"),
            name.clone(),
            on,
            move |s| change(s, next.clone()),
        ));
    }
    group.build(k)
}

pub(crate) fn view(s: &State, k: &Kit, path: &str) -> El {
    let Some(data) = s.panel_cache.get(&key(path)) else {
        if s.error.is_none() {
            return crate::view::loading(k);
        }
        let path = path.to_owned();
        return crate::view::panels::line_action(
            k,
            "space-access-retry",
            "重试",
            s.busy,
            move |s| read(s, &path),
        )
        .self_start();
    };
    let all = s.hooks.decorators().department_choices(data);
    let read = data["read"].as_array().map(|_| ids(&data["read"]));
    let shared = path.starts_with("files/");
    let write = if shared {
        Vec::new()
    } else {
        ids(&data["write"])
    };
    let base = json!({"read": read, "write": write});
    let inset = |control| col().w_full().px(10.0).py(6.0).child(control);
    let empty = || crate::view::muted(tr("还没有部门"), k).px(10.0).py(8.0);
    let mut readers = Vec::new();

    let picking = read.is_none() && s.edits.contains_key(&picking_key(path));
    let some_selected = read.is_some() || picking;
    let (p, w, b) = (path.to_owned(), write.clone(), base.clone());
    let (p2, w2, b2) = (path.to_owned(), write.clone(), base.clone());
    let has_read_filter = read.is_some();
    readers.push(inset(
        ChoiceGroup::new("space-access-read", tr("谁能看"))
            .columns()
            .disabled(s.busy)
            .choice(Choice::new(
                "space-access-company",
                tr("全公司"),
                !some_selected,
                move |s| {
                    s.edits.remove(&picking_key(&p));
                    if has_read_filter {
                        save(s, &p, &b, None, w.clone());
                    }
                },
            ))
            .choice(Choice::new(
                "space-access-some",
                tr("选部门"),
                some_selected,
                // Starts from who changes it; when no writers exist yet, keep Whole company active
                // until the admin picks at least one department instead of locking everyone out.
                move |s| {
                    if s.panel_cache
                        .get(&key(&p2))
                        .is_some_and(|d| d["read"].is_null())
                    {
                        if w2.is_empty() {
                            s.edits.insert(picking_key(&p2), rune::TextEdit::new("1"));
                        } else {
                            s.edits.remove(&picking_key(&p2));
                            save(s, &p2, &b2, Some(w2.clone()), w2.clone());
                        }
                    }
                },
            ))
            .build(k),
    ));
    if some_selected {
        if all.is_empty() {
            readers.push(empty());
        } else {
            // Nothing is saved until a department is ticked: say the folder is still open to all.
            if picking {
                readers.push(inset(crate::view::muted(
                    tr("勾选部门后生效，未勾选前仍保持全公司可见。"),
                    k,
                )));
            }
            let chosen = read.as_deref().unwrap_or(&[]);
            let (p, w, b) = (path.to_owned(), write.clone(), base.clone());
            readers.push(inset(picker(
                s,
                k,
                "space-access-readers",
                "谁能看",
                &all,
                chosen,
                move |s, next| {
                    s.edits.remove(&picking_key(&p));
                    save(s, &p, &b, Some(next), w.clone());
                },
            )));
        }
    }
    let page =
        col()
            .w_full()
            .gap(12.0)
            .child(crate::view::panels::section(k, "谁能看", None, readers));
    let scroll =
        |page| crate::view::parts::scrollbar(k, super::list_viewport("space-access-list", page));
    if shared {
        return scroll(page);
    }

    let writers = if all.is_empty() {
        empty()
    } else {
        let p = path.to_owned();
        inset(picker(
            s,
            k,
            "space-access-writers",
            "谁能改",
            &all,
            &write,
            move |s, next| save(s, &p, &base, read.clone(), next),
        ))
    };
    scroll(page.child(crate::view::panels::section(k, "谁能改", None, [writers])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn shared(s: &State, cx: &mut Cx<State>) -> El {
        let k = crate::theme::with_system(s, cx.system_dark());
        view(s, &k, "files/経理")
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn last_department_is_reachable() {
        struct Departments(usize);
        impl crate::hooks::DecoratorHooks for Departments {
            fn department_choices(&self, _: &Value) -> Vec<(String, String)> {
                (0..self.0)
                    .map(|i| (i.to_string(), format!("Department {i}")))
                    .collect()
            }
        }
        impl crate::hooks::ClientHooks for Departments {
            fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
                self
            }
        }

        for (path, count, group, field) in [
            ("company/team", 2, "writers", "write"),
            ("company/team", 30, "writers", "write"),
            ("files/team", 30, "readers", "read"),
        ] {
            let mut s = State {
                fixture: true,
                ready: true,
                hooks: std::sync::Arc::new(Departments(count)),
                ..State::default()
            };
            s.space.shown = Some(json!({"kind": "access", "path": path, "name": "team"}));
            s.panel_cache
                .insert(key(path), json!({"read": [], "write": []}));
            let mut rt = Runtime::new(
                s,
                |s, _| crate::view::space::pane(s, &crate::theme::kit(false)),
                (480.0, 800.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let back = rt.find("space-back").unwrap();
            rt.wheel(200.0, 200.0, -5000.0);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.find("space-back"), Some(back));
            let last = (count - 1).to_string();
            let target = format!("space-access-{group}-{last}");
            assert!((back.1..800.0).contains(&rt.find(&target).unwrap().1));
            click(&mut rt, &target);
            let Some(Action::Team { change, .. }) = rt.state.actions.last() else {
                panic!("could not select {target}");
            };
            assert_eq!(change.body().unwrap()["rules"][field], json!([last]));
        }
    }

    #[test]
    fn picking_clears_on_close_read_and_company_click_and_empty_depts_shows_note() {
        let mut s = State {
            ready: true,
            fixture: true,
            ..State::default()
        };
        let k = key("files/経理");
        s.panel_cache.insert(
            k,
            json!({"read": null, "write": [], "departments": [
                {"id": "sales", "name": "営業部", "parent": null}
            ]}),
        );
        let mut rt = Runtime::new(s, shared, (480.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        click(&mut rt, "space-access-some");
        assert!(rt.state.edits.contains_key(&picking_key("files/経理")));
        assert!(rt.state.actions.is_empty());
        click(&mut rt, "space-access-company");
        assert!(!rt.state.edits.contains_key(&picking_key("files/経理")));
        assert!(rt.state.actions.is_empty());

        // close() clears picking_key and shown access page.
        click(&mut rt, "space-access-some");
        rt.state.space.shown = Some(json!({"kind": "access", "path": "files/経理"}));
        close(&mut rt.state);
        assert!(!rt.state.edits.contains_key(&picking_key("files/経理")));
        assert!(rt.state.space.shown.is_none());

        // read() clears stale picking_key.
        rt.state
            .edits
            .insert(picking_key("files/経理"), rune::TextEdit::new("1"));
        read(&mut rt.state, "files/経理");
        assert!(!rt.state.edits.contains_key(&picking_key("files/経理")));

        let mut empty_s = State {
            ready: true,
            fixture: true,
            ..State::default()
        };
        let empty_k = key("files/経理");
        empty_s.panel_cache.insert(
            empty_k,
            json!({"read": null, "write": [], "departments": []}),
        );
        let mut empty_rt = Runtime::new(empty_s, shared, (480.0, 800.0), Env::new(false, 1.0));
        empty_rt.frame(0.0);
        empty_rt.settle_all();
        empty_rt.frame(0.0);
        click(&mut empty_rt, "space-access-some");
        let texts: Vec<String> = empty_rt
            .elements()
            .into_iter()
            .filter_map(|e| e.text)
            .collect();
        assert!(texts.iter().any(|t| t == "还没有部门"), "{texts:?}");
        assert!(
            !texts
                .iter()
                .any(|t| t == "勾选部门后生效，未勾选前仍保持全公司可见。"),
            "{texts:?}"
        );
    }
}
