//! The client half of a document open on the server (docs/space.md): what the
//! server has, what was typed here and not posted yet, and everyone else's carets. It only
//! turns replies into state and state into requests; the caller does the HTTP.
use super::*;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub name: String,
    /// `{"anchor", "head"}` on a page ([`Replica::place`] turns it into bytes), `{"row", "field"}`
    /// in a table, `null` until it moves.
    pub cursor: Value,
}

/// What a poll brought.
#[derive(Debug, Default, PartialEq)]
pub struct News {
    /// The text or cells changed.
    pub changed: bool,
    /// Someone came, left or moved their caret.
    pub peers: bool,
    /// Renamed or moved: ask with this path from now on.
    pub moved: Option<String>,
    /// Deleted.
    pub gone: bool,
    /// The server could not save, in a sentence.
    pub error: Option<String>,
    /// Join again, then [`Replica::rejoin`].
    pub reset: bool,
}

pub struct Replica {
    pub kind: Kind,
    pub writable: bool,
    /// What this client shows and types into.
    pub doc: Doc,
    /// What the server has, as far as this client knows: `doc` without what is still unsent.
    server: Doc,
    generation: String,
    seq: u64,
    /// Where the server had it at the last join, in words of its own: sent when joining again, it
    /// finds the document however it moved since.
    pub at: Value,
    pub peers: BTreeMap<String, Peer>,
    sending: Option<Vec<u8>>,
    /// Who else changed it since this person last left it: `{"who": […], "then": id}`
    /// (docs/space.md). Taken once looked at.
    pub changed: Option<Value>,
    /// Posts whose replies never came, oldest first: the server may have taken them in anyway.
    unsure: Vec<Vec<u8>>,
}

fn bytes(value: &Value) -> Option<Vec<u8>> {
    B64.decode(value.as_str()?).ok()
}

fn peer(value: &Value) -> Option<(String, Peer)> {
    let client = value["client"].as_str()?.to_owned();
    let name = value["name"].as_str().unwrap_or_default().to_owned();
    Some((
        client,
        Peer {
            name,
            cursor: value["cursor"].clone(),
        },
    ))
}

fn by_line<'a>(old: &'a str, new: &'a str) -> similar::TextDiff<'a, 'a, 'a, str> {
    similar::TextDiff::configure()
        .timeout(std::time::Duration::from_millis(200))
        .diff_lines(old, new)
}

impl Replica {
    /// From what `POST /api/space/live/join` answered.
    pub fn join(reply: &Value) -> Result<Replica, String> {
        let kind = match reply["kind"].as_str() {
            Some("page") => Kind::Page,
            Some("table") => Kind::Table,
            _ => return Err("Not a document".into()),
        };
        let state = bytes(&reply["state"]).ok_or("Not a document")?;
        let (doc, server) = (doc(), doc());
        apply(&doc, &state)?;
        apply(&server, &state)?;
        Ok(Replica {
            kind,
            writable: reply["writable"].as_bool().unwrap_or(false),
            doc,
            server,
            generation: reply["generation"].as_str().unwrap_or_default().to_owned(),
            seq: reply["seq"].as_u64().unwrap_or(0),
            at: reply["at"].clone(),
            peers: reply["peers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(peer)
                .collect(),
            sending: None,
            changed: Some(reply["changed"].clone()).filter(Value::is_object),
            unsure: Vec::new(),
        })
    }

    /// Joined again after [`News::reset`], keeping what was typed here and not sent yet. In a
    /// document that may not be changed any more it stays unsent.
    pub fn rejoin(&mut self, reply: &Value) -> Result<(), String> {
        let fresh = Replica::join(reply)?;
        if fresh.generation == self.generation {
            // The same document on the server; this one only fell behind.
            let state = bytes(&reply["state"]).ok_or("Not a document")?;
            apply(&self.doc, &state)?;
            apply(&self.server, &state)?;
            self.seq = fresh.seq;
            self.at = fresh.at;
            self.peers = fresh.peers;
            self.writable = fresh.writable;
            self.sending = None;
            self.unsure.clear();
            return Ok(());
        }
        let mine = self.text();
        let base = self.base(&text(&fresh.doc, self.kind));
        if mine != base {
            rebase(self.kind, &base, &mine, &fresh.doc)?;
        }
        // Still news only as the first join told it.
        let changed = self.changed.take();
        *self = fresh;
        self.changed = changed;
        Ok(())
    }

    /// What the server had before it started again: what this client knows it had, or that with
    /// a post whose reply never came or is still on its way, whichever is nearest to what it has
    /// now (`theirs`). Starting from the right one keeps a change that did arrive from going in
    /// twice.
    fn base(&self, theirs: &str) -> String {
        let known = state(&self.server);
        let first = text(&self.server, self.kind);
        let there: std::collections::HashSet<&str> = theirs.lines().collect();
        let mut nearest = by_line(&first, theirs).ratio();
        let mut best = first.clone();
        for update in self.unsure.iter().chain(&self.sending) {
            let maybe = doc();
            if apply(&maybe, &known)
                .and_then(|_| apply(&maybe, update))
                .is_err()
            {
                continue;
            }
            let maybe = text(&maybe, self.kind);
            // Words that are not there did not arrive, however near the rest is: they still go in.
            let missing = by_line(&first, &maybe).iter_all_changes().any(|line| {
                let words = line.value().lines().next().unwrap_or_default();
                line.tag() == similar::ChangeTag::Insert && !there.contains(words)
            });
            let how_near = by_line(&maybe, theirs).ratio();
            if how_near > nearest && !missing {
                (best, nearest) = (maybe, how_near);
            }
        }
        best
    }

    pub fn text(&self) -> String {
        text(&self.doc, self.kind)
    }

    /// A page typed into: it now says `new`.
    pub fn set(&mut self, new: &str) -> Result<(), String> {
        set(&self.doc, self.kind, new).map(|_| ())
    }

    /// A table changed here.
    pub fn edit(&mut self, edits: &[table::Edit]) {
        table::edit(&self.doc, edits);
    }

    /// Whether something typed here is not known to be on the server.
    pub fn unsent(&self) -> bool {
        self.ahead(&self.doc)
    }

    fn ahead(&self, doc: &Doc) -> bool {
        doc.transact().snapshot() != self.server.transact().snapshot()
            && text(doc, self.kind) != text(&self.server, self.kind)
    }

    /// Changes with what is unsent; 0 when nothing is.
    pub fn unsent_mark(&self) -> u64 {
        if !self.unsent() {
            return 0;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        let now = self.doc.transact().snapshot();
        std::hash::Hash::hash(&now.encode_v1(), &mut hasher);
        std::hash::Hasher::finish(&hasher) | 1
    }

    /// What [`Replica::restore`] goes on from after the app quits, as a join is answered. `typed`
    /// is what the page's field said when it last matched the document, and what it says now, a
    /// word still being composed included. `None` when the server has it all.
    pub fn keep(&self, typed: Option<(&str, &str)>) -> Option<Value> {
        let composed = typed.and_then(|(base, mine)| {
            let copy = doc();
            apply(&copy, &state(&self.doc)).ok()?;
            rebase(self.kind, base, mine, &copy).ok()?;
            Some(copy)
        });
        let mine = composed.as_ref().unwrap_or(&self.doc);
        if !self.ahead(mine) {
            return None;
        }
        let known = self.server.transact().state_vector();
        let all = mine.transact().encode_state_as_update_v1(&known);
        let tries = self.unsure.iter().chain(&self.sending).chain([&all]);
        Some(json!({
            // Should the app go on after all, the word goes into the document another time: only
            // the text tells that it is there.
            "generation": if composed.is_some() { "" } else { &self.generation },
            "kind": match self.kind { Kind::Page => "page", Kind::Table => "table" },
            "writable": self.writable,
            "at": self.at,
            "state": B64.encode(state(&self.server)),
            "seq": self.seq,
            "unsent": tries.map(|update| B64.encode(update)).collect::<Vec<_>>(),
        }))
    }

    /// As [`Replica::keep`] left it, to be joined again.
    pub fn restore(kept: &Value) -> Result<Replica, String> {
        let mut replica = Replica::join(kept)?;
        let tries = kept["unsent"].as_array().into_iter().flatten();
        replica.unsure = tries.filter_map(bytes).collect();
        // The last holds every earlier one.
        let all = replica.unsure.last().ok_or("Not a document")?;
        apply(&replica.doc, all)?;
        Ok(replica)
    }

    /// The last server state this replica applied, for acknowledging it on close.
    pub fn cursor(&self) -> (&str, u64) {
        (&self.generation, self.seq)
    }

    /// The query for `GET /api/space/live/poll` besides `path`, `client` and `name`.
    pub fn poll_query(&self) -> [(&'static str, String); 2] {
        [
            ("generation", self.generation.clone()),
            ("after", self.seq.to_string()),
        ]
    }

    /// The body for `POST /api/space/live`: what was typed here and not sent yet, and the caret
    /// if it moved. `None` when there is nothing to send, or while the last post is still out.
    /// After the post, call [`Replica::posted`] on success, [`Replica::unposted`] otherwise.
    pub fn outgoing(&mut self, cursor: Option<Value>) -> Option<Value> {
        if self.sending.is_some() {
            return None;
        }
        let unsent = {
            let (doc, server) = (self.doc.transact(), self.server.transact());
            // By snapshot: an update always carries every deletion ever made, sent or not.
            (self.writable && doc.snapshot() != server.snapshot())
                .then(|| doc.encode_state_as_update_v1(&server.state_vector()))
        };
        if unsent.is_none() && cursor.is_none() {
            return None;
        }
        let mut body = json!({"generation": self.generation});
        if let Some(unsent) = unsent {
            body["update"] = B64.encode(&unsent).into();
            self.sending = Some(unsent);
        }
        if let Some(cursor) = cursor {
            body["cursor"] = cursor;
        }
        Some(body)
    }

    pub fn posted(&mut self) {
        if let Some(update) = self.sending.take() {
            let _ = apply(&self.server, &update);
            // It holds every earlier try: each carries all that the server lacked.
            self.unsure.clear();
        }
    }

    /// The post did not go through, or only its reply was lost; the next [`Replica::outgoing`]
    /// sends it again.
    pub fn unposted(&mut self) {
        // Known limit: keeps the first eight tries, among which one that arrived nearly always is.
        if let Some(update) = self.sending.take() {
            if self.unsure.len() < 8 && !self.unsure.contains(&update) {
                self.unsure.push(update);
            }
        }
    }

    /// What `GET /api/space/live/poll` answered.
    pub fn polled(&mut self, reply: &Value) -> News {
        let mut news = News::default();
        if reply["reset"].as_bool() == Some(true) {
            news.reset = true;
            return news;
        }
        let Some(lines) = reply["lines"].as_array() else {
            news.reset = true;
            return news;
        };
        for line in lines {
            if let Some(update) = line.get("update") {
                let applied = bytes(update).is_some_and(|update| {
                    apply(&self.doc, &update)
                        .and_then(|_| apply(&self.server, &update))
                        .is_ok()
                });
                if !applied {
                    news.reset = true;
                    return news;
                }
                news.changed = true;
            } else if let Some((client, peer)) = line.get("peer").and_then(peer) {
                self.peers.insert(client, peer);
                news.peers = true;
            } else if let Some(client) = line["left"].as_str() {
                self.peers.remove(client);
                news.peers = true;
            } else if let Some(path) = line["moved"].as_str() {
                news.moved = Some(path.to_owned());
            } else if line["gone"].as_bool() == Some(true) {
                news.gone = true;
            } else if let Some(error) = line["error"].as_str() {
                news.error = Some(error.to_owned());
            }
        }
        if let Some(seq) = reply["seq"].as_u64() {
            self.seq = seq;
        }
        news
    }

    /// A page caret to send: the selection from byte `anchor` to byte `head` (equal for a caret).
    pub fn caret(&self, from: usize, to: usize) -> Value {
        let at = |index| anchor(&self.doc, index).map(|sticky| B64.encode(sticky));
        json!({"anchor": at(from), "head": at(to)})
    }

    /// Where a page caret from [`Peer::cursor`] is now: `(anchor, head)` in bytes.
    pub fn place(&self, cursor: &Value) -> Option<(usize, usize)> {
        let at = |value: &Value| offset(&self.doc, &bytes(value)?);
        Some((at(&cursor["anchor"])?, at(&cursor["head"])?))
    }
}
