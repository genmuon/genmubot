use super::*;
use crate::fixtures::{loc, working_room};
use serde_json::json;

pub(crate) fn scene(s: &mut State, running: bool) {
    working_room(s);
    s.thinking.clear();
    s.plans.clear();
    s.messages.remove(1);
    let label = |zh, en, ja| loc(s, zh, en, ja);
    let title = label(
        "准备周五的桌面版更新",
        "Prepare Friday’s desktop release",
        "金曜のデスクトップ版リリース準備",
    );
    let steps = [
        (
            "fixture-coder",
            label(
                "核对发版清单",
                "Check the release list",
                "リリースリストを確認",
            ),
            vec![],
            "completed",
        ),
        (
            "fixture-frog",
            label(
                "测试桌面端",
                "Test the desktop app",
                "デスクトップ版をテスト",
            ),
            vec![0],
            "running",
        ),
        (
            "fixture-cat",
            label(
                "整理更新速报",
                "Draft the release notes",
                "リリースノートを作成",
            ),
            vec![0],
            "running",
        ),
        (
            "fixture-fox",
            label("复核发布内容", "Review the release", "リリース内容を再確認"),
            vec![1, 2],
            "pending",
        ),
    ];
    let tasks = steps.map(|(id, name, deps, status)| json!({
        "bot_id": id, "title": name, "depends_on": deps, "status": if running {status} else {"pending"}
    }));
    let answer = if running {
        label(
            "清单已核对，桌面端测试和更新速报正在同时进行。",
            "Checklist complete. Desktop tests and release notes are underway.",
            "確認が終わり、デスクトップ版のテストとリリースノートの作成を並行しています。",
        )
    } else {
        label(
            "先核对清单，测试和速报可以同时做，最后一起复核。",
            "We’ll check the list, run tests and write the notes in parallel, then review both.",
            "リストの確認後、テストとリリースノート作成を並行し、最後に両方を確認します。",
        )
    };
    s.messages[0]["text"] = json!(title);
    s.messages[1]["text"] = json!(answer);
    s.messages[1]["speaker"] = json!("fixture-wizard");
    let room = s.bots.last_mut().unwrap();
    room["room_mode"] = json!(room::COMMANDER);
    room["last_preview"] = json!(answer);
    room["coordination"] = json!({
        "commander":"fixture-wizard","phase":if running {"running"} else {"proposed"},
        "plan_id":"fixture-task","title":title,"tasks":tasks,
    });
}
