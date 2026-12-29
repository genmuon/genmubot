use super::types::*;
use genmubot_client_core::Api;
use serde_json::{Value, json};

/// Test seam at the actual HTTP/attachment boundary; no real mailbox is needed by tests.
pub trait MailTransport {
    fn session(&self) -> Option<u32>;
    fn current(&self) -> bool;
    fn get(&self, path: &str) -> Result<Value, String>;
    fn post(&self, path: &str, body: Value) -> Result<Value, String>;
    fn patch(&self, path: &str, body: Value) -> Result<Value, String>;
    fn delete(&self, path: &str) -> Result<Value, String>;
    fn bytes(&self, path: &str) -> Result<Vec<u8>, String>;
    fn upload(
        &self,
        target: &ChatTarget,
        name: &str,
        request: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, String>;
}
impl MailTransport for Api {
    fn session(&self) -> Option<u32> {
        self.session()
    }
    fn current(&self) -> bool {
        self.is_current()
    }
    fn get(&self, path: &str) -> Result<Value, String> {
        self.get_slow(path, 60)
    }
    fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        self.post_slow(path, body, 120)
    }
    fn patch(&self, path: &str, body: Value) -> Result<Value, String> {
        self.patch_slow(path, body, 60)
    }
    fn delete(&self, path: &str) -> Result<Value, String> {
        self.delete(path, None)
    }
    fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        self.bytes_limited(path, FILE_LIMIT)
    }
    fn upload(
        &self,
        target: &ChatTarget,
        name: &str,
        request: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        crate::attachments::upload_bytes(
            self,
            &target.bot,
            target.thread.as_deref(),
            name,
            request,
            bytes,
        )
        .map_err(String::from)
    }
}
fn parsed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|_| "邮箱返回的数据不完整，请刷新后重试。".into())
}
fn islands(value: Value) -> Result<Vec<Value>, String> {
    value["islands"]
        .as_array()
        .cloned()
        .ok_or_else(|| "邮箱列表未返回，请刷新确认结果。".into())
}
fn guarded(t: &impl MailTransport, scope: &Scope) -> Result<(), String> {
    if !t.current() || t.session() != Some(scope.session) {
        return Err("后台已更换，邮箱操作没有继续。请重新读取后手动重试。".into());
    }
    scope.base()?;
    Ok(())
}
fn account(t: &impl MailTransport, scope: &Scope) -> Result<MailStatus, String> {
    guarded(t, scope)?;
    let status: MailStatus = parsed(t.get(&format!("{}/status", scope.base()?))?)?;
    if status.address != scope.address {
        return Err("邮箱账号已变化，请重新读取后操作。".into());
    }
    Ok(status)
}

fn attachment_path(scope: &Scope, id: &str, index: usize) -> Result<String, String> {
    Ok(format!(
        "{}/raw/{}/{index}{}",
        scope.base()?,
        encode_id(id)?,
        query(&scope.folder)
    ))
}

pub(crate) fn download_attachment(
    t: &impl MailTransport,
    scope: &Scope,
    id: &str,
    index: usize,
) -> Result<Vec<u8>, String> {
    account(t, scope)?;
    let bytes = t.bytes(&attachment_path(scope, id, index)?)?;
    account(t, scope)?;
    Ok(bytes)
}
fn list_path(scope: &Scope, q: &str, filter: Filter, skip: usize) -> Result<String, String> {
    let mut path = format!("{}/messages{}", scope.base()?, query(&scope.folder));
    if !q.is_empty() {
        path.push_str(&format!("&q={}", encode(q)));
    }
    match filter {
        Filter::Unread => path.push_str("&unseen=1"),
        Filter::Read => path.push_str("&seen=1"),
        Filter::All | Filter::Starred => {}
    }
    if skip > 0 {
        path.push_str(&format!("&skip={skip}"));
    }
    Ok(path)
}
fn message_path(scope: &Scope, ids: &[String]) -> Result<String, String> {
    if ids.is_empty() || ids.len() > 200 {
        return Err("请选择 1–200 封邮件。".into());
    }
    for id in ids {
        encode_id(id)?;
    }
    Ok(format!(
        "{}/messages/{}{}",
        scope.base()?,
        encode(&ids.join(",")),
        query(&scope.folder)
    ))
}
fn draft_body(t: &impl MailTransport, scope: &Scope, draft: &DraftData) -> Result<Value, String> {
    if draft.to.len() > 16000
        || draft.cc.len() > 16000
        || draft.subject.len() > 4000
        || draft.text.len() > 1024 * 1024
        || draft
            .html
            .as_ref()
            .is_some_and(|html| html.len() > 4 * 1024 * 1024)
        || draft.to.contains(['\r', '\n'])
        || draft.cc.contains(['\r', '\n'])
        || draft.subject.contains(['\r', '\n'])
    {
        return Err("邮件地址、主题或正文无效或过长。".into());
    }
    if let Some(id) = &draft.draft
        && id.parse::<u32>().is_err()
    {
        return Err("草稿编号无效。".into());
    }
    let mut body = json!({"to":draft.to,"cc":draft.cc,"subject":draft.subject,"text":draft.text,"reply_to":draft.reply_to,"draft":draft.draft,"in_reply_to":draft.in_reply_to});
    if let Some(html) = &draft.html {
        body["html"] = json!(html);
    }
    if let Some(original) = &draft.forward {
        body["forward"] = json!(original.id);
    }
    if !draft.files.is_empty() {
        use base64::Engine;
        let original = Scope {
            folder: draft.folder.clone(),
            ..scope.clone()
        };
        let mut total = 0;
        let files = draft
            .files
            .iter()
            .map(|file| {
                let bytes = match &file.path {
                    AttachmentPath::Device(path) => crate::attachments::read_file(path),
                    AttachmentPath::Space { space } => {
                        t.bytes(&crate::view::space::file_route(space))
                    }
                    // Its own reason: nobody could add the file again from here.
                    AttachmentPath::Letter { letter, part } => {
                        Ok(download_attachment(t, &original, letter, *part)?)
                    }
                }
                .map_err(|_| "有附件读不到了，请移除后重新添加。".to_owned())?;
                if bytes.len() as u64 != file.size || !t.current() {
                    return Err("有附件读不到了，请移除后重新添加。".into());
                }
                total += bytes.len();
                if total > crate::attachments::MAX_FILE_BYTES {
                    return Err("附件加起来不能超过 25 MB。".to_owned());
                }
                Ok(json!({"name": file.name,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes)}))
            })
            .collect::<Result<Vec<_>, String>>()?;
        body["attachments"] = json!(files);
    }
    Ok(body)
}

pub fn execute(t: &impl MailTransport, action: MailAction) -> Result<Outcome, String> {
    if !t.current() {
        return Err("后台未连接。".into());
    }
    if let Some(scope) = action.scope() {
        guarded(t, scope)?;
    }
    let sending = matches!(&action, MailAction::Send { .. });
    let result = match action {
        MailAction::CreateMailbox { .. } => {
            Outcome::Islands(islands(t.post("/islands/mail", json!({}))?)?)
        }
        MailAction::ReadStatus(scope) | MailAction::ReadAssistant(scope) => {
            Outcome::Status(parsed(t.get(&format!("{}/status", scope.base()?))?)?)
        }
        MailAction::ReadApproval { scope, ids } => {
            if scope.address.is_none() {
                // No account known yet: learn it; the card asks again once it is.
                Outcome::Status(parsed(t.get(&format!("{}/status", scope.base()?))?)?)
            } else {
                account(t, &scope)?;
                let path = scope.approval_path(ids.as_deref())?;
                let value = t.get(&path)?;
                account(t, &scope)?;
                Outcome::Approval { path, value }
            }
        }
        MailAction::Refresh {
            mut scope,
            q,
            filter,
            loaded,
        } => {
            let status: MailStatus = parsed(t.get(&format!("{}/status", scope.base()?))?)?;
            if status.address.is_none() {
                Outcome::Refreshed {
                    status,
                    folders: vec![],
                    page: None,
                    folder: "INBOX".into(),
                    filter: Filter::All,
                }
            } else {
                // Refresh intentionally discovers the current account. Bind every
                // subsequent read to that status, rather than the UI's old account.
                let same_account = scope.address == status.address;
                scope.address = status.address.clone();
                let folders: Vec<Folder> = parsed(t.get(&format!("{}/folders", scope.base()?))?)?;
                account(t, &scope)?;
                if !folders.iter().any(|f| f.name == scope.folder) {
                    scope.folder = "INBOX".into();
                }
                let filter = filter.unwrap_or(if status.unread_only {
                    Filter::Unread
                } else {
                    Filter::All
                });
                let mut page: Page = parsed(t.get(&list_path(&scope, &q, filter, 0)?)?)?;
                let mut skip = page.list.len();
                let mut ids: std::collections::HashSet<_> =
                    page.list.iter().map(|row| row.id.clone()).collect();
                while same_account && page.more && skip > 0 && skip < loaded {
                    account(t, &scope)?;
                    let next: Page = parsed(t.get(&list_path(&scope, &q, filter, skip)?)?)?;
                    skip += next.list.len();
                    page.more = next.more && !next.list.is_empty();
                    for row in next.list {
                        if ids.insert(row.id.clone()) {
                            page.list.push(row);
                        }
                    }
                }
                account(t, &scope)?;
                Outcome::Refreshed {
                    status,
                    folders,
                    page: Some(page),
                    folder: scope.folder,
                    filter,
                }
            }
        }
        MailAction::List {
            scope,
            q,
            filter,
            skip,
        } => {
            account(t, &scope)?;
            let page = parsed(t.get(&list_path(&scope, &q, filter, skip)?)?)?;
            account(t, &scope)?;
            Outcome::Listed {
                key: Mailbox::list_key(&scope.folder, filter, &q),
                page,
                skip,
            }
        }
        MailAction::Letter {
            scope,
            id,
            draft,
            card,
        } => {
            let authorized = || {
                let status = account(t, &scope)?;
                if card.as_ref().is_some_and(|c| !status.allows_bot(&c.owner)) {
                    return Err("这个 Bot 还没有获得访问权限。".to_owned());
                }
                Ok(status)
            };
            let status = authorized()?;
            let mut path = message_path(&scope, std::slice::from_ref(&id))?;
            if draft && status.rich_text {
                path.push_str("&draft=1");
            }
            let letter: Letter = parsed(t.get(&path)?)?;
            authorized()?;
            if card.is_some() && letter.id != id {
                return Err("这一项现在打不开。".to_owned());
            }
            Outcome::Read(letter, card)
        }
        MailAction::Login { scope, attempt } => Outcome::Islands(islands(
            t.post(&format!("{}/login", scope.base()?), attempt.body())?,
        )?),
        MailAction::Google(scope) => Outcome::Islands(islands(
            t.post(&format!("{}/google", scope.base()?), json!({}))?,
        )?),
        MailAction::Microsoft { scope, address } => {
            let reply = t.post(
                &format!("{}/microsoft", scope.base()?),
                json!({"address":address}),
            )?;
            // The browser opens only Microsoft's own sign-in page, for the attempt just started.
            let state = reply["state"]
                .as_str()
                .filter(|state| state.len() == 32 && state.bytes().all(|b| b.is_ascii_hexdigit()));
            let url = reply["url"]
                .as_str()
                .and_then(|raw| url::Url::parse(raw).ok())
                .filter(|url| {
                    url.scheme() == "https"
                        && url.host_str() == Some("login.microsoftonline.com")
                        && url.port().is_none()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.path() == "/common/oauth2/v2.0/authorize"
                        && url
                            .query_pairs()
                            .filter(|(key, _)| key == "state")
                            .map(|(_, value)| value.into_owned())
                            .eq(state.map(str::to_owned))
                });
            match (url, state) {
                (Some(url), Some(state)) => Outcome::Authorization {
                    url,
                    state: state.into(),
                    address,
                },
                _ => return Err("无法读取授权地址。".into()),
            }
        }
        MailAction::MicrosoftWait { scope, state } => {
            let reply = t.post(
                &format!("{}/microsoft/wait/{state}", scope.base()?),
                json!({}),
            )?;
            if reply["pending"] == true {
                Outcome::Pending
            } else {
                Outcome::Islands(islands(reply)?)
            }
        }
        MailAction::Mark {
            scope,
            ids,
            seen,
            flagged,
        } => {
            let status = account(t, &scope)?;
            if status.protocol == "pop" && (seen.is_none() || flagged.is_some()) {
                return Err("POP3 邮箱不能标记或移动邮件。".into());
            }
            let mut body = serde_json::Map::new();
            if let Some(on) = seen {
                body.insert("seen".into(), json!(on));
            }
            if let Some(on) = flagged {
                body.insert("flagged".into(), json!(on));
            }
            let reply = t.patch(&message_path(&scope, &ids)?, Value::Object(body))?;
            if reply["changed"] != true {
                return Err("标记结果未确认，请刷新检查。".into());
            }
            Outcome::Changed {
                ids,
                seen,
                flagged,
                removed: false,
            }
        }
        MailAction::Move { scope, ids, to } => {
            let status = account(t, &scope)?;
            if status.protocol == "pop" {
                return Err("POP3 邮箱不能标记或移动邮件。".into());
            }
            if to.is_empty() || to.len() > 1024 || to.contains(['\r', '\n']) {
                return Err("目标文件夹无效。".into());
            }
            let reply = t.patch(&message_path(&scope, &ids)?, json!({"move_to":to}))?;
            if reply["changed"] != true {
                return Err("移动结果未确认，请刷新检查。".into());
            }
            Outcome::Changed {
                ids,
                seen: None,
                flagged: None,
                removed: true,
            }
        }
        MailAction::Delete(intent) => {
            let status = account(t, &intent.scope)?;
            let folders: Vec<Folder> =
                parsed(t.get(&format!("{}/folders", intent.scope.base()?))?)?;
            let trash = folders.iter().find(|f| f.role.as_deref() == Some("trash"));
            let now_permanent =
                status.protocol == "pop" || trash.is_none_or(|f| f.name == intent.scope.folder);
            if now_permanent && !intent.permanent {
                return Err("回收站位置已变化，此操作现在会彻底删除，请重新读取并确认。".into());
            }
            if intent.permanent && !intent.confirmed {
                return Err("彻底删除需要当前邮件列表的明确确认。".into());
            }
            if intent.permanent {
                let found = t.get(&format!(
                    "{}/messages{}&ids={}",
                    intent.scope.base()?,
                    query(&intent.scope.folder),
                    encode(&intent.ids.join(","))
                ))?;
                let current: Vec<Summary> = parsed(found["messages"].clone())?;
                for before in &intent.snapshots {
                    if !current.iter().any(|now| {
                        now.id == before.id
                            && now.from == before.from
                            && now.subject == before.subject
                            && now.date == before.date
                    }) {
                        return Err("待删除邮件已变化，请重新读取并确认。".into());
                    }
                }
            }
            let reply = t.delete(&message_path(&intent.scope, &intent.ids)?)?;
            if reply["deleted"] != true {
                return Err("删除结果未确认，请刷新检查。".into());
            }
            Outcome::Changed {
                ids: intent.ids,
                seen: None,
                flagged: None,
                removed: true,
            }
        }
        MailAction::Send {
            scope,
            draft,
            revision,
        }
        | MailAction::SaveDraft {
            scope,
            draft,
            revision,
        } => {
            let status = account(t, &scope)?;
            if !sending && status.protocol == "pop" {
                return Err("POP3 邮箱没有草稿箱。".into());
            }
            if draft.account != scope.address {
                return Err(if sending {
                    "草稿的发件账号已变化，未发送。"
                } else {
                    "草稿的发件账号已变化，未保存。"
                }
                .into());
            }
            if draft.html.is_some() && !status.rich_text {
                return Ok(Outcome::DraftFormatUnavailable {
                    revision,
                    was_uncertain: draft.uncertain,
                });
            }
            // A server from before attachments does not know `forward` either.
            if (draft.forward.is_some() || !draft.files.is_empty()) && !status.attachments {
                return Err(super::ATTACHMENTS_NEED_UPDATE.into());
            }
            if sending && draft.to.trim().is_empty() {
                return Err("至少要有一个收件人。".into());
            }
            let body = match draft_body(t, &scope, &draft) {
                Ok(body) => body,
                Err(error) if !draft.files.is_empty() => {
                    return Ok(Outcome::DraftNotSubmitted {
                        revision,
                        was_uncertain: draft.uncertain,
                        error,
                    });
                }
                Err(error) => return Err(error),
            };
            let operation = if sending { "send" } else { "drafts" };
            let reply = t.post(
                &format!("{}/{operation}{}", scope.base()?, query(&draft.folder)),
                body,
            )?;
            let warning = reply["warning"].as_str().map(str::to_owned);
            if sending {
                if reply["sent"] != true {
                    return Err("发送结果未确认，请检查已发送邮箱，草稿已保留。".into());
                }
                Outcome::Sent { revision, warning }
            } else {
                if reply["saved"] != true {
                    return Err("保存结果未确认，请检查草稿箱，原稿已保留。".into());
                }
                Outcome::DraftSaved { revision, warning }
            }
        }
        MailAction::Settings { scope, settings } => {
            account(t, &scope)?;
            if settings.as_object().is_none_or(|m| {
                m.keys().any(|k| {
                    !["name", "signature", "folders", "pins", "unread_only"].contains(&k.as_str())
                })
            }) {
                return Err("邮箱设置字段无效。".into());
            }
            Outcome::Settings(parsed(
                t.patch(&format!("{}/settings", scope.base()?), settings)?,
            )?)
        }
        MailAction::Logout(scope) => {
            account(t, &scope)?;
            Outcome::LoggedOut(islands(
                t.post(&format!("{}/logout", scope.base()?), json!({}))?,
            )?)
        }
        MailAction::DeleteMailbox(scope) => {
            // Read before anything goes: a mailbox that is gone must not end in an error, not even
            // when the first try's answer was lost or another device was faster.
            let mut left = islands(t.get("/islands")?)?;
            let listed = left.len();
            left.retain(|island| island["id"] != scope.island);
            if left.len() < listed {
                // The server only deletes a mailbox that is signed out.
                let status = account(t, &scope)?;
                if status.login_id != scope.login_id {
                    return Err("邮箱账号已变化，请重新读取后操作。".into());
                }
                if let Some(address) = status.address {
                    t.post(
                        &format!("{}/logout", scope.base()?),
                        json!({"expected":{"address":address, "login_id":scope.login_id}}),
                    )?;
                }
                t.delete(&format!("/islands/{}", encode_id(&scope.island)?))?;
            }
            Outcome::LoggedOut(left)
        }
        MailAction::MakeBot(scope) => {
            account(t, &scope)?;
            Outcome::Bot(t.post(&format!("{}/bot", scope.base()?), json!({}))?)
        }
        MailAction::Grant { scope, bot, on } => {
            account(t, &scope)?;
            Outcome::Grants {
                boxes: t.post(
                    &format!(
                        "/bots/{}/mailboxes/{}",
                        encode_id(&bot)?,
                        encode_id(&scope.island)?
                    ),
                    json!({"on":on}),
                )?,
                bot,
            }
        }
        MailAction::SaveAttachment { scope, id, index } => {
            account(t, &scope)?;
            let path = format!(
                "{}/messages/{}/attachments/{index}/save{}",
                scope.base()?,
                encode_id(&id)?,
                query(&scope.folder)
            );
            let reply = t.post(&path, json!({}))?;
            Outcome::SavedAttachment(
                reply["path"]
                    .as_str()
                    .ok_or("附件保存结果未确认。")?
                    .to_owned(),
            )
        }
        MailAction::ToChat { scope, transfer } => transfer_files(t, &scope, transfer)?,
    };
    if !t.current() {
        return Err("后台已断开；写入结果可能不确定，请先检查邮箱状态。".into());
    }
    Ok(result)
}

fn transfer_files(
    t: &impl MailTransport,
    scope: &Scope,
    transfer: Transfer,
) -> Result<Outcome, String> {
    account(t, scope)?;
    if transfer.account != scope.address {
        return Err("邮件附件来自另一个邮箱账号，请重新打开原邮件。".into());
    }
    let target = transfer.target;
    if target.session != scope.session
        || target.room == 0
        || target.room > 10
        || transfer.request_ids.len() != 10
    {
        return Err("聊天附件目标已失效。".into());
    }
    if transfer.reference.island != scope.island || transfer.reference.folder != scope.folder {
        return Err("邮件位置已变化。".into());
    }
    let letter: Letter = parsed(t.get(&message_path(scope, &[transfer.reference.id])?)?)?;
    let mut skipped = Vec::new();
    let mut prepared = Vec::new();
    let name = letter
        .subject
        .as_deref()
        .unwrap_or("邮件")
        .chars()
        .map(|c| {
            if "\\/:*?\"<>|".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .take(60)
        .collect::<String>();
    for (n, part) in letter.attachments.iter().enumerate() {
        if prepared.len() + 1 >= target.room || part.size > FILE_LIMIT as u64 {
            skipped.push(part.name.clone());
            continue;
        }
        let bytes = t.bytes(&attachment_path(scope, &letter.id, n)?)?;
        if bytes.len() > FILE_LIMIT {
            skipped.push(part.name.clone());
            continue;
        }
        let name = part.name.rsplit(['/', '\\']).next().unwrap_or("附件");
        let mut name = name
            .chars()
            .filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c))
            .collect::<String>();
        while name.len() > 240 {
            name.pop();
        }
        if name.trim().is_empty() || matches!(name.as_str(), "." | "..") {
            name = format!("附件-{}", n + 1);
        }
        prepared.push((name, bytes));
    }
    let mail = super::snapshot::encode(&letter, &prepared, &skipped);
    let name = name.trim_matches(['.', ' ']);
    let name = if name.is_empty() { "邮件" } else { name };
    prepared.insert(0, (format!("{name}.eml"), mail));
    // Read all mailbox bytes before exporting any of them. A re-login during
    // those reads must not carry another account's same UID into this chat.
    account(t, scope)?;
    let mut files = Vec::new();
    let mut warning = (!skipped.is_empty())
        .then(|| genmubot_client_core::i18n::t("没有带上的附件：{0}", &[&skipped.join("、")]));
    let mut retry = false;
    for (index, (name, bytes)) in prepared.into_iter().enumerate() {
        match t.upload(&target, &name, &transfer.request_ids[index], bytes) {
            Ok(file) => files.push(file),
            Err(error) => {
                retry = true;
                warning = Some(genmubot_client_core::i18n::t(
                    "部分附件未确认上传：{0}。请先重新读取聊天附件草稿，再保持原目标手动重试。",
                    &[&genmubot_client_core::i18n::t_server(&error)],
                ));
                break;
            }
        }
    }
    Ok(Outcome::Transferred {
        target,
        files,
        warning,
        retry,
    })
}
