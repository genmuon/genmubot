//! A provider can reuse message IDs after a model handoff. Chat and its
//! shortcuts must split snapshots at the same boundary.
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub(crate) struct RunModel<'a> {
    pub(crate) phase: usize,
    pub(super) provider: Option<&'a Value>,
    pub(super) vendor: Option<&'a Value>,
    pub(super) model: Option<&'a Value>,
    pub(super) execution_node: Option<&'a Value>,
}

impl<'a> RunModel<'a> {
    pub(crate) fn observe(&mut self, kind: &str, data: &'a Value) {
        let fallback = kind == "fallback";
        if !fallback && kind != "running" {
            return;
        }
        let provider = data
            .get("provider")
            .filter(|value| value.is_string())
            .or_else(|| data.get("to").filter(|value| fallback && value.is_string()));
        let field = |key| {
            data.get(key)
                .filter(|value| value.is_string() || value.is_null())
        };
        let next = Self {
            phase: self.phase,
            provider,
            vendor: field("vendor"),
            model: field("model"),
            // A model handoff stays on the computer selected when this turn started.
            execution_node: field("execution_node").or(self.execution_node),
        };
        let changed = [
            (self.provider, next.provider),
            (self.vendor, next.vendor),
            (self.model, next.model),
        ]
        .into_iter()
        .any(|(before, after)| matches!((before, after), (Some(a), Some(b)) if a != b));
        // Old fallback records only have 'from' and 'to', even when the start isn't in history.
        let legacy_change = self.provider.is_none()
            && fallback
            && ((data["from"].is_string() && provider.is_some_and(|to| &data["from"] != to))
                || data["from_vendor"].as_str().unwrap_or("")
                    != data["to_vendor"].as_str().unwrap_or(""));
        if changed || legacy_change {
            *self = Self {
                phase: self.phase + 1,
                ..next
            };
        } else {
            self.provider = next.provider.or(self.provider);
            self.vendor = next.vendor.or(self.vendor);
            self.model = next.model.or(self.model);
            self.execution_node = next.execution_node;
        }
    }
}
