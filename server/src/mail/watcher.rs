//! Background inbox polling and assistant delivery for connected mailboxes.
use super::*;

/// New letters in an inbox go to that mailbox's own assistant, a few at a time: it says what is
/// worth saying, or nothing. Revoking its mailbox, or deleting it, stops this.
/// Known limit: polled every two minutes; IMAP IDLE if that turns out too slow.
pub fn spawn_watch(a: App) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(120)).await;
            if a.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            prune_idle();
            if !a.accepting_work() || !a.hooks.policy().connector_allowed(&a, CONNECTOR) {
                continue;
            }
            for m in accounts(&a.connectors.store) {
                if let Some(island) = m["id"].as_str() {
                    // A mailbox that cannot be reached now, or stops answering, is asked again
                    // next time; it holds up none of the others.
                    let _ = tokio::time::timeout(2 * WAIT, watch(&a, island)).await;
                }
            }
        }
    });
}
pub(super) const WATCH_SIGN_IN: [&str; 8] = [
    "address",
    "user",
    "password",
    "protocol",
    "in_host",
    "in_port",
    "google",
    "microsoft",
];

pub(super) struct WatchBinding {
    sign_in: BTreeMap<String, String>,
    bot: String,
    watched: Option<String>,
}
impl WatchBinding {
    pub(super) fn from_fields(fields: &BTreeMap<String, String>) -> Option<Self> {
        fields.get("password")?;
        Some(Self {
            sign_in: WATCH_SIGN_IN
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), fields.get(key)?.clone())))
                .collect(),
            bot: fields.get("bot")?.clone(),
            watched: fields.get("watched").cloned(),
        })
    }

    pub(super) fn is_current(
        &self,
        a: &crate::App,
        c: &Connection,
        island: &str,
        fields: &BTreeMap<String, String>,
    ) -> bool {
        fields.get("bot") == Some(&self.bot)
            && fields.get("watched") == self.watched.as_ref()
            && WATCH_SIGN_IN
                .iter()
                .all(|key| fields.get(*key) == self.sign_in.get(*key))
            && explicit_grantees(fields)
                .is_none_or(|mut bots| bots.any(|bot| bot == self.bot.as_str()))
            && mail_exists(c, island).is_ok()
            && bot_workbench::bot(a, c, &self.bot).is_ok()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct ClientMailBatch {
    mailbox: String,
    fingerprint: String,
    validity: u32,
    letters: Vec<ClientMail>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ClientMail {
    id: String,
    subject: String,
    sender: String,
    email: String,
}

pub struct ClientMailSource {
    pub mailbox: String,
    pub fingerprint: String,
    pub validity: u32,
    pub id: String,
    pub subject: String,
    pub sender: String,
    pub email: String,
}

/// Only the task queued for this inbox batch may act on one of its fetched messages.
pub fn client_mail(a: &App, bot: &str, task: &str, id: &str) -> Result<ClientMailSource, String> {
    let denied = || "只能用当前收件任务获准处理的新邮件维护客户".to_owned();
    if !a.accepting_work() || !a.hooks.policy().connector_allowed(a, CONNECTOR) {
        return Err(denied());
    }
    let c = a.db();
    let payload: Option<String> = c
        .query_row(
            "SELECT json_extract(m.payload,'$.client_mail') FROM bot_messages m
             JOIN tasks t ON t.id=m.task_id
             WHERE m.task_id=?1 AND m.bot_id=?2 AND m.origin='quiet' AND t.status='running'",
            params![task, bot],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| denied())?
        .flatten();
    let batch: ClientMailBatch =
        serde_json::from_str(&payload.ok_or_else(denied)?).map_err(|_| denied())?;
    let current = a
        .connectors
        .store
        .with_entry(&key(&batch.mailbox), |entry| {
            let Some(fields) = entry.map(|entry| &entry.fields) else {
                return false;
            };
            fields.get("bot").is_some_and(|current| current == bot)
                && fields.contains_key("password")
                && explicit_grantees(fields)
                    .is_none_or(|mut bots| bots.any(|granted| granted == bot))
                && fields
                    .get("watched")
                    .and_then(|cursor| cursor.split_once(':'))
                    .and_then(|(validity, _)| validity.parse().ok())
                    == Some(batch.validity)
                && from_fields(fields).is_ok_and(|account| {
                    !account.pop && watch_fingerprint(&account) == batch.fingerprint
                })
        });
    if !current || mail_exists(&c, &batch.mailbox).is_err() {
        return Err(denied());
    }
    let letter = batch
        .letters
        .into_iter()
        .find(|letter| letter.id == id)
        .ok_or_else(denied)?;
    Ok(ClientMailSource {
        mailbox: batch.mailbox,
        fingerprint: batch.fingerprint,
        validity: batch.validity,
        id: letter.id,
        subject: letter.subject,
        sender: letter.sender,
        email: letter.email,
    })
}

pub(super) fn current_inbox_account(a: &App, island: &str, fingerprint: &str) -> Option<Account> {
    let mut account = saved(&a.connectors.store, island).ok()?;
    account.allow_loopback_plain = allow_loopback_plain(a);
    (!account.pop
        && watch_fingerprint(&account) == fingerprint
        && a.accepting_work()
        && mail_exists(&a.db(), island).is_ok())
    .then_some(account)
}

/// Verify the identity carried by a previously opened message before reading company records.
pub async fn current_inbox(a: &App, island: &str, validity: u32, fingerprint: &str) -> bool {
    let Some(account) = current_inbox_account(a, island, fingerprint) else {
        return false;
    };
    let Ok(account) = authenticate(a, &a.connectors, island, account).await else {
        return false;
    };
    let Ok(mut session) = imap(&account).await else {
        return false;
    };
    let Ok(inbox) = session.select("INBOX").await else {
        return false;
    };
    park(&account, session, Some("INBOX"));
    inbox.uid_validity == Some(validity) && current_inbox_account(a, island, fingerprint).is_some()
}

pub(super) fn watch_fingerprint(account: &Account) -> String {
    let mailbox = json!([
        account.address,
        account.user,
        account.incoming,
        account.google,
        account.microsoft
    ]);
    format!("{:x}", Sha256::digest(mailbox.to_string()))
}

pub(super) fn watch_is_current(a: &App, island: &str, binding: &WatchBinding) -> bool {
    let c = a.db();
    a.accepting_work()
        && a.hooks.policy().connector_allowed(a, CONNECTOR)
        && a.connectors.store.with_entry(&key(island), |entry| {
            entry.is_some_and(|entry| binding.is_current(a, &c, island, &entry.fields))
        })
}

pub(super) fn last_reminded_uid(
    c: &Connection,
    bot: &str,
    request_prefix: &str,
    saved: u32,
) -> rusqlite::Result<u32> {
    // Fixed-width UIDs sort numerically in the existing (bot_id, request_id) index.
    let request: Option<String> = c
        .query_row(
            "SELECT request_id FROM bot_messages
             WHERE bot_id=?1 AND request_id>?2 AND request_id<?3 AND origin='quiet'
             ORDER BY request_id DESC LIMIT 1",
            params![
                bot,
                format!("{request_prefix}:{saved:010}"),
                format!("{request_prefix};")
            ],
            |row| row.get(0),
        )
        .optional()?;
    Ok(request
        .and_then(|id| id.rsplit_once(':')?.1.parse::<u32>().ok())
        .unwrap_or(saved))
}

pub(super) fn save_watch(
    a: &App,
    island: &str,
    binding: &WatchBinding,
    validity: u32,
    top: u32,
    notification: Option<(&str, &str, &str)>,
) -> Result<(), String> {
    let mut enqueued = false;
    let saved = {
        let mut c = a.db.lock().unwrap();
        a.connectors.store.update_existing(&key(island), |entry| {
            if !a.accepting_work()
                || !a.hooks.policy().connector_allowed(a, CONNECTOR)
                || !binding.is_current(a, &c, island, &entry.fields)
            {
                return Ok(false);
            }
            if let Some((request_id, content, payload)) = notification {
                bot_workbench::enqueue_mail_watch(
                    a,
                    &mut c,
                    &binding.bot,
                    request_id,
                    content,
                    payload,
                )
                .map_err(|e| e.1)?;
                place_mail_watch_thread(a, &c, island, &binding.bot, request_id, &entry.fields)
                    .map_err(|e| e.to_string())?;
                enqueued = true;
            }
            entry
                .fields
                .insert("watched".into(), format!("{validity}:{top}"));
            Ok(true)
        })
    };
    if enqueued {
        // A committed task needs draining even when saving the cursor fails.
        bot_workbench::drain(a, &binding.bot);
    }
    saved.map(|_| ())
}

pub(super) fn place_mail_watch_thread(
    a: &App,
    c: &Connection,
    island: &str,
    bot: &str,
    request_id: &str,
    fields: &BTreeMap<String, String>,
) -> rusqlite::Result<()> {
    let Some(task_id): Option<String> = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id=?1 AND request_id=?2",
            params![bot, request_id],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if !crate::bot_workbench::thread_of(c, &task_id)?.is_empty() {
        return Ok(());
    }
    if a.hooks.policy().shared(a) {
        if let Ok(main) = a.hooks.policy().central_main_thread(a, bot) {
            if !main.is_empty() {
                let _ = crate::bot_workbench::threads::place(c, bot, &main, &task_id);
            }
        }
        return Ok(());
    }
    let setting_key = format!("mail_watch_thread:{island}:{bot}");
    let existing: Option<String> = c
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [&setting_key],
            |r| r.get(0),
        )
        .optional()?;
    let tab = match existing.filter(|tab| {
        crate::bot_workbench::threads::owned_open(c, bot, tab).unwrap_or(None) == Some(true)
    }) {
        Some(open_tab) => open_tab,
        None => {
            let new_tab = format!("a-{}", Uuid::new_v4());
            let address = fields.get("address").map(String::as_str).unwrap_or(island);
            let title = crate::bot_workbench::threads::title_from(&format!("收件箱 · {address}"));
            c.execute(
                "INSERT INTO bot_threads(id,bot_id) VALUES(?1,?2)",
                params![new_tab, bot],
            )?;
            c.execute(
                "INSERT INTO thread_meta(thread_id,title) VALUES(?1,?2)",
                params![new_tab, title],
            )?;
            c.execute(
                "INSERT INTO app_settings(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![setting_key, new_tab],
            )?;
            new_tab
        }
    };
    c.execute(
        "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
        params![task_id, tab],
    )?;
    Ok(())
}

pub(super) async fn watch(a: &App, island: &str) -> Result<(), String> {
    let store = &a.connectors.store;
    let Some(fields) = store.get(&key(island)).map(|e| e.fields) else {
        return Ok(());
    };
    let Some(binding) = WatchBinding::from_fields(&fields) else {
        return Ok(());
    };
    let account = from_fields(&fields)?;
    if account.pop || !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    {
        let c = a.db.lock().unwrap();
        let busy: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
                rusqlite::params![binding.bot, format!("mail:{island}:%")],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        // Still on the last ones: what came since waits for the next look, all together.
        if busy {
            return Ok(());
        }
    }
    let account = authenticate(a, &a.connectors, island, account).await?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let mut s = imap(&account).await?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let inbox = s.select("INBOX").await.map_err(failed)?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let validity = inbox.uid_validity.unwrap_or(0);
    let saved = binding
        .watched
        .as_deref()
        .and_then(|w| w.split_once(':'))
        .filter(|(v, _)| v.parse() == Ok(validity))
        .and_then(|(_, uid)| uid.parse::<u32>().ok());
    // UIDVALIDITY belongs to one mailbox, and OAuth refreshes do not change its identity.
    let fingerprint = watch_fingerprint(&account);
    let request_prefix = format!("mail:{island}:{validity}:{fingerprint}");
    let last = saved
        .map(|uid| last_reminded_uid(&a.db.lock().unwrap(), &binding.bot, &request_prefix, uid))
        .transpose()
        .map_err(|e| e.to_string())?;
    let found = match last {
        Some(last) => {
            s.uid_search(format!("UID {}:* UNSEEN", last.saturating_add(1)))
                .await
        }
        // The first look only marks where the inbox stands: what was there is not news.
        None => match inbox.uid_next {
            Some(next) => Ok([next.saturating_sub(1)].into()),
            None => s.uid_search("ALL").await,
        },
    }
    .map_err(failed)?;
    let fresh: Vec<u32> = found
        .into_iter()
        .filter(|uid| last.is_none_or(|last| *uid > last))
        .collect();
    let Some(top) = fresh.iter().max().copied() else {
        park(&account, s, Some("INBOX"));
        return match last {
            Some(last) if Some(last) != saved => {
                save_watch(a, island, &binding, validity, last, None)
            }
            _ => Ok(()),
        };
    };
    if last.is_none() {
        park(&account, s, Some("INBOX"));
        return save_watch(a, island, &binding, validity, top, None);
    }
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let ids = fresh
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let (listed, mut senders) = picked_in(&mut s, &ids).await?;
    park(&account, s, Some("INBOX"));
    let fresh: std::collections::HashSet<_> = fresh.into_iter().collect();
    let letters: Vec<ClientMail> = listed
        .into_iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let uid = id.parse().ok()?;
            (uid > 0 && fresh.contains(&uid)).then(|| ClientMail {
                id: id.to_owned(),
                subject: m["subject"].as_str().unwrap_or_default().to_owned(),
                sender: m["from"].as_str().unwrap_or_default().to_owned(),
                email: senders.remove(&uid).unwrap_or_default(),
            })
        })
        .collect();
    let lines: Vec<String> = letters
        .iter()
        .map(|letter| {
            format!(
                "- {}：{}（id {}）",
                letter.sender,
                if letter.subject.is_empty() {
                    "（无主题）"
                } else {
                    &letter.subject
                },
                letter.id
            )
        })
        .collect();
    if lines.is_empty() {
        return save_watch(a, island, &binding, validity, top, None);
    }
    let mut content = format!(
        "{} 的收件箱来了 {} 封新邮件：\n{}\n\n主人交代过怎么处理就照做，没交代就别动这些邮件。有值得告诉主人的就直接说；没有的话只回复 {}，别的什么也不写。",
        account.address,
        lines.len(),
        lines.join("\n"),
        crate::routines::SILENT
    );
    let payload = if keeps_clients(a).await {
        content.push_str(&format!(
            "\n\n公司打开了「Bot 读信时维护客户」，这些信在邮箱 {island}。请在这个邮箱的收件箱里读信。用 company_client 看发件人是不是客户：是的话用上面列出的邮件 id 把信记进往来，信里客户资料变了就提建议；像新客户在问合作或报价也提建议。这件事不用告诉主人。"
        ));
        json!({"client_mail": ClientMailBatch {
            mailbox: island.to_owned(), fingerprint, validity, letters,
        }})
        .to_string()
    } else {
        "{}".to_owned()
    };
    let request_id = format!("{request_prefix}:{top:010}");
    save_watch(
        a,
        island,
        &binding,
        validity,
        top,
        Some((&request_id, &content, &payload)),
    )
}
/// Whether this workbench's company has its members' mail Bots keep the clients, and they may.
pub(super) async fn keeps_clients(a: &App) -> bool {
    match a.space_ext.available_socket(a).await {
        Some(socket) => a
            .space_ext
            .ask_at(&socket, "GET", "/company/clients", None)
            .await
            .is_ok(),
        None => false,
    }
}
