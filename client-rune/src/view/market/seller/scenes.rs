//! The seller's forms, filled in for the market's headless scenes.

use super::*;

/// Headless scenes: one of the seller's forms, filled in.
pub(in crate::view::market) fn fixture(s: &mut State, page: &str) {
    match page {
        "publish" => {
            let Some(bot) = own_bots(s)
                .last()
                .and_then(|bot| bot["id"].as_str())
                .map(str::to_owned)
            else {
                return;
            };
            select_publish_bot(s, bot);
            let loc = |zh: &'static str, en: &'static str, ja: &'static str| {
                crate::fixtures::loc(s, zh, en, ja)
            };
            let summary = loc(
                "看 PR，挑出明显的 bug。",
                "Reviews PRs and catches clear bugs.",
                "PR を確認し、明白なバグを見つけます。",
            );
            let agents_md = loc(
                "看 PR，挑出明显的 bug 和不一致的写法。",
                "Review PRs for clear bugs and style inconsistencies.",
                "PR を確認し、明白なバグやスタイルの不整合を指摘します。",
            );
            let checklist_file = loc("审阅清单.md", "review-checklist.md", "レビュー項目.md");
            let checklist_body = loc(
                "先看改动范围，再看测试。",
                "Check the scope of changes first, then tests.",
                "まず変更範囲を確認し、次にテストを見ます。",
            );
            let routine_name = loc("每周提醒", "Weekly reminder", "毎週リマインダー");
            let routine_schedule = loc("每周一 9:00", "Mondays at 9:00", "毎週月曜 9:00");
            let routine_prompt = loc(
                "列出还没审阅的 PR。",
                "List PRs that haven't been reviewed yet.",
                "未レビューの PR を一覧にして。",
            );
            let island_name = loc("PR 看板", "PR Board", "PR ボード");
            s.market.seller.summary = TextEdit::new(summary);
            if let Some(Form::Publish(form)) = s.market.seller.form.as_mut() {
                form.preview_asked = Some(form.package.clone());
                form.preview = Some(
                    json!({"files": {"AGENTS.md": agents_md, checklist_file: checklist_body},
                    "routines": [{"name": routine_name, "schedule": routine_schedule, "prompt": routine_prompt}],
                    "islands": [island_name], "requests": {"network": true}, "secrets": []}),
                );
            }
        }
        "listing" => {
            let name = crate::fixtures::loc(s, "日报整理", "Daily Digest", "日報まとめ");
            open(
                s,
                Form::Listing(ListingDraft {
                    id: "sell-1".into(),
                    name: name.into(),
                    live: true,
                    blocked: false,
                    reason: None,
                    confirmation: None,
                }),
            );
        }
        "profile" => {
            open(
                s,
                Form::Profile(ProfileDraft {
                    avatar: String::new(),
                }),
            );
            s.market.seller.links[3] = TextEdit::new("https://github.com/example");
        }
        _ => {}
    }
}
