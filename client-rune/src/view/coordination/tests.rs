use super::*;
use rune::{Env, Runtime};
use serde_json::json;

fn open(size: (f32, f32), phase: &str) -> Runtime<State> {
    let mut s = State::default();
    fixture::scene(&mut s, phase != "proposed");
    let plan = &mut s.bots.last_mut().unwrap()["coordination"];
    plan["phase"] = json!(phase);
    if matches!(phase, "failed" | "done" | "review") {
        for task in plan["tasks"].as_array_mut().unwrap() {
            task["status"] = json!("completed");
        }
    }
    let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::default());
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn requests(rt: &Runtime<State>) -> Vec<(&str, Option<usize>)> {
    rt.state
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Coordinate {
                room,
                plan_id,
                action,
                index,
            } => {
                assert_eq!(room, "fixture-room");
                assert_eq!(plan_id, "fixture-task");
                Some((action.as_str(), *index))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn commander_room_proposal_needs_confirmation_and_fits_the_composer() {
    for size in [(1440., 900.), (390., 844.)] {
        let mut rt = open(size, "proposed");
        assert!(rt.find("coord-graph").is_some());
        assert!(rt.find("coord-board").is_none());
        assert!(requests(&rt).is_empty());
        let (x, y) = rt.find("coord-start").unwrap();
        assert!(
            x > 0. && x < size.0 && y > 0. && y < size.1,
            "start {x} {y}"
        );
        press(&mut rt, "coord-start");
        assert_eq!(requests(&rt), [("start", None)]);
    }
}

#[test]
fn board_shows_completed_ratio() {
    for (width, phase, ratio) in [(480., "running", "1/4"), (1180., "done", "4/4")] {
        let rt = open((width, 800.), phase);
        let count = format!("{ratio} {}", tr("已完成"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(count.as_str())),
            "{width}pt board missing {count}"
        );
    }
}

#[test]
fn opening_from_the_collaboration_list_keeps_whole_lanes_in_view() {
    for (width, visible) in [(1440., 5), (1180., 3), (390., 2), (320., 1)] {
        let mut rt = open((width, 900.), "running");
        if width > 760. {
            press(&mut rt, "island-bookmark-collaboration");
            press(&mut rt, "bot-fixture-room");
        }
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let [left, _, w, _] = rect("coord-board");
        if width > 760.
            && let Some(shelf) = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("island-shelf"))
        {
            let shelf_right = shelf.rect[0] + shelf.rect[2];
            let [title_x, ..] = rect("coord-title");
            assert!(
                title_x >= shelf_right + 8. && left >= shelf_right + 8.,
                "{width}pt overlapped bookmark rail: shelf_right={shelf_right}, title_x={title_x}, board_left={left}"
            );
        }
        let mut count = 0;
        for i in 0..LANES.len() {
            let [x, _, lane_w, _] = rect(&format!("coord-lane-{i}"));
            if x + lane_w > left + 1. && x < left + w - 1. {
                assert!(
                    x >= left - 1. && x + lane_w <= left + w + 1.,
                    "{width}pt, lane {i}"
                );
                count += 1;
            }
        }
        assert_eq!(count, visible, "{width}pt");
    }

    // Narrow viewports must dynamically re-scroll horizontally when the active lane advances.
    let mut rt = open((390., 844.), "running");
    rt.update(|s, _| {
        let room = s.bots.last_mut().unwrap();
        room["unread"] = json!(true);
        room["coordination"]["phase"] = json!("review");
        for t in room["coordination"]["tasks"].as_array_mut().unwrap() {
            t["status"] = json!("completed");
        }
    });
    settle(&mut rt);
    let elements = rt.elements();
    let board_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("coord-board"))
        .unwrap()
        .rect;
    let lane3_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("coord-lane-3"))
        .unwrap()
        .rect;
    assert!(
        lane3_rect[0] >= board_rect[0] - 1.
            && lane3_rect[0] + lane3_rect[2] <= board_rect[0] + board_rect[2] + 1.,
        "review phase must bring lane 3 into view on 390pt: board={board_rect:?}, lane3={lane3_rect:?}"
    );
    press(&mut rt, "coord-approve");
    assert_eq!(rt.state.bots.last().unwrap()["unread"], false);
}

#[test]
fn commander_room_details_never_change_the_room_or_contact_a_worker() {
    for phase in ["proposed", "running"] {
        let mut rt = open((1440., 900.), phase);
        if phase == "running" {
            for i in 0..5 {
                assert!(rt.find(&format!("coord-lane-{i}")).is_some());
            }
            let tasks = current(&rt.state).unwrap().list("tasks");
            assert_eq!(lanes(tasks), [2, 1, 1, 0]);
            press(&mut rt, "coord-task-1");
        } else {
            press(&mut rt, "coord-node-2");
        }
        assert!(rt.find("coord-detail").is_some());
        press(&mut rt, "coord-close");
        assert!(rt.find("coord-detail").is_none());
        assert_eq!(rt.state.selected.as_deref(), Some("fixture-room"));
        assert!(requests(&rt).is_empty());
    }
}

fn lanes(tasks: &[Value]) -> Vec<usize> {
    (0..tasks.len()).map(|i| lane(tasks, i)).collect()
}

#[test]
fn commander_room_routes_controls_to_the_current_plan_only() {
    for (phase, action) in [
        ("running", "pause"),
        ("paused", "resume"),
        ("review", "approve"),
        ("failed", "retry"),
    ] {
        let mut rt = open((390., 844.), phase);
        let key = format!("coord-{action}");
        let control = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&key))
            .unwrap();
        assert!(
            control.rect[0] + control.rect[2] <= 390.,
            "{key} clipped: {:?}",
            control.rect
        );
        press(&mut rt, &key);
        assert_eq!(requests(&rt), [(action, None)]);
    }
    let mut rt = open((1280., 800.), "failed");
    rt.update(|s, _| {
        s.bots.last_mut().unwrap()["coordination"]["tasks"][1]["status"] = json!("failed")
    });
    settle(&mut rt);
    press(&mut rt, "coord-retry");
    assert_eq!(requests(&rt), [("retry", Some(1))]);

    let mut rt = open((1280., 800.), "failed");
    rt.update(|s, _| {
        let tasks = &mut s.bots.last_mut().unwrap()["coordination"]["tasks"];
        tasks[0]["status"] = json!("failed");
        tasks[0]["summary"] = json!("CLI unauthenticated");
        tasks[1]["status"] = json!("cancelled");
    });
    settle(&mut rt);
    press(&mut rt, "coord-task-0");
    assert!(rt.find("coord-detail-retry").is_some());
    press(&mut rt, "coord-detail-retry");
    assert_eq!(requests(&rt), [("retry", Some(0))]);

    let mut rt = open((1280., 800.), "failed");
    rt.update(|s, _| {
        let tasks = &mut s.bots.last_mut().unwrap()["coordination"]["tasks"];
        tasks[0]["status"] = json!("failed");
        tasks[1]["status"] = json!("cancelled");
    });
    settle(&mut rt);
    press(&mut rt, "coord-retry");
    assert_eq!(requests(&rt), [("retry", None)]);
    let mut rt = open((1280., 800.), "done");
    assert!(rt.find("coord-approve").is_none());
    press(&mut rt, "coord-records");
    assert!(rt.find("chat-scroll").is_some());
    press(&mut rt, "coord-back");
    assert!(rt.find("coord-board").is_some());
}

#[test]
fn commander_room_links_only_actionable_cards_and_waits_for_the_report() {
    let mut rt = open((1280., 800.), "running");
    rt.update(|s,_| {
        s.bots.last_mut().unwrap()["coordination"]["report"] = json!("final-task");
        s.messages.extend([
            json!({"role":"approval","action":{"status":"pending","can_decide":false}}),
            json!({"role":"question","action":{"id":"ask","status":"pending","connector":"question","request":{"body":{"questions":[{"question":"When?"}]}}}}),
        ]);
    });
    settle(&mut rt);
    assert!(rt.find("coord-report").is_some());
    assert!(rt.find("coord-pause").is_none());
    assert!(rt.find("coord-approve").is_none());
    assert!(rt.find("chat-side-waiting-1").is_none());
    press(&mut rt, "chat-side-waiting-0");
    assert!(rt.find("chat-scroll").is_some());
    assert!(requests(&rt).is_empty());
    let mut rt = open((1280., 800.), "review");
    press(&mut rt, "coord-report");
    assert!(rt.find("chat-scroll").is_some());
    press(&mut rt, "coord-adjust");
    assert!(requests(&rt).is_empty());
}
