use super::*;

pub(super) type CheckEvidence = (String, bool, Option<i64>);
pub(super) type PullEvidence = (String, bool);

fn add_pull(pulls: &mut Vec<Value>, url: &str, secrets: &[String], verified: bool) {
    if !url.starts_with("https://github.com/") || redact_text(url, secrets) != url {
        return;
    }
    let item = if let Some(item) = pulls
        .iter_mut()
        .find(|pull| string(pull, "url").eq_ignore_ascii_case(url))
    {
        item
    } else {
        pulls.push(json!({"url": url}));
        pulls.last_mut().unwrap()
    };
    if verified {
        item["verified"] = json!(true);
    }
}

pub(super) fn build_result(
    raw_checks: Vec<CheckEvidence>,
    raw_pulls: Vec<PullEvidence>,
    delivered: Vec<Value>,
    secrets: &[String],
) -> Value {
    let mut pulls = Vec::new();
    for (url, verified) in raw_pulls {
        add_pull(&mut pulls, &url, secrets, verified);
    }
    let checks: Vec<Value> = raw_checks
        .into_iter()
        .map(|(command, passed, code)| {
            let command = redact_text(&command, secrets);
            match code {
                Some(code) => json!({"command": command, "passed": passed, "exit_code": code}),
                None => json!({"command": command, "passed": passed}),
            }
        })
        .collect();
    if delivered.is_empty() && pulls.is_empty() && checks.is_empty() {
        Value::Null
    } else {
        json!({"delivered": delivered, "pulls": pulls, "checks": checks})
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn collect(records: &[&Value], delivered: Vec<Value>, secrets: &[String]) -> Value {
    let artifacts =
        web_rules::collect_task_artifacts(records.iter().copied(), web_rules::WANT_RESULTS);
    build_result(artifacts.checks, artifacts.pulls, delivered, secrets)
}
