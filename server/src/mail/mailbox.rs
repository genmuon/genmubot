//! Mailbox reading, raw message caching, attachments, folders, and message mutations.
use super::*;

/// Newest first, a page at a time from `skip`. `seen` keeps only read (true) or unread (false).
/// Known limit: paged by position, so mail arriving between pages can come twice (the panel drops
/// ids it has); a UID cursor if that shows.
pub(super) async fn list(
    app: &App,
    a: &Account,
    folder: &str,
    q: Option<&str>,
    seen: Option<bool>,
    skip: usize,
) -> Result<Value, String> {
    // A search filters the recent window here, so it pages after filtering.
    let (from, take) = if q.is_some() {
        (0, RECENT)
    } else {
        (skip, PAGE)
    };
    let (mut items, older) = if a.pop {
        let mut pop = Pop::open(a).await?;
        let mut ids = pop.ids().await?;
        let reads = pop_reads(app, a).map_err(|e| e.to_string())?;
        if let Some(filter) = seen {
            ids.retain(|(_, uid)| reads.contains(uid) == filter);
        }
        let (range, older) = window(ids.len(), from, take);
        let mut items = Vec::new();
        for (n, id) in ids[range].iter().rev() {
            let header = pop.many(&format!("TOP {n} 0")).await?;
            items.push(summary(id.clone(), &header, Some(reads.contains(id)), None));
        }
        pop.quit().await?;
        (items, older)
    } else {
        let mut s = imap(a).await?;
        let exists = s.select(folder).await.map_err(failed)?.exists as usize;
        let mut items = Vec::new();
        let (range, older) = if let Some(seen) = seen {
            let mut uids: Vec<u32> = s
                .uid_search(if seen { "SEEN" } else { "UNSEEN" })
                .await
                .map_err(failed)?
                .into_iter()
                .collect();
            uids.sort_unstable();
            let (range, older) = window(uids.len(), from, take);
            let picked = uids[range].iter().map(u32::to_string).collect::<Vec<_>>();
            (picked.join(","), older)
        } else {
            let (range, older) = window(exists, from, take);
            let seq = if range.is_empty() {
                String::new()
            } else {
                format!("{}:{}", range.start + 1, range.end)
            };
            (seq, older)
        };
        if !range.is_empty() {
            // Only what a line shows: Gmail's full headers are many times the size.
            let fetched: Vec<async_imap::types::Fetch> = if seen.is_some() {
                s.uid_fetch(range, IMAP_SUMMARY_QUERY)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            } else {
                s.fetch(range, IMAP_SUMMARY_QUERY)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            }
            .map_err(failed)?;
            for f in &fetched {
                items.push(summarize_fetched(f).0);
            }
        }
        park(a, s, Some(folder));
        (items, older)
    };
    newest(&mut items);
    let more = match q {
        Some(q) => {
            let q = q.to_lowercase();
            items.retain(|item| matches(item, &q));
            items.drain(..skip.min(items.len()));
            items.len() > PAGE
        }
        None => older,
    };
    items.truncate(PAGE);
    Ok(json!({"address": a.address, "folder": folder, "messages": items, "more": more}))
}
/// Which of `len` letters, oldest first, make the page `from` back from the newest, and whether
/// older ones are left. Cut by position, never by date, so the next page starts where it ends.
pub(super) fn window(len: usize, from: usize, take: usize) -> (std::ops::Range<usize>, bool) {
    let end = len.saturating_sub(from);
    let start = end.saturating_sub(take);
    (start..end, start > 0)
}
/// Just these letters, by id: an approval card names what it will change before it is decided.
pub(super) async fn picked(a: &Account, folder: &str, ids: &str) -> Result<Value, String> {
    let mut items = Vec::new();
    if !a.pop {
        let mut s = imap(a).await?;
        s.select(folder).await.map_err(failed)?;
        items = picked_in(&mut s, ids).await?.0;
        park(a, s, Some(folder));
    }
    Ok(json!({"address": a.address, "folder": folder, "messages": items, "more": false}))
}
pub(super) async fn picked_in(
    s: &mut Imap,
    ids: &str,
) -> Result<(Vec<Value>, HashMap<u32, String>), String> {
    let fetched: Vec<async_imap::types::Fetch> = s
        .uid_fetch(uids(ids)?, IMAP_SUMMARY_QUERY)
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    let mut items = Vec::new();
    let mut senders = HashMap::new();
    for f in &fetched {
        let Some(uid) = f.uid else { continue };
        let (item, single_sender) = summarize_fetched(f);
        if let Some(sender) = single_sender {
            senders.insert(uid, sender);
        }
        items.push(item);
    }
    newest(&mut items);
    Ok((items, senders))
}
pub(super) fn uid(id: &str) -> Result<u32, String> {
    id.parse().map_err(|_| "没有这封邮件".to_owned())
}
/// Several at once as "1,2,3": what is done to a pick of letters is one command.
pub(super) fn uids(id: &str) -> Result<String, String> {
    Ok(id
        .split(',')
        .map(|one| uid(one).map(|n| n.to_string()))
        .collect::<Result<Vec<_>, _>>()?
        .join(","))
}
pub(super) struct RawLetter {
    bytes: Vec<u8>,
    seen: Option<bool>,
    uid_validity: Option<u32>,
}

/// Only opening the message in the owner's mailbox consumes IMAP's unread flag.
pub(super) async fn raw(
    a: &Account,
    folder: &str,
    id: &str,
    identify: bool,
    mark_read: bool,
) -> Result<RawLetter, String> {
    if a.pop {
        let mut pop = Pop::open(a).await?;
        let n = pop.number(id).await?;
        let raw = pop.many(&format!("RETR {n}")).await?;
        pop.quit().await?;
        return Ok(RawLetter {
            bytes: raw,
            seen: None,
            uid_validity: None,
        });
    }
    let id = uid(id)?.to_string();
    // The association needs UIDVALIDITY from the same selection as the fetched body.
    let cached = if identify {
        None
    } else {
        left_in(a, folder).await
    };
    if let Some(mut s) = cached {
        match body(&mut s, &id, mark_read).await {
            Ok(Some(raw)) => {
                park(a, s, Some(folder));
                return Ok(raw);
            }
            // No letter: a refusal and a server that hung up read the same. Back it goes, to be
            // asked whether it lives, and the letter is asked for the way it always was.
            Ok(None) => park(a, s, None),
            Err(_) => {}
        }
    }
    let mut s = imap(a).await?;
    let selected = s.select(folder).await.map_err(failed)?;
    let raw = body(&mut s, &id, mark_read).await.map_err(failed)?;
    park(a, s, Some(folder));
    let mut raw = raw.ok_or("没有这封邮件")?;
    raw.uid_validity = selected
        .uid_validity
        .filter(|validity| identify && *validity != 0);
    Ok(raw)
}
/// One letter of the selected folder, whole. A session left selected is also told of flags
/// changed elsewhere in the same answer; only the letter itself comes with a body.
pub(super) async fn body(
    s: &mut Imap,
    id: &str,
    mark_read: bool,
) -> Result<Option<RawLetter>, async_imap::error::Error> {
    let fetched: Vec<_> = s
        .uid_fetch(
            id,
            if mark_read {
                "(UID BODY[] FLAGS)"
            } else {
                "(UID FLAGS BODY.PEEK[])"
            },
        )
        .await?
        .try_collect()
        .await?;
    let Some(primary) = fetched.iter().find(|f| f.body().is_some()) else {
        return Ok(None);
    };
    let bytes = primary.body().unwrap().to_vec();
    let uid = primary.uid.or_else(|| id.parse::<u32>().ok());
    let seq = primary.message;
    let seen = fetched.iter().any(|f| {
        let same = match (uid, f.uid) {
            (Some(a), Some(b)) => a == b,
            _ => f.message == seq,
        };
        same && f.flags().any(|flag| flag == async_imap::types::Flag::Seen)
    });
    // RFC 3501 §6.4.5: FETCH BODY[] on a read-write SELECT implicitly sets \Seen,
    // even when a server evaluates FLAGS before BODY[] or emits the flag in a sibling FETCH.
    Ok(Some(RawLetter {
        bytes,
        seen: Some(seen || mark_read),
        uid_validity: None,
    }))
}
/// The letters just read, whole. The page, the pictures and the attachments of one are asked for
/// right after it, and a message under one UID never changes.
pub(super) type Read = std::collections::VecDeque<(String, Arc<Vec<u8>>, Instant)>;
pub(super) static READ: std::sync::LazyLock<std::sync::Mutex<Read>> =
    std::sync::LazyLock::new(Default::default);
/// With the secret's hash, like `idle_key`: one shared backend serves many people, and a letter
/// kept here goes only to whoever could sign in and fetch it anyway.
pub(super) fn read_key(a: &Account, folder: &str, id: &str) -> String {
    format!("{}\n{folder}\n{id}", idle_key(a))
}
/// Known limit: the last eight, 8 MB between them, kept for 5 minutes. A letter bigger than that
/// alone is not kept, and its page and attachments fetch it again as they always did.
pub(super) const READ_BYTES: usize = 8 << 20;
pub(super) const READ_TTL: Duration = Duration::from_secs(5 * 60);
pub(super) fn prune_read(read: &mut Read, now: Instant) {
    read.retain(|(_, _, at)| now.saturating_duration_since(*at) < READ_TTL);
}
pub(super) fn remember(read: &mut Read, key: String, raw: Arc<Vec<u8>>) {
    remember_at(read, key, raw, Instant::now());
}
pub(super) fn remember_at(read: &mut Read, key: String, raw: Arc<Vec<u8>>, now: Instant) {
    prune_read(read, now);
    read.retain(|(kept, _, _)| *kept != key);
    if raw.len() > READ_BYTES {
        return;
    }
    read.push_back((key, raw, now));
    while read.len() > 8 || read.iter().map(|(_, raw, _)| raw.len()).sum::<usize>() > READ_BYTES {
        read.pop_front();
    }
}
pub(super) async fn read(
    app: &App,
    a: &Account,
    folder: &str,
    id: &str,
    identify: bool,
    mark_read: bool,
) -> Result<(Value, Option<u32>), String> {
    let raw = raw(a, folder, id, identify, mark_read).await?;
    let seen = if a.pop {
        Some(mark_read || pop_reads(app, a).map_err(|e| e.to_string())?.contains(id))
    } else {
        raw.seen
    };
    let letter = whole(id, &raw.bytes, seen)?;
    if a.pop && mark_read {
        mark_pop(app, a, &[id], true).map_err(|e| e.to_string())?;
    }
    remember(
        &mut READ.lock().unwrap(),
        read_key(a, folder, id),
        Arc::new(raw.bytes),
    );
    Ok((letter, raw.uid_validity))
}
pub(super) async fn draft_html(a: &Account, folder: &str, id: &str) -> Result<Value, String> {
    let raw = again(a, folder, id).await?;
    let m = MessageParser::default()
        .parse(raw.as_slice())
        .ok_or("这封邮件解析不了")?;
    Ok(json!(html(&m).filter(|html| html.len() <= 4 * 1024 * 1024)))
}
/// The whole letter for what is shown beside it. The one just read is still here, so this asks
/// the mail server nothing.
pub(super) async fn again(a: &Account, folder: &str, id: &str) -> Result<Arc<Vec<u8>>, String> {
    let key = read_key(a, folder, id);
    let kept = {
        let mut read = READ.lock().unwrap();
        prune_read(&mut read, Instant::now());
        read.iter()
            .find(|(k, _, _)| *k == key)
            .map(|(_, raw, _)| raw.clone())
    };
    if let Some(raw) = kept {
        return Ok(raw);
    }
    let raw = Arc::new(raw(a, folder, id, false, false).await?.bytes);
    remember(&mut READ.lock().unwrap(), key, raw.clone());
    Ok(raw)
}
/// The n-th attachment, from 0: its name and bytes.
pub(super) async fn attachment(
    a: &Account,
    folder: &str,
    id: &str,
    n: &str,
) -> Result<(String, Vec<u8>), String> {
    let raw = again(a, folder, id).await?;
    let m = MessageParser::default()
        .parse(raw.as_slice())
        .ok_or("这封邮件解析不了")?;
    let part = n
        .parse::<usize>()
        .ok()
        .and_then(|n| m.attachments().nth(n))
        .ok_or("没有这个附件")?;
    Ok((
        part.attachment_name().unwrap_or("附件").to_owned(),
        part.contents().to_vec(),
    ))
}
/// A Bot gets the file in its own folder, where its engine can open it and `files` can send it
/// on; the owner gets it in Downloads, under a name nothing there has yet.
pub(super) async fn save(
    app: &App,
    caller: Caller<'_>,
    a: &Account,
    folder: &str,
    id: &str,
    n: &str,
) -> Result<Value, String> {
    let (name, bytes) = attachment(a, folder, id, n).await?;
    keep_attachment(app, caller, &name, &bytes)
}

pub(super) fn keep_attachment(
    app: &App,
    caller: Caller<'_>,
    name: &str,
    bytes: &[u8],
) -> Result<Value, String> {
    let Some((project, root)) = caller.project().zip(caller.workspace()) else {
        return save_download(app, name, bytes);
    };
    let name = std::path::Path::new(name)
        .file_name()
        .map(|n| crate::attachments::storable_name(n.to_string_lossy().into_owned()))
        .filter(|n| !n.starts_with('.') && crate::attachments::validate_name(n).is_ok())
        .unwrap_or_else(|| "附件".into());
    let kept = crate::attachments::store(
        app,
        &project,
        "",
        &uuid::Uuid::new_v4().to_string(),
        &name,
        bytes,
    )
    .map_err(|error| error.1)?;
    Ok(json!({"path": root.join(kept)}))
}

pub(super) fn download_dir(a: &App) -> std::path::PathBuf {
    if a.hooks.policy().in_team(a) {
        return a.data_dir().join("downloads");
    }
    // The desktop app's own HOME is a folder of its profile.
    a.profile.cli_home().join("Downloads")
}

pub(super) fn save_download(a: &App, name: &str, bytes: &[u8]) -> Result<Value, String> {
    use std::io::{ErrorKind, Write};
    let dir = download_dir(a);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = std::path::Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .unwrap_or_else(|| "附件".into());
    let name = if cfg!(windows) {
        name.replace(['<', '>', ':', '"', '|', '?', '*'], "_")
    } else {
        name
    };
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    for i in 0.. {
        let path = if i == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({i}){ext}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    let _ = std::fs::remove_file(&path);
                    return Err(error.to_string());
                }
                return Ok(json!({"path": path}));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    unreachable!()
}
pub(super) fn folder_label(raw: &str) -> String {
    use base64::Engine;
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.find('-').unwrap_or(rest.len());
        let chunk = rest[..end].replace(',', "/");
        rest = rest.get(end + 1..).unwrap_or("");
        if chunk.is_empty() {
            out.push('&');
            continue;
        }
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(chunk)
            .unwrap_or_default();
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_be_bytes(*b))
            .collect();
        out.push_str(&String::from_utf16_lossy(&units));
    }
    out + rest
}
/// The server's own special-use mark first, then the names the big providers give them.
pub(super) fn role(name: &async_imap::types::Name, label: &str) -> Option<&'static str> {
    use async_imap::types::NameAttribute as At;
    if name.name().eq_ignore_ascii_case("INBOX") {
        return Some("inbox");
    }
    for at in name.attributes() {
        match at {
            At::Sent => return Some("sent"),
            At::Junk => return Some("junk"),
            At::Trash => return Some("trash"),
            At::Archive => return Some("archive"),
            At::Drafts => return Some("drafts"),
            At::All => return Some("all"),
            _ => {}
        }
    }
    named_role(label)
}
/// A role from the folder's own name, for servers that don't mark them.
pub(super) fn named_role(label: &str) -> Option<&'static str> {
    let last = label.to_lowercase();
    let last = last
        .rsplit(['/', '.'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    // Hosts without special-use marks name them in the owner's language (Japanese hosting:
    // the Japanese words for Sent and Trash), so the common names in each are matched.
    Some(match last.as_str() {
        "sent"
        | "sent messages"
        | "sent mail"
        | "sent items"
        | "sent-mail"
        | "已发送"
        | "已发送邮件"
        | "发件箱"
        | "寄件備份"
        | "已傳送"
        | "送信済み"
        | "送信済みアイテム"
        | "送信済みメール"
        | "送信箱"
        | "已寄出"
        | "gesendet"
        | "gesendete elemente"
        | "gesendete objekte"
        | "enviados"
        | "elementos enviados"
        | "envoyés"
        | "messages envoyés"
        | "éléments envoyés"
        | "terkirim"
        | "item terkirim"
        | "inviata"
        | "posta inviata"
        | "보낸편지함"
        | "보낸 편지함"
        | "보낸 항목"
        | "verzonden"
        | "verzonden items"
        | "wysłane"
        | "elementy wysłane"
        | "itens enviados"
        | "отправленные"
        | "gönderilmiş postalar"
        | "gönderilmiş öğeler" => "sent",
        "junk"
        | "spam"
        | "junk e-mail"
        | "junk email"
        | "bulk mail"
        | "垃圾邮件"
        | "垃圾郵件"
        | "迷惑メール"
        | "スパム"
        | "junk-e-mail"
        | "correo no deseado"
        | "indésirables"
        | "courrier indésirable"
        | "posta indesiderata"
        | "스팸"
        | "스팸편지함"
        | "스팸메일함"
        | "정크 메일"
        | "ongewenste e-mail"
        | "wiadomości-śmieci"
        | "lixo eletrônico"
        | "lixo eletrónico"
        | "спам"
        | "нежелательная почта"
        | "gereksiz"
        | "gereksiz e-posta"
        | "önemsiz e-posta" => "junk",
        "trash"
        | "deleted"
        | "deleted messages"
        | "deleted items"
        | "bin"
        | "已删除"
        | "已删除邮件"
        | "垃圾箱"
        | "已刪除"
        | "ゴミ箱"
        | "ごみ箱"
        | "削除済み"
        | "削除済みアイテム"
        | "削除済みメール"
        | "垃圾桶"
        | "刪除的郵件"
        | "已刪除的郵件"
        | "papierkorb"
        | "gelöscht"
        | "gelöschte elemente"
        | "gelöschte objekte"
        | "papelera"
        | "elementos eliminados"
        | "corbeille"
        | "messages supprimés"
        | "éléments supprimés"
        | "sampah"
        | "item terhapus"
        | "cestino"
        | "posta eliminata"
        | "휴지통"
        | "지운편지함"
        | "지운 편지함"
        | "삭제된 항목"
        | "prullenbak"
        | "verwijderde items"
        | "kosz"
        | "elementy usunięte"
        | "lixeira"
        | "lixo"
        | "itens excluídos"
        | "itens eliminados"
        | "корзина"
        | "удаленные"
        | "удалённые"
        | "çöp"
        | "çöp kutusu"
        | "silinmiş öğeler" => "trash",
        "archive" | "archives" | "归档" | "存档" | "封存" | "アーカイブ" | "archiv" | "archivo"
        | "arsip" | "archivio" | "보관함" | "archief" | "archiwum" | "arquivo" | "архив"
        | "arşiv" => "archive",
        "drafts" | "draft" | "草稿" | "草稿箱" | "草稿匣" | "下書き" | "entwürfe"
        | "borradores" | "brouillons" | "draf" | "konsep" | "bozze" | "임시보관함"
        | "임시 보관함" | "concepten" | "wersje robocze" | "kopie robocze" | "rascunhos"
        | "черновики" | "taslaklar" => "drafts",
        _ => return None,
    })
}
pub(super) async fn listing(s: &mut Imap) -> Result<Vec<Value>, String> {
    use async_imap::types::NameAttribute as At;
    let names: Vec<_> = s
        .list(None, Some("*"))
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    let mut taken = Vec::new();
    let mut out: Vec<Value> = names
        .iter()
        .filter(|n| !n.attributes().contains(&At::NoSelect))
        .map(|n| {
            let label = folder_label(n.name());
            // One folder per role; a second "Sent" is just a folder.
            let role = role(n, &label).filter(|r| !taken.contains(r));
            taken.extend(role);
            json!({"name": n.name(), "label": label, "role": role})
        })
        .collect();
    // Gmail archives by taking a message out of the inbox, into All Mail.
    if !taken.contains(&"archive") {
        if let Some(all) = out.iter_mut().find(|f| f["role"] == "all") {
            all["role"] = json!("archive");
        }
    }
    Ok(out)
}
/// Where a mailbox without a Sent folder starts one: beside its other folders, under the same
/// parent (Dovecot hosts such as Xserver keep them all under "INBOX.").
pub(super) fn new_sent(list: &[Value]) -> String {
    list.iter()
        .filter(|f| {
            matches!(
                f["role"].as_str(),
                Some("drafts" | "trash" | "junk" | "archive")
            )
        })
        .filter_map(|f| f["name"].as_str())
        .find_map(|name| {
            name.rfind(['.', '/'])
                .map(|at| format!("{}Sent", &name[..=at]))
        })
        .unwrap_or_else(|| "Sent".into())
}
pub(super) fn find<'a>(list: &'a [Value], role: &str) -> Option<&'a str> {
    list.iter()
        .find(|f| f["role"] == role)
        .and_then(|f| f["name"].as_str())
}
pub(super) async fn folders(a: &Account) -> Result<Value, String> {
    if a.pop {
        return Ok(json!([{"name": "INBOX", "label": "INBOX", "role": "inbox"}]));
    }
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    park(a, s, None);
    Ok(json!(list))
}

pub(super) async fn change(
    app: &App,
    a: &Account,
    folder: &str,
    id: &str,
    body: &Value,
) -> Result<Value, String> {
    if a.pop {
        let seen = body["seen"]
            .as_bool()
            .filter(|_| body.as_object().is_some_and(|fields| fields.len() == 1));
        let Some(seen) = seen else {
            return Err("POP3 邮箱不能标记或移动邮件".into());
        };
        let ids: Vec<_> = id.split(',').collect();
        let mut pop = Pop::open(a).await?;
        let available = pop.ids().await?;
        pop.quit().await?;
        if !ids
            .iter()
            .all(|id| available.iter().any(|(_, uid)| uid == id))
        {
            return Err("没有这封邮件".into());
        }
        mark_pop(app, a, &ids, seen).map_err(|e| e.to_string())?;
        return Ok(json!({"changed": true}));
    }
    let mut s = imap(a).await?;
    s.select(folder).await.map_err(failed)?;
    let id = uids(id)?;
    for (key, flag) in [("seen", "\\Seen"), ("flagged", "\\Flagged")] {
        if let Some(on) = body[key].as_bool() {
            let sign = if on { '+' } else { '-' };
            store(&mut s, &id, sign, flag).await?;
        }
    }
    if let Some(to) = body["move_to"].as_str() {
        mv(&mut s, &id, to).await?;
    }
    park(a, s, Some(folder));
    Ok(json!({"changed": true}))
}
/// Sets (`+`) or clears (`-`) a flag on these letters; none is nothing to do.
async fn store(s: &mut Imap, which: &str, sign: char, flag: &str) -> Result<(), String> {
    if which.is_empty() {
        return Ok(());
    }
    // async-imap's STORE and EXPUNGE streams omit the tagged completion status.
    s.run_command_and_check_ok(format!("UID STORE {which} {sign}FLAGS ({flag})"))
        .await
        .map_err(failed)
}
fn offers(caps: &async_imap::types::Capabilities, extension: &str) -> bool {
    use async_imap::types::Capability;
    caps.iter()
        .any(|cap| matches!(cap, Capability::Atom(name) if name.eq_ignore_ascii_case(extension)))
}
pub(super) async fn remove(a: &Account, folder: &str, id: &str) -> Result<Value, String> {
    if a.pop {
        let mut pop = Pop::open(a).await?;
        let numbers = pop.ids().await?;
        for one in id.split(',') {
            let n = numbers
                .iter()
                .find(|(_, uid)| uid == one)
                .map(|(n, _)| n)
                .ok_or("没有这封邮件")?;
            pop.say(&format!("DELE {n}")).await?;
        }
        // POP deletes only on a clean QUIT.
        pop.quit().await?;
        return Ok(json!({"deleted": true}));
    }
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    s.select(folder).await.map_err(failed)?;
    let id = uids(id)?;
    if let Some(trash) = find(&list, "trash").filter(|t| *t != folder) {
        mv(&mut s, &id, trash).await?;
        park(a, s, Some(folder));
        return Ok(json!({"deleted": true, "to": trash}));
    }
    expunge(&mut s, &id).await?;
    park(a, s, Some(folder));
    Ok(json!({"deleted": true}))
}
/// Moves the validated UID set from the selected folder.
pub(super) async fn mv(s: &mut Imap, id: &str, to: &str) -> Result<(), String> {
    use async_imap::types::Capability;

    let caps = s.capabilities().await.map_err(failed)?;
    if offers(&caps, "MOVE") || offers(&caps, "IMAP4rev2") {
        // A failed MOVE may have already moved some of the UIDs.
        return s.uid_mv(id, to).await.map_err(failed);
    }
    if !caps.has(&Capability::Imap4rev1) || !offers(&caps, "UIDPLUS") {
        return Err("邮件服务器不支持安全移动邮件".into());
    }
    s.uid_copy(id, to).await.map_err(failed)?;
    s.run_command_and_check_ok(format!("UID STORE {id} +FLAGS.SILENT (\\Deleted)"))
        .await
        .map_err(failed)?;
    s.run_command_and_check_ok(format!("UID EXPUNGE {id}"))
        .await
        .map_err(failed)
}
/// Deletes these letters of the selected folder for good.
pub(super) async fn expunge(s: &mut Imap, id: &str) -> Result<(), String> {
    let deleted = "\\Deleted";
    if offers(&s.capabilities().await.map_err(failed)?, "UIDPLUS") {
        store(s, id, '+', deleted).await?;
        return s
            .run_command_and_check_ok(format!("UID EXPUNGE {id}"))
            .await
            .map_err(failed);
    }
    // EXPUNGE takes every letter in the folder marked \Deleted, not only these: whatever else
    // was marked is unmarked for it and marked again after, also when it failed.
    let ours: Vec<&str> = id.split(',').collect();
    let others = s
        .uid_search("DELETED")
        .await
        .map_err(failed)?
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| !ours.contains(&n.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    store(s, &others, '-', deleted).await?;
    let done = match store(s, id, '+', deleted).await {
        Ok(()) => s.run_command_and_check_ok("EXPUNGE").await.map_err(failed),
        refused => refused,
    };
    let marked = store(s, &others, '+', deleted).await;
    done.and(marked)
}
