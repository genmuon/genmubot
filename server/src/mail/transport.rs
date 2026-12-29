//! Bounded TLS/TCP streams, IMAP connection pooling, XOAUTH2, and POP3 transport.
use super::*;
use async_imap::imap_proto::{MailboxDatum, Response};
use std::collections::HashSet;

pub(super) trait Io: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> Io for T {}
pub(super) type Stream = Box<dyn Io>;

/// A server that goes quiet mid-answer fails the command after `limit` instead of holding it,
/// and with it every widget's schedule, forever. The clock starts when an answer is awaited and
/// restarts with each byte, so a long letter coming slowly still comes.
#[derive(Debug)]
pub(super) struct Quiet<S> {
    pub(super) inner: S,
    pub(super) limit: Duration,
    pub(super) deadline: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}
impl<S: AsyncRead + Unpin> AsyncRead for Quiet<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::future::Future;
        use std::task::Poll;
        if let Poll::Ready(read) = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf) {
            self.deadline = None;
            return Poll::Ready(read);
        }
        let limit = self.limit;
        let deadline = self
            .deadline
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for Quiet<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        // A new command: a wait given up on before (a parked session) is not counted against it.
        self.deadline = None;
        std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
pub(super) fn bounded<S: Io + 'static>(inner: S) -> Stream {
    Box::new(Quiet {
        inner,
        limit: WAIT,
        deadline: None,
    })
}

/// Always TLS from the first byte: 993 and 995. Tests talk plain to a server on this machine.
pub(super) async fn connect(
    (host, port): &(String, u16),
    allow_loopback_plain: bool,
) -> Result<Stream, String> {
    let tcp = tokio::time::timeout(WAIT, tokio::net::TcpStream::connect((host.as_str(), *port)))
        .await
        .map_err(|_| UNREACHABLE)?
        .map_err(|_| UNREACHABLE)?;
    if allow_loopback_plain && host == "127.0.0.1" {
        return Ok(bounded(tcp));
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| UNREACHABLE)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| UNREACHABLE)?;
    let tls = tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(config)).connect(name, tcp),
    )
    .await
    .map_err(|_| UNREACHABLE)?
    .map_err(|_| UNREACHABLE)?;
    Ok(bounded(tls))
}

/// SASL XOAUTH2, as Google and Microsoft both take it: the token once, then nothing for the
/// error the server may send back.
pub(super) struct Xoauth2(Option<String>);
impl async_imap::Authenticator for Xoauth2 {
    type Response = String;
    fn process(&mut self, _: &[u8]) -> String {
        self.0.take().unwrap_or_default()
    }
}
pub(super) type Imap = async_imap::Session<Stream>;
/// Signing in is most of the wait (Gmail takes seconds), so a mailbox's sessions are kept between
/// requests. Several each: the panel asks for its folders and its list at the same time. Each
/// with when it was parked and the folder it was left in, where that is known.
pub(super) type Kept = Vec<(Imap, std::time::SystemTime, Option<String>)>;
pub(super) static IDLE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Kept>>> =
    std::sync::LazyLock::new(Default::default);
/// Under the 30 minutes an IMAP server may keep a quiet session.
pub(super) const KEEP: Duration = Duration::from_secs(25 * 60);
/// How long since, by the wall clock: a computer asleep in between has lost the session.
pub(super) fn quiet(at: std::time::SystemTime) -> Duration {
    at.elapsed().unwrap_or(Duration::MAX)
}
pub(super) fn idle_key(a: &Account) -> String {
    use ring::{hmac, rand::SystemRandom};
    // A cache key only needs to match inside this process. Do not retain a reusable
    // password digest in the session pool or the recently read message cache.
    static CACHE_TAG_KEY: std::sync::LazyLock<hmac::Key> = std::sync::LazyLock::new(|| {
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).expect("system randomness")
    });
    let tag = hmac::sign(&CACHE_TAG_KEY, a.password.as_bytes());
    let id = crate::checkpoints::hex(tag.as_ref());
    format!("{}:{}:{}:{id}", a.incoming.0, a.incoming.1, a.user)
}
pub(super) async fn imap(a: &Account) -> Result<Imap, String> {
    let key = idle_key(a);
    loop {
        let kept = IDLE.lock().unwrap().get_mut(&key).and_then(Vec::pop);
        let Some((mut s, at, _)) = kept else { break };
        if quiet(at) < KEEP && alive(&mut s).await {
            return Ok(s);
        }
    }
    login(a).await
}
/// A server that dropped it quietly may not answer at all, and one that hung up says nothing
/// more: `noop()` takes that silence for its answer, so the answer itself is waited for.
pub(super) async fn alive(s: &mut Imap) -> bool {
    let answer = s.run_command_and_check_ok("NOOP");
    matches!(
        tokio::time::timeout(Duration::from_secs(5), answer).await,
        Ok(Ok(()))
    )
}
/// Runs a command that reads, handing each of its answers to `each`. async-imap's own LIST,
/// SEARCH and FETCH end alike whether the server finished, refused or hung up, so what they
/// brought cannot be told from everything there is.
pub(super) async fn ask(
    s: &mut Imap,
    command: &str,
    mut each: impl FnMut(&Response<'_>),
) -> Result<(), async_imap::error::Error> {
    use async_imap::{error::Error, imap_proto::Status};
    let id = s.run_command(command).await?;
    while let Some(answer) = s.read_response().await? {
        match answer.parsed() {
            Response::Done {
                tag,
                status,
                outcome,
            } if *tag == id => {
                let said = || format!("info: {:?}", outcome.information);
                return match status {
                    Status::Ok => Ok(()),
                    Status::No => Err(Error::No(said())),
                    _ => Err(Error::Bad(said())),
                };
            }
            answer => each(answer),
        }
    }
    Err(Error::ConnectionLost)
}
/// The server took the command and would not carry it out; the session is still good.
pub(super) fn refused(e: &async_imap::error::Error) -> bool {
    use async_imap::error::Error;
    matches!(e, Error::No(_) | Error::Bad(_))
}
/// The UIDs in the selected folder that `query` finds.
pub(super) async fn search(s: &mut Imap, query: &str) -> Result<HashSet<u32>, String> {
    let mut found = HashSet::new();
    ask(s, &format!("UID SEARCH {query}"), |answer| {
        if let Response::MailboxData(MailboxDatum::Search(uids)) = answer {
            found.extend(uids);
        }
    })
    .await
    .map_err(failed)?;
    Ok(found)
}
/// One left in `folder` that still answers: it has nothing to select. Gmail takes a seventh of a
/// second over any command, and a letter is opened right after the list or the letter before it.
pub(super) async fn left_in(a: &Account, folder: &str) -> Option<Imap> {
    let mut s = {
        let mut idle = IDLE.lock().unwrap();
        let kept = idle.get_mut(&idle_key(a))?;
        let at = kept
            .iter()
            .position(|(_, at, left)| left.as_deref() == Some(folder) && quiet(*at) < KEEP)?;
        kept.swap_remove(at).0
    };
    alive(&mut s).await.then_some(s)
}
/// Done with it: back to wait for the next request instead of logging out. `folder` is the one
/// it has selected, when the caller knows.
pub(super) fn park(a: &Account, s: Imap, folder: Option<&str>) {
    prune_idle();
    let mut idle = IDLE.lock().unwrap();
    let kept = idle.entry(idle_key(a)).or_default();
    // Known limit: four a mailbox is more than the panel ever asks for at once.
    if kept.len() < 4 {
        kept.push((s, std::time::SystemTime::now(), folder.map(str::to_owned)));
    }
}
/// Sweep expired cached raw MIME bodies and expired idle IMAP sessions.
pub fn prune_idle() {
    let expired_imap: Vec<Imap> = {
        let mut idle = IDLE.lock().unwrap();
        let mut dropped = Vec::new();
        // A renewed token is a new key: nothing asks again for what waits under the old one.
        idle.retain(|_, kept| {
            let mut i = 0;
            while i < kept.len() {
                if quiet(kept[i].1) >= KEEP {
                    dropped.push(kept.swap_remove(i).0);
                } else {
                    i += 1;
                }
            }
            !kept.is_empty()
        });
        dropped
    };
    drop(expired_imap);
    prune_read(&mut READ.lock().unwrap(), Instant::now());
}
pub(super) async fn login(a: &Account) -> Result<Imap, String> {
    let mut client = async_imap::Client::new(connect(&a.incoming, a.allow_loopback_plain).await?);
    client.read_response().await.map_err(|_| UNREACHABLE)?;
    let (session, turned_away) = if a.google || a.microsoft {
        let line = format!("user={}\x01auth=Bearer {}\x01\x01", a.user, a.password);
        let signing_in = client.authenticate("XOAUTH2", Xoauth2(Some(line)));
        let turned_away = if a.google {
            GOOGLE_REFUSED
        } else {
            MICROSOFT_REFUSED
        };
        (tokio::time::timeout(WAIT, signing_in).await, turned_away)
    } else {
        let signing_in = client.login(&a.user, &a.password);
        (tokio::time::timeout(WAIT, signing_in).await, REFUSED)
    };
    let mut session = session.map_err(|_| UNREACHABLE)?.map_err(|(e, _)| {
        // Only an answer turns the sign-in away; a dropped connection says nothing of it.
        if refused(&e) || matches!(e, async_imap::error::Error::Validate(_)) {
            note("the IMAP server refused the sign-in", &e);
            turned_away.to_owned()
        } else {
            failed(e)
        }
    })?;
    // NetEase refuses SELECT ("Unsafe Login") from a client that never said who it is.
    let _ = session
        .id([("name", Some("genmubot")), ("version", Some("1"))])
        .await;
    Ok(session)
}
const DENIED: &str = "邮件服务器拒绝了这个操作";
/// The server's own words stay in this server's log.
pub(super) fn note(what: &str, said: impl std::fmt::Display) {
    let said: String = said.to_string().chars().take(200).collect();
    eprintln!("mail: {what}: {said:?}");
}
pub(super) fn failed(e: async_imap::error::Error) -> String {
    use async_imap::error::Error;
    match &e {
        Error::Io(_) | Error::ConnectionLost => {
            note("the IMAP connection failed", &e);
            UNREACHABLE.to_owned()
        }
        e if refused(e) => {
            note("the IMAP server refused", e);
            DENIED.to_owned()
        }
        // An answer that would not parse can carry a letter, so its text is not logged.
        _ => {
            eprintln!("mail: the IMAP server's answer could not be used");
            "邮件服务器出错，请重试".to_owned()
        }
    }
}

/// POP3 is a dozen lines of text, so it is spoken here rather than pulled in.
pub(super) struct Pop(BufReader<Stream>);
impl Pop {
    pub(super) async fn open(a: &Account) -> Result<Self, String> {
        let mut pop = Self(BufReader::new(
            connect(&a.incoming, a.allow_loopback_plain).await?,
        ));
        pop.line().await?;
        pop.say(&format!("USER {}", a.user)).await?;
        pop.say(&format!("PASS {}", a.password))
            .await
            .map_err(|e| if e == DENIED { REFUSED.into() } else { e })?;
        Ok(pop)
    }
    pub(super) async fn line(&mut self) -> Result<String, String> {
        let mut line = String::new();
        let read = tokio::time::timeout(WAIT, self.0.read_line(&mut line))
            .await
            .map_err(|_| UNREACHABLE)?
            .map_err(|_| UNREACHABLE)?;
        if read == 0 {
            return Err(UNREACHABLE.into());
        }
        line.starts_with("+OK")
            .then_some(line)
            .ok_or_else(|| DENIED.to_owned())
    }
    pub(super) async fn say(&mut self, command: &str) -> Result<String, String> {
        if command.contains(['\r', '\n']) {
            return Err("命令里不能有换行".into());
        }
        self.0
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .await
            .map_err(|_| UNREACHABLE)?;
        self.line().await
    }
    /// A multi-line answer, dot-stuffing undone.
    pub(super) async fn many(&mut self, command: &str) -> Result<Vec<u8>, String> {
        self.say(command).await?;
        let mut all = Vec::new();
        loop {
            let mut line = Vec::new();
            let read = tokio::time::timeout(WAIT, self.0.read_until(b'\n', &mut line))
                .await
                .map_err(|_| UNREACHABLE)?
                .map_err(|_| UNREACHABLE)?;
            if read == 0 || line == b".\r\n" || line == b".\n" {
                return Ok(all);
            }
            all.extend_from_slice(line.strip_prefix(b".").unwrap_or(&line));
        }
    }
    /// Message numbers by their lasting ids, oldest first.
    pub(super) async fn ids(&mut self) -> Result<Vec<(String, String)>, String> {
        let list = self.many("UIDL").await?;
        Ok(String::from_utf8_lossy(&list)
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(n, id)| (n.to_owned(), id.trim().to_owned()))
            .collect())
    }
    pub(super) async fn number(&mut self, id: &str) -> Result<String, String> {
        self.ids()
            .await?
            .into_iter()
            .find(|(_, uid)| uid == id)
            .map(|(n, _)| n)
            .ok_or_else(|| GONE.to_owned())
    }
    pub(super) async fn quit(mut self) -> Result<(), String> {
        self.say("QUIT").await.map(|_| ())
    }
}
