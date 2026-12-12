//! The market's headless scenes: the sample shop, and the widget open on one of its pages.
//! Scenes have no backend, so the scene poll fills what the reads would.

use super::*;

pub(crate) fn fixture_page(s: &mut State, page: &str) {
    s.backend_session = Some(7);
    s.market.session = Some(7);
    s.market.status_sent = true;
    s.market.account_sent = true;
    s.market.catalog_sent = true;
    s.stage.market = sheet::ASSISTANTS;
    s.stage.open = Some(crate::view::stage::MARKET);
    // A narrow card shows the page itself, not its list of pages, for every scene but the first.
    s.stage.reading = !page.is_empty();
    if matches!(page, "detail" | "buy" | "review") {
        s.market.select("travel");
        s.market.listing_sent = true;
    }
    serve(s);
    match page {
        "detail" | "buy" | "review" => purchase::scenes::fixture(s, page),
        "owned" | "install" => {
            s.market.tab = Tab::Owned;
            purchase::scenes::fixture(s, page);
        }
        "selling" | "publish" | "listing" | "profile" => {
            s.market.tab = Tab::Selling;
            seller::scenes::fixture(s, page);
        }
        _ => {}
    }
}

/// What the reads would bring, from the sample shop: the catalog and account once the widget
/// is open, and the detail of the listing picked. The scene poll calls it every frame.
pub(crate) fn serve(s: &mut State) -> bool {
    if !sheet::shown(s) || s.stage.market != sheet::ASSISTANTS {
        return false;
    }
    let market = &mut s.market;
    let empty = market.connected.is_none();
    let picked = market.selected.is_some() && market.listing.is_null();
    if !empty && !picked {
        return false;
    }
    let sample = crate::fixtures::market_sample(&s.language);
    if empty {
        market.connected = Some(true);
        market.account = sample["me"].clone();
        market.catalog = sample["listings"]["listings"].as_array().cloned();
    }
    if let Some(id) = market.selected.clone().filter(|_| picked) {
        let mut detail = sample["detail"].clone();
        detail["id"] = id.into();
        market.listing = detail;
    }
    true
}
