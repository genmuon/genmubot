use crate::model::State;
use rune::{El, el};
use serde_json::Value;

pub(super) fn available(provider: &Value) -> bool {
    provider["enabled"] == true && provider["id"].as_str().is_some_and(|id| !id.is_empty())
}

pub(super) fn valid_code(code: &str) -> bool {
    !code.trim().is_empty() && code.len() <= 2048 && !code.chars().any(char::is_control)
}

// Provider marks rasterized at 96px on a transparent ground.
const GOOGLE: &[u8] = include_bytes!("google.png");
const APPLE: &[u8] = include_bytes!("apple.png");

pub(super) fn logo(s: &State, provider: &str) -> El {
    match provider {
        "google" => super::picture(s, "onboarding-google", GOOGLE, 20.0),
        "apple" => super::picture(s, "onboarding-apple", APPLE, 20.0),
        _ => el().a11y_hidden(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_owner_primary_tutorial_can_choose_any_enabled_host_provider() {
        assert!(available(&json!({"id":"claude","enabled":true})));
        assert!(available(&json!({"id":"codex","enabled":true})));
        assert!(!available(&json!({"id":"claude","enabled":false})));
        assert!(!available(&json!({"id":"","enabled":true})));
    }

    #[test]
    fn authorization_codes_follow_the_existing_cli_stdin_limits() {
        assert!(valid_code("synthetic-code"));
        for value in ["", "   ", "code\nnext", "code\u{0}"] {
            assert!(!valid_code(value));
        }
        assert!(!valid_code(&"a".repeat(2049)));
    }
}
