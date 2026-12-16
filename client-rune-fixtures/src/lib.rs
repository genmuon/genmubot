//! Pure `State` fixture builders shared with downstream UI test suites without activating
//! `genmubot-rune/fixtures` during test builds.
use genmubot_rune as rune_app;

mod shared;

pub use shared::{
    StateExt, chat, ed, loc, loc_lang, mail_inbox, mail_letter, mail_signin, member_team_github,
    member_team_github_pull, models, providers, team_boot, team_boot_me, usage_empty, vault_items,
    vault_items_for,
};

pub fn settings(s: &mut rune_app::model::State) {
    shared::settings_base(s);
}

pub fn signed_in_genmu(s: &mut rune_app::model::State) {
    shared::signed_in_genmu_with(s, settings);
}

pub fn owned_teams(s: &mut rune_app::model::State) {
    shared::owned_teams_with(s, settings);
}

pub fn owned_teams_servers(s: &mut rune_app::model::State) {
    shared::owned_teams_servers_with(s, owned_teams);
}
