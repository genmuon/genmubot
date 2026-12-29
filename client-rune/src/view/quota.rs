//! Bootstrap entitlement item ownership and mobile platform flag.
use crate::model::State;

/// Whether the signed-in account keeps this look, such as one a redeem code gave it.
pub fn owns(s: &State, item: &str) -> bool {
    s.team().is_none()
        && s.boot["entitlements"]["items"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == item))
}

/// Phones show no upgrade buttons until Apple's in-app purchase is built.
pub const PHONE: bool = cfg!(any(target_os = "ios", target_os = "android"));

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn owns_reads_bootstrap_entitlement_items_for_personal_workbench() {
        let mut s = State {
            ready: true,
            fixture: true,
            ..State::default()
        };
        s.boot = json!({"entitlements": {"items": ["plan:appearance", "theme:wisteria"]}});
        assert!(owns(&s, "plan:appearance"));
        assert!(owns(&s, "theme:wisteria"));
        assert!(!owns(&s, "theme:unknown"));

        s.boot["team"] = json!({"user": "alice"});
        assert!(!owns(&s, "plan:appearance"));
    }
}
