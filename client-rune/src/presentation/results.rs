use super::*;

fn add_pull(pulls: &mut Vec<Value>, url: &Value, secrets: &[String], verified: bool) {
    let Some(url) = url.as_str() else { return };
    if !url.starts_with("https://github.com/") || redact_text(url, secrets) != url {
        return;
    }
    let item = if let Some(item) = pulls
        .iter_mut()
        .find(|pull| string(pull, "url").eq_ignore_ascii_case(url))
    {
        item
    } else {
        pulls.push(json!({"url":url}));
        pulls.last_mut().unwrap()
    };
    if verified {
        item["verified"] = json!(true);
    }
}

pub(super) fn collect(records: &[&Value], delivered: Vec<Value>, secrets: &[String]) -> Value {
    let mut checks = Vec::new();
    let mut pulls = Vec::new();
    let mut calls = HashMap::new();
    let mut seen = HashSet::new();
    for entry in records {
        let event = &entry["event"];
        if let Some(id) = entry["id"].as_i64()
            && !seen.insert(id)
        {
            continue;
        }
        let data = &event["data"];
        match string(event, "kind") {
            "running" | "fallback" => calls.clear(),
            "tool_result" | "connector_action_finished" => {
                if matches!(data["status"].as_str(), Some("succeeded" | "executed")) {
                    add_pull(&mut pulls, &data["result_pull"], secrets, true);
                }
            }
            "output" => match string(data, "type") {
                "item.completed" if data["item"]["type"] == "command_execution" => {
                    let result = &data["item"]["result_evidence"];
                    if let (Some(command), Some(passed), Some(code)) = (
                        result["check"].as_str(),
                        result["passed"].as_bool(),
                        result["exit_code"].as_i64(),
                    ) {
                        checks.push(json!({"command":redact_text(command, secrets), "passed":passed, "exit_code":code}));
                    }
                    add_pull(&mut pulls, &result["pull"], secrets, false);
                }
                "assistant" | "user" => {
                    for block in data["message"]["content"].as_array().into_iter().flatten() {
                        match string(block, "type") {
                            "tool_use" if data["type"] == "assistant" => {
                                if let (Some(id), Some(command)) =
                                    (block["id"].as_str(), block["result_check"].as_str())
                                {
                                    calls.insert(id, command);
                                }
                            }
                            "tool_result" if data["type"] == "user" => {
                                if let (Some(id), Some(failed)) =
                                    (block["tool_use_id"].as_str(), block["is_error"].as_bool())
                                    && let Some(command) = calls.remove(id)
                                {
                                    checks.push(json!({"command":redact_text(command, secrets), "passed":!failed}));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    if delivered.is_empty() && pulls.is_empty() && checks.is_empty() {
        Value::Null
    } else {
        json!({"delivered":delivered, "pulls":pulls, "checks":checks})
    }
}
