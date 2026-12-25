//! The Responses wire format shares the OpenAI transport, tool loop and local history.
//! Only the current call chain needs opaque reasoning. Never put it in chat events.
use super::{
    in_stream_error, scrub_text, truncate_utf8, CallError, ContentBlock, OpenAiStream,
    OpenAiToolCallAcc, Step, MAX_ERROR_MSG_BYTES,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug)]
enum ReplaySlot {
    Reasoning(Value),
    Message,
    Call(String),
}

#[derive(Clone, Debug, Default)]
struct StepReplay {
    slots: Vec<ReplaySlot>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Reasoning {
    steps: Vec<StepReplay>,
    by_call: BTreeMap<String, usize>,
    by_text: Vec<(String, usize)>,
}

fn sanitize_reasoning_item(mut item: Value) -> Value {
    if let Some(obj) = item.as_object_mut() {
        obj.remove("status");
    }
    item
}

impl Reasoning {
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn insert(&mut self, call_id: String, items: Vec<Value>) {
        let mut slots: Vec<ReplaySlot> = items
            .into_iter()
            .map(|item| ReplaySlot::Reasoning(sanitize_reasoning_item(item)))
            .collect();
        slots.push(ReplaySlot::Call(call_id.clone()));
        let idx = self.steps.len();
        self.steps.push(StepReplay { slots });
        self.by_call.insert(call_id, idx);
    }

    fn record_step(&mut self, slots: Vec<ReplaySlot>, call_ids: &[String], text: &str) {
        if !slots.iter().any(|s| matches!(s, ReplaySlot::Reasoning(_))) {
            return;
        }
        let idx = self.steps.len();
        self.steps.push(StepReplay { slots });
        if call_ids.is_empty() {
            self.by_text.push((text.to_owned(), idx));
        } else {
            for cid in call_ids {
                self.by_call.insert(cid.clone(), idx);
            }
        }
    }

    fn find_step(&self, step: &Step) -> Option<&StepReplay> {
        for block in &step.assistant {
            if let ContentBlock::ToolUse { id, .. } = block {
                if let Some(&idx) = self.by_call.get(id) {
                    return self.steps.get(idx);
                }
            }
        }
        let mut combined_text = String::new();
        for block in &step.assistant {
            if let ContentBlock::Text { text, .. } = block {
                combined_text.push_str(text);
            }
        }
        self.by_text
            .iter()
            .rev()
            .find(|(t, _)| t == &combined_text)
            .and_then(|&(_, idx)| self.steps.get(idx))
    }
}

pub(super) fn input_parts(parts: &mut [Value]) {
    for part in parts {
        match part["type"].as_str() {
            Some("image_url") => {
                part["type"] = "input_image".into();
                part["image_url"] = part["image_url"]["url"].take();
            }
            Some("file") => {
                *part = part["file"].take();
                part["type"] = "input_file".into();
            }
            _ => part["type"] = "input_text".into(),
        }
    }
}

pub(super) fn push_step(input: &mut Vec<Value>, step: &Step, replay: Option<&Reasoning>) {
    if let Some(sr) = replay.and_then(|r| r.find_step(step)) {
        let has_message_slot = sr.slots.iter().any(|s| matches!(s, ReplaySlot::Message));
        if !has_message_slot {
            for block in &step.assistant {
                if let ContentBlock::Text { text, .. } = block {
                    input.push(json!({"role":"assistant","content":text}));
                }
            }
        }
        let mut emitted_text = !has_message_slot;
        let mut emitted_calls = HashSet::new();
        for slot in &sr.slots {
            match slot {
                ReplaySlot::Reasoning(item) => input.push(item.clone()),
                ReplaySlot::Message => {
                    if !emitted_text {
                        emitted_text = true;
                        for block in &step.assistant {
                            if let ContentBlock::Text { text, .. } = block {
                                input.push(json!({"role":"assistant","content":text}));
                            }
                        }
                    }
                }
                ReplaySlot::Call(cid) => {
                    if let Some(ContentBlock::ToolUse {
                        id,
                        name,
                        input: args,
                        ..
                    }) = step
                        .assistant
                        .iter()
                        .find(|b| matches!(b, ContentBlock::ToolUse { id, .. } if id == cid))
                    {
                        emitted_calls.insert(id.as_str());
                        input.push(json!({
                            "type":"function_call",
                            "call_id":id,
                            "name":name,
                            "arguments":args.to_string()
                        }));
                    }
                }
            }
        }
        for block in &step.assistant {
            if let ContentBlock::ToolUse {
                id,
                name,
                input: args,
                ..
            } = block
            {
                if !emitted_calls.contains(id.as_str()) {
                    input.push(json!({
                        "type":"function_call",
                        "call_id":id,
                        "name":name,
                        "arguments":args.to_string()
                    }));
                }
            }
        }
    } else {
        for block in &step.assistant {
            match block {
                ContentBlock::Text { text, .. } => {
                    input.push(json!({"role":"assistant","content":text}))
                }
                ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. } => {}
                ContentBlock::ToolUse {
                    id,
                    name,
                    input: args,
                    ..
                } => {
                    input.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()}));
                }
            }
        }
    }
    for result in &step.tool_results {
        input.push(json!({"type":"function_call_output","call_id":result.tool_use_id,"output":result.content}));
    }
}

impl OpenAiStream {
    fn extract_response_output(
        &mut self,
        out_events: &mut Vec<Value>,
        response: &mut Value,
        replay: &mut Reasoning,
        require_output: bool,
    ) -> Result<(), CallError> {
        self.record_usage(&response["usage"]);
        let Some(items) = response["output"].as_array_mut() else {
            return if require_output {
                Err(CallError::Other(
                    "API Error: missing response output".into(),
                ))
            } else {
                Ok(())
            };
        };
        let mut slots = Vec::new();
        let mut call_ids = Vec::new();
        let mut saw_message_slot = false;
        let mut text = String::new();
        let mut refusal = String::new();
        for (index, item) in items.iter_mut().enumerate() {
            match item["type"].as_str() {
                Some("reasoning") if item["encrypted_content"].is_string() => {
                    slots.push(ReplaySlot::Reasoning(sanitize_reasoning_item(item.take())));
                }
                Some("function_call") => {
                    let raw_id = item["call_id"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let raw_name = item["name"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if !require_output && (raw_id.is_none() || raw_name.is_none()) {
                        // Incomplete max_output_tokens response cut off the tool call before name/id.
                        continue;
                    }
                    let id = raw_id.ok_or_else(|| {
                        CallError::Other("API Error: missing function call_id".into())
                    })?;
                    let name = raw_name.ok_or_else(|| {
                        CallError::Other("API Error: missing function name".into())
                    })?;
                    let arguments = match item["arguments"].as_str() {
                        Some(s) => s.to_owned(),
                        None if !require_output => String::new(),
                        None => {
                            return Err(CallError::Other(
                                "API Error: missing function arguments".into(),
                            ))
                        }
                    };
                    slots.push(ReplaySlot::Call(id.clone()));
                    call_ids.push(id.clone());
                    self.calls.insert(
                        index as u64,
                        OpenAiToolCallAcc {
                            id,
                            name,
                            arguments,
                        },
                    );
                }
                Some("message") => {
                    let mut message_had_text = !self.text.is_empty();
                    for part in item["content"].as_array().into_iter().flatten() {
                        if self.text.is_empty() {
                            if let Some(t) = part["text"].as_str() {
                                if !t.is_empty() {
                                    message_had_text = true;
                                }
                                text.push_str(t);
                            }
                        }
                        if self.refusal.is_empty() {
                            if let Some(r) = part["refusal"].as_str() {
                                refusal.push_str(r);
                            }
                        }
                    }
                    if message_had_text && !saw_message_slot {
                        saw_message_slot = true;
                        slots.push(ReplaySlot::Message);
                    }
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            self.push_delta("text", &text, out_events);
        }
        if !self.text.is_empty() && !saw_message_slot {
            // Streamed output_text deltas arrived without a final `message` output item.
            slots.insert(0, ReplaySlot::Message);
        }
        replay.record_step(slots, &call_ids, &self.text);
        if !refusal.is_empty() {
            self.refusal.push_str(&refusal);
        }
        Ok(())
    }

    /// Only the completed response (or max_output_tokens partial response with output)
    /// can authorize a tool call. Argument deltas and output_item.done events can precede
    /// an interruption or a failed response.
    pub(super) fn response_event(
        &mut self,
        out_events: &mut Vec<Value>,
        mut event: Value,
        replay: &mut Reasoning,
        api_key: &str,
    ) -> Result<bool, CallError> {
        let piece = event["delta"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("response.output_text.delta") => self.push_delta("text", piece, out_events),
            Some("response.reasoning_summary_text.delta") => {
                self.push_delta("thinking", piece, out_events)
            }
            Some("response.refusal.delta") => self.refusal.push_str(piece),
            Some(kind @ ("response.incomplete" | "response.failed" | "error")) => {
                let reason = event
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str);
                if kind == "response.incomplete" && reason == Some("max_output_tokens") {
                    self.extract_response_output(
                        out_events,
                        &mut event["response"],
                        replay,
                        false,
                    )?;
                    if !self.text.is_empty() || !self.calls.is_empty() {
                        self.truncated = true;
                        return Ok(true);
                    }
                }
                let detail = event
                    .pointer("/response/error/message")
                    .or_else(|| event.pointer("/response/incomplete_details/reason"))
                    .or_else(|| event.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("response not completed");
                let reason = truncate_utf8(&scrub_text(detail, api_key), MAX_ERROR_MSG_BYTES);
                let error = event.pointer("/response/error").unwrap_or(&event);
                return Err(in_stream_error(error, &reason));
            }
            Some("response.completed") => {
                let response = &mut event["response"];
                if response["status"].as_str() != Some("completed") {
                    return Err(CallError::Other("API Error: response not completed".into()));
                }
                self.extract_response_output(out_events, response, replay, true)?;
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
