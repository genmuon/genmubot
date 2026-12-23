//! The Responses wire format shares the OpenAI transport, tool loop and local history.
//! Only the current call chain needs opaque reasoning. Never put it in chat events.
use super::{
    in_stream_error, scrub_text, truncate_utf8, CallError, ContentBlock, OpenAiStream,
    OpenAiToolCallAcc, Step, MAX_ERROR_MSG_BYTES,
};
use crate::bridge_shared::EventSink;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) type Reasoning = BTreeMap<String, Vec<Value>>;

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
                if let Some(items) = replay.and_then(|r| r.get(id)) {
                    input.extend_from_slice(items);
                }
                input.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()}));
            }
        }
    }
    for result in &step.tool_results {
        input.push(json!({"type":"function_call_output","call_id":result.tool_use_id,"output":result.content}));
    }
}

impl OpenAiStream {
    async fn extract_response_output(
        &mut self,
        out: &mut dyn EventSink,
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
        let mut reasoning = Vec::new();
        let mut text = String::new();
        let mut refusal = String::new();
        for (index, item) in items.iter_mut().enumerate() {
            match item["type"].as_str() {
                Some("reasoning") if item["encrypted_content"].is_string() => {
                    reasoning.push(item.take())
                }
                Some("function_call") => {
                    let field = |key: &str| {
                        item[key]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                CallError::Other(format!("API Error: missing function {key}"))
                            })
                    };
                    let id = field("call_id")?;
                    let arguments =
                        item["arguments"]
                            .as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                CallError::Other("API Error: missing function arguments".into())
                            })?;
                    if !reasoning.is_empty() {
                        replay.insert(id.clone(), std::mem::take(&mut reasoning));
                    }
                    self.calls.insert(
                        index as u64,
                        OpenAiToolCallAcc {
                            id,
                            name: field("name")?,
                            arguments,
                        },
                    );
                }
                Some("message") => {
                    for part in item["content"].as_array().into_iter().flatten() {
                        if self.text.is_empty() {
                            if let Some(t) = part["text"].as_str() {
                                text.push_str(t);
                            }
                        }
                        if self.refusal.is_empty() {
                            if let Some(r) = part["refusal"].as_str() {
                                refusal.push_str(r);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            self.emit_delta(out, "text", &text).await?;
        }
        if !refusal.is_empty() {
            self.refusal.push_str(&refusal);
        }
        Ok(())
    }

    /// Only the completed response (or max_output_tokens partial response with output)
    /// can authorize a tool call. Argument deltas and output_item.done events can precede
    /// an interruption or a failed response.
    pub(super) async fn response_event(
        &mut self,
        out: &mut dyn EventSink,
        mut event: Value,
        replay: &mut Reasoning,
        api_key: &str,
    ) -> Result<bool, CallError> {
        let piece = event["delta"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("response.output_text.delta") => self.emit_delta(out, "text", piece).await?,
            Some("response.reasoning_summary_text.delta") => {
                self.emit_delta(out, "thinking", piece).await?
            }
            Some("response.refusal.delta") => self.refusal.push_str(piece),
            Some("response.incomplete") => {
                let incomplete_reason = event
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str);
                if incomplete_reason == Some("max_output_tokens") {
                    self.extract_response_output(out, &mut event["response"], replay, false)
                        .await?;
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
            Some("response.failed" | "error") => {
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
                self.extract_response_output(out, response, replay, true)
                    .await?;
                if self.text.is_empty() && self.calls.is_empty() && self.refusal.is_empty() {
                    return Err(CallError::Other("API Error: empty response output".into()));
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
