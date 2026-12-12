//! The buyer's forms, as the market's headless scenes open them.

use super::*;

/// Headless scenes: one of the buyer's forms, opened the way its button does.
pub(in crate::view::market) fn fixture(s: &mut State, page: &str) {
    match page {
        "buy" => {
            let item = s.market.listing.clone();
            open(
                s,
                Form::Buy {
                    id: str_at(&item, "id").into(),
                    name: str_at(&item, "name").into(),
                },
            );
        }
        "install" => {
            if let Some(license) = array(&s.market.account, "licenses").first().cloned() {
                open_install(s, &license);
            }
        }
        "review" => {
            open(
                s,
                Form::Review {
                    id: "travel".into(),
                },
            );
            s.market.purchase.good = Some(true);
            s.market.purchase.input = TextEdit::new(crate::fixtures::loc(
                s,
                "排得很合理，省了很多时间。",
                "Well-paced itinerary that saved me hours of planning.",
                "無理のない行程で、準備時間を大きく節約できました。",
            ));
        }
        _ => {}
    }
}
