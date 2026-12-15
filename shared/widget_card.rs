//! Display-only part of a quoted widget. Never persist the widget node or credentials.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetCard {
    pub kind: String,
    pub title: String,
    pub meta: String,
    pub target: String,
}

impl WidgetCard {
    /// A live jump can only refer to an entire link in a quoted connector row.
    pub fn matches_row(&self, text: &str) -> bool {
        if self.target.is_empty() {
            return true;
        }
        if self.target.len() > 4096
            || !self.target.starts_with("https://")
            || self.target.contains(char::is_whitespace)
        {
            return false;
        }
        text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("- [")
                .and_then(|row| row.rsplit_once("]("))
                .and_then(|(_, link)| link.strip_prefix(&self.target))
                .is_some_and(|rest| rest == ")" || rest.starts_with(") · "))
        })
    }

    pub fn valid_for(&self, text: &str) -> bool {
        matches!(
            self.kind.as_str(),
            "github"
                | "team-github"
                | "notion"
                | "team-notion"
                | "calendar"
                | "team-calendar"
                | "mail"
                | "widget"
        ) && self.title.len() <= 1024
            && self.meta.len() <= 1024
            && ![&self.title, &self.meta, &self.target]
                .iter()
                .any(|s| s.contains(char::is_control))
            && self.matches_row(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shorter_pr_number_cannot_capture_a_longer_one() {
        let mut card = WidgetCard {
            kind: "github".into(),
            title: "Docs".into(),
            meta: "".into(),
            target: "https://github.com/example/project/pull/2".into(),
        };
        let text = "GitHub\n- [Docs](https://github.com/example/project/pull/27) · #27";
        assert!(!card.valid_for(text));
        card.target.push('7');
        assert!(card.valid_for(text));
        assert!(!card.valid_for(&card.target));
    }
}
