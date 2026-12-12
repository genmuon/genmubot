//! A pane in its own native window keeps the same workbench, widget VM and connector cache.
use super::*;
use rune::{SharedWindowSpec, Tx};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

pub(super) fn allowed(s: &State, id: &str) -> bool {
    SUPPORTED && s.ready && id != BOT && visible_pane(s, id) && !super::super::quota::frozen(s, id)
}

impl DockState {
    pub(super) fn close_windows(&mut self) {
        for (_, window) in self.windows.drain() {
            window.close();
        }
    }
}

impl Drop for DockState {
    fn drop(&mut self) {
        self.close_windows();
    }
}

pub(super) fn sync(s: &mut State) {
    let gone = s
        .island_dock
        .windows
        .iter()
        .filter(|(id, window)| window.is_closed() || !allowed(s, id))
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in gone {
        if let Some(window) = s.island_dock.windows.remove(&id) {
            window.close();
        }
    }
}

pub(super) fn open(s: &mut State, id: &str, tx: &mut Tx) {
    if !allowed(s, id) || narrow(s) {
        return;
    }
    if let Some(window) = s.island_dock.windows.get(id).filter(|w| !w.is_closed()) {
        tx.focus_window(window.key());
        return;
    }
    let title = if id == SPACE {
        tr("资料空间")
    } else {
        island(s, id)
            .and_then(super::super::connector_widget::name)
            .filter(|name| !name.contains('@'))
            .unwrap_or_else(|| tr("挂件"))
    };
    // Never reuse an old window key, even if the next workbench has a pane with the same ID.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("widget-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let spec = SharedWindowSpec::new(key, title, (420.0, 640.0), view)
        .min_size((280.0, 240.0))
        .on_close(|s: &mut State, tx| {
            if let Some(key) = tx.window_key() {
                s.island_dock
                    .windows
                    .retain(|_, window| window.key() != key);
            }
        });
    let window = tx.open_shared_window(spec);
    s.island_dock.windows.insert(id.to_owned(), window);
    super::sync(s);
}

fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
    let Some(id) = s.island_dock.windows.iter().find_map(|(id, window)| {
        (Some(window.key()) == cx.window_key() && allowed(s, id)).then_some(id)
    }) else {
        return el();
    };
    let k = crate::theme::with_system(s, cx.system_dark());
    col()
        .key("widget-window")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(widget_pane(s, &k, id))
        .children(super::super::widget::overlays_for(s, &k, Some(id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, Env};
    use serde_json::json;

    #[test]
    fn a_detached_widget_shares_one_run_and_closes_when_removed() {
        fn state() -> State {
            let mut s = State {
                ready: true,
                fixture: true,
                islands: vec![json!({"id":"item","name":"Counter","version":"v1"})],
                ..State::default()
            };
            crate::view::widget::fixture_load(
                &mut s,
                "item",
                r#"widget({view:()=>text("Shared")})"#,
                json!({}),
            );
            s
        }
        let size = (1180.0, 800.0);
        let mut rt = App::new(AppSpec::new("Workbench", size, state, crate::view::view))
            .headless_runtime(size, Env::new(false, 1.0));
        rt.frame(0.0);
        let run = crate::view::widget::run_scope(&rt.state, "item").unwrap();
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        let key = rt.shared_window_keys()[0].to_owned();
        assert!(rt.find("widget-item").is_none());
        assert_eq!(
            rt.with_window(&key, |w| {
                w.frame(0.0);
                w.find("widget-item").is_some()
            }),
            Some(true)
        );
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys().len(), 1);
        assert_eq!(crate::view::widget::run_scope(&rt.state, "item"), Some(run));
        assert!(rt.request_close_window(&key));
        rt.frame(0.0);
        assert!(rt.find("widget-item").is_some());
        rt.update(|s, tx| open(s, "item", tx));
        rt.frame(0.0);
        rt.update(|s, _| {
            s.islands.clear();
            crate::view::island_dock::sync(s);
        });
        rt.frame(0.0);
        assert!(rt.state.island_dock.windows.is_empty());
        assert!(!is_shown(&rt.state, "item"));
    }
}
