//! Display-only part of a quoted widget. Never persist the widget node or credentials.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetCard {
    pub kind: String,
    pub title: String,
    pub meta: String,
    pub target: String,
}

/// Additional snapshots travel with the original reply, in order. Only the
/// quoted markdown and the same public display fields as a single row cross
/// the wire. A source cannot contain another reply or any executable data.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetSource {
    pub card: WidgetCard,
    pub name: String,
    pub text: String,
}

impl WidgetSource {
    pub const LIMIT: usize = 8;
    const SEPARATOR: &'static str = "\n\n";

    pub fn valid_group(first: &str, additional: &[Self]) -> bool {
        additional.is_empty()
            || (additional.len() < Self::LIMIT
                && first.len()
                    + additional
                        .iter()
                        .map(|item| Self::SEPARATOR.len() + item.text.len())
                        .sum::<usize>()
                    <= 32_000
                && additional.iter().all(|item| {
                    item.name.len() <= 1024
                        && !item.name.contains(char::is_control)
                        && !item.text.trim().is_empty()
                        && !item.text.contains('\0')
                        && item.card.valid_for(&item.text)
                }))
    }

    /// API 3 peers without multi-source support accept selections up to 32,000
    /// bytes. The group limit includes the separators so no quote is clipped.
    pub fn selection(reply: &serde_json::Value) -> Option<serde_json::Value> {
        let sources = reply.get("sources")?.as_array().filter(|s| !s.is_empty())?;
        let mut text = reply["text"].as_str()?.to_owned();
        for item in sources {
            text.push_str(Self::SEPARATOR);
            text.push_str(item["text"].as_str()?);
        }
        let name = std::iter::once(reply)
            .chain(sources)
            .filter_map(|item| item["name"].as_str().filter(|name| !name.is_empty()))
            .collect::<Vec<_>>()
            .join(" · ");
        Some(serde_json::json!({"entry":0, "from":"selection", "text":text, "name":name}))
    }

    pub fn protected(&self, contains: impl Fn(&str) -> bool) -> bool {
        [
            &self.text,
            &self.name,
            &self.card.title,
            &self.card.meta,
            &self.card.target,
        ]
        .into_iter()
        .any(|part| contains(part))
    }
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
    fn every_valid_source_count_fits_an_api_3_selection_without_clipping() {
        let source = WidgetSource {
            card: WidgetCard {
                kind: "widget".into(),
                title: "B".into(),
                meta: String::new(),
                target: String::new(),
            },
            name: "Calendar".into(),
            text: "中".into(),
        };
        for n in 1..WidgetSource::LIMIT {
            let sources = vec![source.clone(); n];
            let first = "a".repeat(32_000 - (2 + source.text.len()) * n);
            assert!(WidgetSource::valid_group(&first, &sources));
            let reply = serde_json::json!({"text":first, "sources": sources});
            let plain = WidgetSource::selection(&reply).unwrap();
            let text = plain["text"].as_str().unwrap();
            assert_eq!(text.len(), 32_000);
            assert_eq!(text.matches("中").count(), n);
            assert!(!WidgetSource::valid_group(&(first + "x"), &sources));
            assert!(WidgetSource::selection(&plain).is_none());
        }
    }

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
