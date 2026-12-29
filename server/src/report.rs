//! The cat's problem report. The cat drafts it, the owner reads the card and says send, and only
//! then does it go to the report receiver. The draft is the cat's own words: nothing here reads the
//! chat, the logs or a file, and the version and system are the server's to say, not the cat's.
use super::*;
use crate::connectors::Request as ConnectorRequest;

pub const CONNECTOR: &str = "report";
pub const TOOL: &str = "report_problem";

#[cfg(test)]
thread_local! {
    /// Per thread, so tests running side by side each reach their own receiver.
    static TEST_RECEIVER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn receiver() -> String {
    #[cfg(test)]
    if let Some(base) = TEST_RECEIVER.with(|base| base.borrow().clone()) {
        return base;
    }
    std::env::var("GENMUBOT_REPORT_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "https://report.genmubot.com".into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    summary: String,
    #[serde(default)]
    steps: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    actual: String,
    #[serde(default)]
    error: String,
}

/// Keys and home folders come out before the owner sees the card, so the card is what is sent.
/// The receiver counts UTF-16 units and takes no control characters but tabs and line breaks.
fn tidy(text: &str, limit: usize, one_line: bool) -> String {
    let plain: String = text
        .chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' if !one_line => c,
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let text = crash::without_homes(&upgrade::without_secrets(plain.trim()), &crash::homes());
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= limit
        })
        .collect()
}

/// What the owner is shown and, on their yes, exactly what goes.
pub fn draft(c: &Connection, arguments: Value) -> Result<ConnectorRequest, String> {
    let draft: Draft =
        serde_json::from_value(arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
    let summary = tidy(&draft.summary, 200, true);
    if summary.is_empty() {
        return Err("Give a one-line summary of the problem".into());
    }
    let mut body = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "summary": summary,
    });
    if let Some((code, _)) = settings::language(c) {
        body["language"] = json!(code);
    }
    for (name, text) in [
        ("steps", draft.steps),
        ("expected", draft.expected),
        ("actual", draft.actual),
        ("error", draft.error),
    ] {
        let text = tidy(&text, 1500, false);
        if !text.is_empty() {
            body[name] = json!(text);
        }
    }
    Ok(ConnectorRequest {
        connector: CONNECTOR.into(),
        method: "POST".into(),
        path: "/report".into(),
        query: Default::default(),
        body: Some(body),
    })
}

/// Runs on the owner's yes, with the stored request and nothing else.
pub async fn send(request: &ConnectorRequest) -> Result<Value, String> {
    let sent = crate::http_client::shared()
        .post(format!("{}{}", receiver(), request.path))
        .timeout(std::time::Duration::from_secs(15))
        .json(&request.body)
        .send()
        .await
        .map_err(|_| "Could not reach the report receiver")?;
    let status = sent.status();
    if status.is_success() {
        Ok(json!({"status": status.as_u16()}))
    } else {
        Err(format!("The report receiver answered {}", status.as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Access;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A cat with a running task, and another bot with one.
    async fn fixture() -> (App, tempfile::TempDir, String) {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tm','m','p','running','km');").unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
        let claim = serde_json::from_value(json!({"name": "小猫"})).unwrap();
        let cat = cat::claim(State(a.clone()), Json(claim)).await.unwrap().0;
        let cat = cat["id"].as_str().unwrap().to_owned();
        a.db.lock().unwrap().execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('tc',?1,'p','running','kc')",
            [&cat],
        ).unwrap();
        (a, d, cat)
    }
    fn pending(a: &App) -> Vec<(String, String, String)> {
        let c = a.db.lock().unwrap();
        let mut q = c
            .prepare("SELECT id,payload_hash,request FROM connector_actions WHERE connector='report' AND status='pending'")
            .unwrap();
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }
    /// Answers one request with `status` and hands back what was asked.
    async fn receiver_once(status: u16) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let read = stream.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&request);
                let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let length = head
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")?
                                .parse()
                                .ok()
                        })
                        .unwrap_or(0);
                    body.len() >= length
                });
                if whole || read == 0 {
                    break;
                }
            }
            let reply =
                format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            stream.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (base, asked)
    }

    #[test]
    fn a_draft_carries_the_servers_facts_and_no_keys_or_home_folders() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        settings::set(&c, "language", "ja").unwrap();
        let home = std::env::home_dir().unwrap();
        let request = draft(
            &c,
            json!({
                "summary": format!("  邮箱挂件打不开\n第二行 {}  ", home.join("信.txt").display()),
                "steps": "1. 点邮箱\n2. 等\u{7}",
                "error": concat!("401 Authorization: Bearer sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz0123456789"),
                "expected": "",
            }),
        )
        .unwrap();
        let body = request.body.unwrap();
        assert_eq!(
            (request.method.as_str(), request.path.as_str()),
            ("POST", "/report")
        );
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(body["language"], "ja");
        assert_eq!(body["summary"], "邮箱挂件打不开 第二行 ~/信.txt");
        assert_eq!(body["steps"], "1. 点邮箱\n2. 等");
        let error = body["error"].as_str().unwrap();
        assert!(
            error.starts_with("401 ") && !error.contains("sk-ant-"),
            "{error}"
        );
        // Only what the receiver takes, and nothing for a field left empty.
        let mut names: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        names.sort();
        assert_eq!(
            names,
            ["error", "language", "os", "steps", "summary", "version"]
        );
        let long = draft(
            &c,
            json!({"summary": "😀".repeat(150), "actual": "字".repeat(2000)}),
        )
        .unwrap()
        .body
        .unwrap();
        assert_eq!(
            long["summary"].as_str().unwrap().encode_utf16().count(),
            200
        );
        assert_eq!(long["actual"].as_str().unwrap().chars().count(), 1500);
        // The cat names neither the version nor anything the receiver has no place for.
        assert!(draft(&c, json!({"summary": "x", "version": "9.9.9"})).is_err());
        assert!(draft(&c, json!({"summary": " \n "})).is_err());
    }

    #[tokio::test]
    async fn only_the_cat_drafts_and_nothing_leaves_before_the_owner_says_send() {
        let (a, _d, cat) = fixture().await;
        let report = json!({"summary": "邮箱挂件打不开", "actual": "一直转圈"});
        let other = bot_tools::executor(
            a.clone(),
            "m".into(),
            "tm".into(),
            Access::Full,
            None,
            true,
            None,
        );
        assert!(other(TOOL.into(), report.clone()).await.is_err());
        // Nor by the door the connectors use.
        let forged =
            json!({"connector": CONNECTOR, "method": "POST", "path": "/report", "body": report});
        assert!(other("connector_request".into(), forged).await.is_err());
        assert!(pending(&a).is_empty());

        let run = bot_tools::executor(
            a.clone(),
            cat.clone(),
            "tc".into(),
            Access::Workspace,
            Some(vec![]),
            true,
            None,
        );
        let first = run(TOOL.into(), report.clone()).await.unwrap();
        assert_eq!(first["status"], "pending_approval");
        // A second draft takes the first one's place: one problem, one card.
        let again = json!({"summary": "邮箱挂件打不开", "actual": "转圈超过一分钟"});
        run(TOOL.into(), again).await.unwrap();
        let waiting = pending(&a);
        assert_eq!(waiting.len(), 1);
        let (id, hash, stored) = waiting[0].clone();
        assert_ne!(first["action_id"], id.as_str());

        let (base, asked) = receiver_once(204).await;
        TEST_RECEIVER.set(Some(base));
        // No standing yes is on offer, and asking for one changes nothing.
        let shown = approvals::in_thread(&a, &a.db.lock().unwrap(), &cat, "").unwrap();
        assert!(shown.iter().all(|action| action.get("standing").is_none()));
        let decision =
            serde_json::from_value(json!({"payload_hash": hash, "always": true})).unwrap();
        let sent = approvals::approve(State(a.clone()), Path(id), Json(decision))
            .await
            .unwrap()
            .0;
        assert_eq!(sent["status"], "executed");
        let asked = asked.await.unwrap();
        assert!(asked.starts_with("POST /report HTTP/1.1"), "{asked}");
        // What went is the stored request's body, the one the card showed.
        let stored: Value = serde_json::from_str(&stored).unwrap();
        let went: Value = serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(went, stored["body"]);
        assert_eq!(went["actual"], "转圈超过一分钟");
        let grants: i64 =
            a.db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM connector_grants", [], |r| r.get(0))
                .unwrap();
        assert_eq!(grants, 0);
    }

    #[tokio::test]
    async fn a_report_the_receiver_refuses_is_a_failure_the_card_can_show() {
        let (base, _asked) = receiver_once(429).await;
        TEST_RECEIVER.set(Some(base));
        let request = draft(
            &Connection::open_in_memory().unwrap(),
            json!({"summary": "x"}),
        );
        // No settings table: the language is simply left out.
        let refused = send(&request.unwrap()).await;
        assert_eq!(refused.unwrap_err(), "The report receiver answered 429");
    }
}
