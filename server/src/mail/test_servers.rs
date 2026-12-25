//! Mock POP3 / SMTP / IMAP servers for unit and cross-crate enterprise tests.
#![allow(dead_code)]
use super::*;
use tokio::io::AsyncReadExt;

pub fn fields(protocol: &str, port: u16, out: u16) -> BTreeMap<String, String> {
    [
        ("protocol", protocol.to_owned()),
        ("address", "me@example.test".into()),
        ("password", "secret".into()),
        ("in_host", "127.0.0.1".into()),
        ("in_port", port.to_string()),
        ("out_host", "127.0.0.1".into()),
        ("out_port", out.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}
pub(super) const MAIL: &str = "From: =?UTF-8?B?5byg5LiJ?= <zhang@example.test>\r\nTo: me@example.test\r\nSubject: =?UTF-8?B?5ZGo5oql?=\r\nDate: Mon, 02 Nov 2026 09:00:00 +0000\r\nMessage-ID: <one@example.test>\r\n\r\nHello there\r\n";

/// A POP3 server that answers one session from a fixed mailbox.
pub async fn pop_server(deleted: Arc<Mutex<Vec<String>>>, mail: &'static str) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let deleted = deleted.clone();
            tokio::spawn(async move {
                let (r, mut w) = socket.into_split();
                let mut r = BufReader::new(r);
                w.write_all(b"+OK ready\r\n").await.unwrap();
                let mut line = String::new();
                while r.read_line(&mut line).await.unwrap() > 0 {
                    let reply = match line.trim() {
                        "PASS wrong" => "-ERR no\r\n".to_owned(),
                        "UIDL" => "+OK\r\n1 a1\r\n.\r\n".into(),
                        "TOP 1 0" => format!(
                            "+OK\r\n{}.\r\n",
                            mail.split("\r\n\r\n").next().unwrap().to_owned() + "\r\n\r\n"
                        ),
                        "RETR 1" => format!("+OK\r\n{mail}.\r\n"),
                        "DELE 1" => {
                            deleted.lock().unwrap().push("a1".into());
                            "+OK\r\n".into()
                        }
                        _ => "+OK\r\n".into(),
                    };
                    w.write_all(reply.as_bytes()).await.unwrap();
                    line.clear();
                }
            });
        }
    });
    port
}

/// What a token sign-in said, with the separators made readable: `user=..|auth=Bearer ..||`.
fn xoauth2(encoded: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    String::from_utf8(STANDARD.decode(encoded.trim()).unwrap())
        .unwrap()
        .replace('\x01', "|")
}
/// An SMTP server that takes any login and keeps what it was sent. A token sign-in is kept
/// too, and the token `no-smtp` is refused the way Microsoft refuses a mailbox with SMTP off,
/// `wrong` the way it refuses a bad sign-in and `asked` with a question first.
pub async fn smtp_server(sent: Arc<Mutex<String>>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let sent = sent.clone();
            tokio::spawn(async move {
                let (r, mut w) = socket.into_split();
                let mut r = BufReader::new(r);
                w.write_all(b"220 ready\r\n").await.unwrap();
                let mut line = String::new();
                let mut data = false;
                while r.read_line(&mut line).await.unwrap() > 0 {
                    let reply = if data {
                        sent.lock().unwrap().push_str(&line);
                        if line == ".\r\n" {
                            data = false;
                            "250 ok\r\n"
                        } else {
                            ""
                        }
                    } else if line.starts_with("EHLO") {
                        // Not the computer's name: lettre's `hostname` feature stays off.
                        assert_eq!(line, "EHLO [127.0.0.1]\r\n");
                        "250-hi\r\n250 AUTH PLAIN LOGIN XOAUTH2\r\n"
                    } else if let Some(token) = line.strip_prefix("AUTH XOAUTH2 ") {
                        let said = xoauth2(token);
                        sent.lock()
                            .unwrap()
                            .push_str(&format!("XOAUTH2 {said}\r\n"));
                        if said.contains("Bearer no-smtp|") {
                            "535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Mailbox.\r\n"
                        } else if said.contains("Bearer wrong|") {
                            "535 5.7.139 Authentication unsuccessful, the user credentials were incorrect.\r\n"
                        } else if said.contains("Bearer asked|") {
                            "334 eyJzdGF0dXMiOiI0MDAifQ==\r\n"
                        } else {
                            "235 ok\r\n"
                        }
                    } else if line.starts_with("AUTH") {
                        "235 ok\r\n"
                    } else if line.starts_with("DATA") {
                        data = true;
                        "354 go\r\n"
                    } else if line.starts_with("QUIT") {
                        "221 bye\r\n"
                    } else {
                        "250 ok\r\n"
                    };
                    w.write_all(reply.as_bytes()).await.unwrap();
                    line.clear();
                }
                let _ = r.read_to_end(&mut Vec::new()).await;
            });
        }
    });
    port
}

/// An IMAP server with one message, uid 7, that logs every command it is given. A token
/// sign-in is logged as what it said, and the token `refused` is turned away.
pub async fn imap_server(heard: Arc<Mutex<Vec<String>>>) -> u16 {
    imap_server_with(heard, "IMAP4rev1 mOvE UIDPLUS", None, None, None).await
}

pub(super) struct ImapPause {
    pub(super) command: &'static str,
    pub(super) reached: tokio::sync::Notify,
    pub(super) resume: tokio::sync::Notify,
}

pub struct ImapInbox {
    pub validity: u32,
    pub uids: Vec<u32>,
}

pub async fn imap_server_with_inbox(inbox: Arc<Mutex<ImapInbox>>) -> u16 {
    imap_server_with(
        Arc::default(),
        "IMAP4rev1 mOvE UIDPLUS",
        None,
        None,
        Some(inbox),
    )
    .await
}

/// `refuse` is the start of the commands answered NO, or `damaged N`: every FETCH by UID that
/// asks for letter N.
pub(super) async fn imap_server_with(
    heard: Arc<Mutex<Vec<String>>>,
    capabilities: &'static str,
    refuse: Option<&'static str>,
    pause: Option<Arc<ImapPause>>,
    inbox: Option<Arc<Mutex<ImapInbox>>>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(async move {
        loop {
            let seen = seen.clone();
            let (socket, _) = listener.accept().await.unwrap();
            let heard = heard.clone();
            let pause = pause.clone();
            let inbox = inbox.clone();
            tokio::spawn(async move {
                let (r, mut w) = socket.into_split();
                let mut r = BufReader::new(r);
                w.write_all(b"* OK ready\r\n").await.unwrap();
                let mut line = String::new();
                let mut sent_listing = if refuse == Some("CREATE ") {
                    ""
                } else {
                    "* LIST () \"/\" \"Sent Messages\"\r\n"
                };
                while r.read_line(&mut line).await.unwrap() > 0 {
                    let (tag, command) = line.trim().split_once(' ').unwrap();
                    let (tag, command) = (tag.to_owned(), command.to_owned());
                    heard.lock().unwrap().push(command.clone());
                    if let Some(pause) = &pause {
                        if command.starts_with(pause.command) {
                            pause.reached.notify_one();
                            pause.resume.notified().await;
                        }
                    }
                    let damaged = |letter| {
                        let set = command.strip_prefix("UID FETCH ").unwrap_or_default();
                        let set = set.split(' ').next().unwrap();
                        set.split(',').any(|uid| uid == letter)
                    };
                    if refuse.is_some_and(|what| match what.strip_prefix("damaged ") {
                        Some(letter) => damaged(letter),
                        None => command.starts_with(what),
                    }) {
                        let reason = if command.starts_with("CREATE ") {
                            sent_listing = "* LIST (\\Sent) \"/\" \"Sent\"\r\n";
                            "Mailbox already exists"
                        } else {
                            "Operation denied"
                        };
                        w.write_all(format!("{tag} NO {reason}\r\n").as_bytes())
                            .await
                            .unwrap();
                        line.clear();
                        continue;
                    }
                    if command == "AUTHENTICATE XOAUTH2" {
                        w.write_all(b"+ \r\n").await.unwrap();
                        line.clear();
                        r.read_line(&mut line).await.unwrap();
                        let said = xoauth2(&line);
                        let reply = if said.contains("Bearer refused|") {
                            "NO AUTHENTICATE failed."
                        } else {
                            "OK done"
                        };
                        heard.lock().unwrap().push(format!("XOAUTH2 {said}"));
                        w.write_all(format!("{tag} {reply}\r\n").as_bytes())
                            .await
                            .unwrap();
                        line.clear();
                        continue;
                    }
                    if command.starts_with("APPEND") {
                        let size: usize = command
                            .rsplit('{')
                            .next()
                            .unwrap()
                            .trim_end_matches('}')
                            .parse()
                            .unwrap();
                        w.write_all(b"+ go\r\n").await.unwrap();
                        let mut content = vec![0; size + 2];
                        r.read_exact(&mut content).await.unwrap();
                        heard
                            .lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&content).into_owned());
                        w.write_all(format!("{tag} OK done\r\n").as_bytes())
                            .await
                            .unwrap();
                        line.clear();
                        continue;
                    }
                    let seen_flag = || {
                        if seen.load(std::sync::atomic::Ordering::Relaxed) {
                            "\\Seen"
                        } else {
                            ""
                        }
                    };
                    let header = MAIL.split("\r\n\r\n").next().unwrap().to_owned() + "\r\n\r\n";
                    let untagged = match command.split(' ').next().unwrap() {
                        "LOGIN" if command.ends_with("wrong\"") => {
                            w.write_all(format!("{tag} NO bad\r\n").as_bytes())
                                .await
                                .unwrap();
                            line.clear();
                            continue;
                        }
                        "CAPABILITY" => format!("* CAPABILITY {capabilities}\r\n"),
                        "SELECT" => {
                            if let Some(mailbox) = &inbox {
                                let mailbox = mailbox.lock().unwrap();
                                format!(
                                    "* {} EXISTS\r\n* FLAGS (\\Seen)\r\n* OK [UIDVALIDITY {}] active\r\n",
                                    mailbox.uids.len(),
                                    mailbox.validity
                                )
                            } else {
                                "* 1 EXISTS\r\n* FLAGS (\\Seen)\r\n".to_owned()
                            }
                        }
                        "FETCH" => format!(
                            "* 1 FETCH (UID 7 FLAGS ({}) BODY[HEADER] {{{}}}\r\n{header})\r\n",
                            seen_flag(),
                            header.len()
                        ),
                        "UID" if command.contains("BODY.PEEK[HEADER") => {
                            if let Some(mailbox) = &inbox {
                                let mailbox = mailbox.lock().unwrap();
                                let requested = command.split_whitespace().nth(2).unwrap();
                                mailbox.uids.iter().enumerate()
                                    .filter(|(_, uid)| requested.split(',').any(|id| id.parse() == Ok(**uid)))
                                    .map(|(index, uid)| {
                                        format!("* {} FETCH (UID {uid} FLAGS () BODY[HEADER] {{{}}}\r\n{header})\r\n", index + 1, header.len())
                                    })
                                    .collect()
                            } else {
                                format!(
                                    "* 1 FETCH (UID 7 FLAGS ({}) BODY[HEADER] {{{}}}\r\n{header})\r\n",
                                    seen_flag(), header.len()
                                )
                            }
                        }
                        // Letter 5 was marked deleted elsewhere and must outlive EXPUNGE.
                        "UID" if command == "UID SEARCH DELETED" => "* SEARCH 5 7\r\n".into(),
                        "UID"
                            if inbox.is_none()
                                && matches!(
                                    command.as_str(),
                                    "UID SEARCH SEEN" | "UID SEARCH UNSEEN"
                                ) =>
                        {
                            if seen.load(std::sync::atomic::Ordering::Relaxed)
                                == (command == "UID SEARCH SEEN")
                            {
                                "* SEARCH 7\r\n".into()
                            } else {
                                "* SEARCH\r\n".into()
                            }
                        }
                        "UID" if command.starts_with("UID SEARCH") => {
                            if let Some(mailbox) = &inbox {
                                let mailbox = mailbox.lock().unwrap();
                                let highest =
                                    mailbox.uids.iter().copied().max().unwrap_or_default();
                                let asked = |uid: u32| match command
                                    .strip_prefix("UID SEARCH UID ")
                                    .map(|set| set.split_once(':').ok_or(set))
                                {
                                    Some(Ok((first, _))) => {
                                        uid >= first.parse::<u32>().unwrap_or_default().min(highest)
                                    }
                                    Some(Err(set)) => set.split(',').any(|n| n.parse() == Ok(uid)),
                                    None => true,
                                };
                                let matches = mailbox
                                    .uids
                                    .iter()
                                    .filter(|uid| asked(**uid))
                                    .map(|uid| format!(" {uid}"))
                                    .collect::<String>();
                                format!("* SEARCH{matches}\r\n")
                            } else {
                                let asked = command
                                    .strip_prefix("UID SEARCH UID ")
                                    .filter(|set| !set.contains(':'))
                                    .unwrap_or("7");
                                format!("* SEARCH {}\r\n", asked.replace(',', " "))
                            }
                        }
                        "UID" if command.starts_with("UID FETCH 404 ") => String::new(),
                        // And hangs up on this one.
                        "UID" if command.starts_with("UID FETCH 500 ") => break,
                        "UID" if command.starts_with("UID FETCH") => {
                            if !command.contains("BODY.PEEK[]") {
                                seen.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                            let uid = if inbox.is_some() {
                                command.split_whitespace().nth(2).unwrap()
                            } else {
                                "7"
                            };
                            format!(
                                "* 1 FETCH (UID {uid} FLAGS ({}) BODY[] {{{}}}\r\n{MAIL})\r\n",
                                seen_flag(),
                                MAIL.len()
                            )
                        }
                        "UID" if command.starts_with("UID STORE") => {
                            if command.ends_with("(\\Seen)") {
                                seen.store(
                                    command.contains("+FLAGS"),
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                            }
                            "* 1 FETCH (UID 7 FLAGS (\\Seen))\r\n".into()
                        }
                        "EXPUNGE" => "* 1 EXPUNGE\r\n".into(),
                        "LIST" => format!(
                            concat!(
                                "* LIST () \"/\" \"INBOX\"\r\n",
                                "* LIST (\\Archive) \"/\" \"Archive\"\r\n",
                                "* LIST (\\Trash) \"/\" \"&XfJSIJZk-\"\r\n",
                                "{}",
                                "* LIST (\\Drafts) \"/\" \"Drafts\"\r\n",
                                "* LIST (\\Noselect) \"/\" \"[Gmail]\"\r\n",
                            ),
                            sent_listing,
                        ),
                        "LOGOUT" => "* BYE\r\n".into(),
                        _ => String::new(),
                    };
                    w.write_all(format!("{untagged}{tag} OK done\r\n").as_bytes())
                        .await
                        .unwrap();
                    line.clear();
                }
            });
        }
    });
    port
}
