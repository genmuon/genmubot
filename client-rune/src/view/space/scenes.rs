//! The Space pane's headless scenes, over sample files.
use super::*;

/// Headless scenes: the pane open at the top (`""`), in My files (`"mine"`), three folders
/// down (`"deep"`), in a Bot (`"bot"`), or on its trash,
/// a page's history or a search (`"trash"`, `"history"`, `"search"`), over sample files.
pub(crate) fn fixture(s: &mut State, at: &str) {
    s.backend_session = Some(7);
    s.space.session = Some(7);
    let lang = s.language.clone();
    let loc = |zh: &'static str, en: &'static str, ja: &'static str| {
        crate::fixtures::loc_lang(&lang, zh, en, ja)
    };
    let items = |value: Value| Ok((value.as_array().cloned().unwrap_or_default(), false));
    let fixed = |path: &str, name: &str, kind: &str| serde_json::json!({"path": path, "name": tr(name), "kind": kind, "fixed": true});
    s.space.listings.insert(
        String::new(),
        items(serde_json::json!([
            fixed("mine", "我的资料", "folder"),
            fixed("bots", "Bot", "folder"),
            fixed("shared", "共享记忆", "page"),
            fixed("files", "公司资料", "folder"),
        ])),
    );
    let folder_projects = loc("项目", "Projects", "プロジェクト");
    let report_name = loc("周报.md", "weekly-report.md", "週報.md");
    let report_path = format!("mine/{report_name}");
    let clients_name = loc("客户名单.table", "clients.table", "顧客一覧.table");
    let clients_path = format!("mine/{clients_name}");
    let quote_name = loc("报价单.pdf", "quote.pdf", "見積書.pdf");
    let photo_name = loc("门店照片.jpg", "store-photo.jpg", "店舗写真.jpg");
    let contract_name = loc("合同.docx", "contract.docx", "契約書.docx");
    let contract_path = format!("mine/{contract_name}");
    let sales_name = loc("销售表.xlsx", "sales.xlsx", "売上表.xlsx");
    let deck_name = loc("季度汇报.pptx", "q3-review.pptx", "四半期報告.pptx");
    let audio_name = loc("会议录音.m4a", "meeting-audio.m4a", "会議録音.m4a");
    let video_name = loc("宣传片.mp4", "promo-video.mp4", "紹介動画.mp4");
    let zip_name = loc("素材.zip", "assets.zip", "素材.zip");
    let script_name = loc("导出脚本.py", "export.py", "出力スクリプト.py");
    let memo_name = loc("备忘.txt", "notes.txt", "メモ.txt");
    let unknown_name = loc("未知格式.dat", "archive.dat", "不明形式.dat");
    let mine = serde_json::json!([
        {"path": format!("mine/{folder_projects}"), "name": folder_projects, "kind": "folder", "modified": 1789000000},
        {"path": report_path, "name": report_name, "kind": "page", "size": 4210},
        {"path": clients_path, "name": clients_name, "kind": "table", "size": 18300},
        {"path": format!("mine/{quote_name}"), "name": quote_name, "kind": "pdf", "size": 284000},
        {"path": format!("mine/{photo_name}"), "name": photo_name, "kind": "image", "size": 1520000},
        {"path": contract_path, "name": contract_name, "kind": "file", "size": 96000},
        {"path": format!("mine/{sales_name}"), "name": sales_name, "kind": "file", "size": 52000},
        {"path": format!("mine/{deck_name}"), "name": deck_name, "kind": "file", "size": 3400000},
        {"path": format!("mine/{audio_name}"), "name": audio_name, "kind": "file", "size": 8200000},
        {"path": format!("mine/{video_name}"), "name": video_name, "kind": "file", "size": 48000000},
        {"path": format!("mine/{zip_name}"), "name": zip_name, "kind": "file", "size": 12600000},
        {"path": format!("mine/{script_name}"), "name": script_name, "kind": "file", "size": 2100},
        {"path": format!("mine/{memo_name}"), "name": memo_name, "kind": "file", "size": 640},
        {"path": format!("mine/{unknown_name}"), "name": unknown_name, "kind": "file", "size": 7300},
    ]);
    s.space.listings.insert(
        "mine".into(),
        Ok((mine.as_array().cloned().unwrap_or_default(), true)),
    );
    if !at.is_empty() {
        s.space.trail = vec![("mine".into(), tr("我的资料"))];
    }
    let page = || serde_json::json!({"path": report_path, "name": report_name, "kind": "page"});
    match at {
        "trash" => {
            s.space.trail.clear();
            s.space.shown = Some(
                serde_json::json!({"path": "trash", "name": tr("回收站"), "kind": "trash", "fixed": true}),
            );
            let old_quote = loc("旧报价.pdf", "old-quote.pdf", "旧見積書.pdf");
            let draft_dir = loc("草稿", "Drafts", "下書き");
            s.space.trash = Some(Ok(vec![
                serde_json::json!({"id": "a1", "path": format!("mine/{old_quote}"), "name": old_quote, "kind": "pdf", "deleted": 1789000000}),
                serde_json::json!({"id": "a2", "path": format!("mine/{folder_projects}/{draft_dir}"), "name": draft_dir, "kind": "folder", "deleted": 1788900000}),
            ]));
        }
        "history" => {
            s.space.shown = Some(
                serde_json::json!({"path": report_path, "name": tr("历史"), "kind": "history",
                "fixed": true, "of": page()}),
            );
            let assistant = loc("小助手", "Assistant", "アシスタント");
            let computer = loc("电脑", "Desktop", "パソコン");
            s.space.versions = Some(Ok(vec![
                serde_json::json!({"id": "3", "at": 1789003600, "who": [assistant]}),
                serde_json::json!({"id": "2", "at": 1789000000, "who": [computer, "iPhone"]}),
                serde_json::json!({"id": "1", "at": 1788990000, "who": []}),
            ]));
        }
        // Three folders down, for the title's path; `deep-long` with names too long for it.
        "deep" | "deep-long" => {
            let at = if at == "deep" {
                loc(
                    "mine/项目/第三季度",
                    "mine/Projects/Q3",
                    "mine/プロジェクト/第3四半期",
                )
            } else {
                loc(
                    "mine/02_デザイン/05_ゲーム内ui/04_ゲーム内画面スクリーンショット",
                    "mine/02_design/05_in_game_ui/04_in_game_screen_captures_archive",
                    "mine/02_デザイン/05_ゲーム内ui/04_ゲーム内画面スクリーンショット",
                )
            };
            let osaka = loc("大阪.table", "osaka.table", "大阪.table");
            let tokyo = loc("东京.table", "tokyo.table", "東京.table");
            let summary = loc("总结.md", "summary.md", "まとめ.md");
            s.space.trail = trail_of(s, at);
            folder(
                s,
                at,
                serde_json::json!([
                    {"path": format!("{at}/{osaka}"), "name": osaka, "kind": "table", "size": 18300},
                    {"path": format!("{at}/{tokyo}"), "name": tokyo, "kind": "table", "size": 22100},
                    {"path": format!("{at}/{summary}"), "name": summary, "kind": "page", "size": 4210},
                ]),
            );
        }
        "bot" => {
            let at = "bots/fixture-main";
            s.space.trail = trail_of(s, at);
            s.space.listings.insert(
                at.into(),
                items(serde_json::json!([
                    fixed(&format!("{at}/outputs"), "成果物", "folder"),
                    fixed(&format!("{at}/persona"), "人格", "page"),
                    fixed(&format!("{at}/memory"), "记忆", "page"),
                    fixed(&format!("{at}/skills"), "技能", "folder"),
                ])),
            );
        }
        "search" => {
            let query = loc("合同", "contract", "契約");
            let mut edit = TextEdit::new(query);
            edit.focused = true;
            s.space.search = Some(edit);
            s.space.found = Some((
                query.into(),
                Ok(vec![
                    serde_json::json!({"path": contract_path, "name": contract_name, "kind": "file"}),
                    serde_json::json!({"path": report_path, "name": report_name, "kind": "page", "snippet": loc(
                        "本周和两家客户签了合同。",
                        "Signed contracts with two new clients this week.",
                        "今週、新たに 2 社のクライアントと契約を締結しました。",
                    )}),
                    serde_json::json!({"path": clients_path, "name": clients_name, "kind": "table", "snippet": loc(
                        "备注: 合同已寄出",
                        "Notes: contract mailed out",
                        "備考：契約書を送付済み",
                    )}),
                ]),
            ));
        }
        "select" | "select-move" | "select-delete" => {
            s.space.seen = Some("mine".into());
            s.space.enter_selection(Some(report_path.clone()));
            s.space.selected_paths.insert(clients_path.clone());
            s.space
                .insert_listing(format!("mine/{folder_projects}"), Ok((Vec::new(), true)));
            if at == "select-move" {
                s.panel = Some(BATCH_MOVE.into());
            } else if at == "select-delete" {
                s.space.batch_confirm_delete = true;
            }
        }
        _ => {}
    }
    crate::view::island_dock::fixture_show(s, BOOKMARK);
    if s.space.shown.as_ref().is_some_and(carded) {
        s.panel = Some(CARD.into());
    }
}

pub(crate) fn fixture_card(s: &mut State, item: Value) {
    fixture(s, "mine");
    s.space.shown = Some(item);
    s.panel = Some(CARD.into());
}

/// A scene's listing of a folder, for what sits beside the file open in it.
pub(crate) fn folder(s: &mut State, folder: &str, items: Value) {
    let items = items.as_array().cloned().unwrap_or_default();
    s.space
        .listings
        .insert(folder.to_owned(), Ok((items, true)));
}
