//! Read side of the native marketplace.
use super::badge::{Tone, badge};
use super::timeline::approvals::label as note;
use super::*;
use crate::model::Action;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Local};
use genmubot_client_core::i18n::t;
use rune::{SurfaceFit, TextEdit, Tx};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use std::{io::Cursor, mem::discriminant, time::Duration};

mod purchase;
#[cfg(any(test, feature = "fixtures"))]
pub(crate) mod scenes;
mod seller;
pub(crate) mod sheet;
pub use purchase::Purchase;
pub(crate) use purchase::receive as purchase_result;
pub use seller::SellerRequest;
pub(crate) use seller::receive as seller_result;

const SOCIALS: [(&str, &str, &[&str]); 4] = [
    ("linkedin", "LinkedIn", &["linkedin.com"]),
    ("facebook", "Facebook", &["facebook.com", "fb.com"]),
    ("x", "X", &["x.com", "twitter.com"]),
    ("github", "GitHub", &["github.com"]),
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReadKind {
    Status,
    Account,
    Catalog(String),
    Listing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub session: u32,
    generation: u64,
    kind: ReadKind,
}

impl Read {
    pub(crate) fn path(&self) -> Result<String, String> {
        match &self.kind {
            ReadKind::Status => Ok("/market/status".into()),
            ReadKind::Account => Ok("/market/me".into()),
            ReadKind::Catalog(query) => {
                if query.len() > 1024 {
                    return Err(unreadable("搜索"));
                }
                let encoded: String =
                    url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
                Ok(format!("/market/listings?q={encoded}"))
            }
            ReadKind::Listing(id) if listing_id(id) => Ok(format!("/market/listings/{id}")),
            ReadKind::Listing(_) => Err(unreadable("详情")),
        }
    }
}

fn listing_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Catalog,
    Owned,
    Selling,
}

impl Tab {
    fn key(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Owned => "owned",
            Self::Selling => "selling",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disclosure {
    Reviews,
    Author,
    Data,
}

#[derive(Default)]
pub(crate) struct MarketState {
    session: Option<u32>,
    generation: u64,
    connected: Option<bool>,
    shared: bool,
    status_sent: bool,
    status_error: Option<String>,
    account: Value,
    account_sent: bool,
    account_error: Option<String>,
    catalog: Option<Vec<Value>>,
    catalog_error: Option<String>,
    words: String,
    due: Option<f64>,
    catalog_sent: bool,
    selected: Option<String>,
    listing: Value,
    listing_error: Option<String>,
    listing_sent: bool,
    pending: Vec<Read>,
    tab: Tab,
    open: Vec<Disclosure>,
    purchase: purchase::PurchaseState,
    seller: seller::SellerState,
}

impl MarketState {
    pub(crate) fn has_active_preedit(&self) -> bool {
        purchase::has_active_preedit(&self.purchase) || self.seller.has_active_preedit()
    }

    fn begin(&mut self, session: Option<u32>) {
        *self = Self {
            session,
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    fn queue(&mut self, kind: ReadKind) -> Option<Action> {
        let session = self.session?;
        // Search, detail and account reads each have at most one request in flight.
        if self
            .pending
            .iter()
            .any(|read| discriminant(&read.kind) == discriminant(&kind))
        {
            return None;
        }
        let read = Read {
            session,
            generation: self.generation,
            kind,
        };
        self.pending.push(read.clone());
        Some(Action::ReadMarket(read))
    }

    fn accept(&mut self, read: &Read, reply: Result<Value, String>) -> bool {
        let Some(index) = self.pending.iter().position(|pending| pending == read) else {
            return false;
        };
        self.pending.swap_remove(index);
        match &read.kind {
            ReadKind::Status if self.status_sent => match reply {
                Ok(status) if status["connected"].is_boolean() => {
                    self.connected = status["connected"].as_bool();
                    self.shared = status["shared"] == true;
                }
                Ok(_) => self.status_error = Some(unreadable("市场")),
                Err(error) => self.status_error = Some(error),
            },
            ReadKind::Account if self.account_sent => match reply {
                Ok(value) if value["account"].is_object() => self.account = value,
                Ok(_) => self.account_error = Some(unreadable("账号")),
                Err(error) => self.account_error = Some(error),
            },
            ReadKind::Catalog(words) if self.catalog_sent && *words == self.words => match reply {
                Ok(mut value) => match value["listings"].as_array_mut() {
                    Some(listings) => self.catalog = Some(std::mem::take(listings)),
                    None => self.catalog_error = Some(unreadable("市场")),
                },
                Err(error) => self.catalog_error = Some(error),
            },
            ReadKind::Listing(id) if self.listing_sent && self.selected.as_ref() == Some(id) => {
                match reply {
                    Ok(value) if value["id"] == id.as_str() => self.listing = value,
                    Ok(_) => self.listing_error = Some(unreadable("详情")),
                    Err(error) => self.listing_error = Some(error),
                }
            }
            _ => {}
        }
        true
    }

    fn select(&mut self, id: &str) {
        if listing_id(id) {
            self.selected = Some(id.into());
            self.listing = Value::Null;
            self.listing_error = None;
            self.listing_sent = false;
            self.open.clear();
        }
    }

    fn back(&mut self) {
        self.selected = None;
        self.listing = Value::Null;
        self.listing_error = None;
        self.listing_sent = false;
        self.open.clear();
    }
}

pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let visible =
        super::stage::shows(s, super::stage::MARKET) && s.stage.market == sheet::ASSISTANTS;
    let session = s
        .backend_session
        .filter(|_| s.ready && (visible || purchase::keep_hidden(s) || seller::keep_hidden(s)));
    let mut changed = s.market.session != session;
    if changed {
        s.market.begin(session);
    }
    if !visible || session.is_none() {
        return changed;
    }
    if !s.market.status_sent
        && let Some(action) = s.market.queue(ReadKind::Status)
    {
        s.market.status_sent = true;
        s.dispatch(action);
    }
    if s.market.connected != Some(true) {
        return changed;
    }
    if !s.market.account_sent
        && let Some(action) = s.market.queue(ReadKind::Account)
    {
        s.market.account_sent = true;
        s.dispatch(action);
    }
    let words = query(s);
    if words != s.market.words {
        s.market.words = words.into();
        s.market.catalog_sent = false;
        s.market.catalog = None;
        s.market.catalog_error = None;
        s.market.due = Some(now + 0.2);
        changed = true;
    }
    if !s.market.catalog_sent {
        let due = *s.market.due.get_or_insert(now + 0.2);
        if due > now {
            tx.wake_after(Duration::from_secs_f64(due - now));
        } else {
            if let Some(action) = s.market.queue(ReadKind::Catalog(s.market.words.clone())) {
                s.market.catalog_sent = true;
                s.market.due = None;
                s.dispatch(action);
            }
        }
    }
    if !s.market.listing_sent
        && let Some(id) = s.market.selected.clone()
        && let Some(action) = s.market.queue(ReadKind::Listing(id))
    {
        s.market.listing_sent = true;
        s.dispatch(action);
    }
    changed | purchase::after_account(s) | seller::poll(s, tx)
}

pub(crate) fn receive(s: &mut State, read: &Read, result: Result<Value, String>) -> bool {
    s.backend_session == Some(read.session)
        && s.market.session == Some(read.session)
        && s.market.generation == read.generation
        && s.market.accept(read, result)
}

pub(crate) const SEARCH: &str = "market-search";

fn query(s: &State) -> &str {
    s.edits.get(SEARCH).map_or("", |edit| edit.text.trim())
}

pub(crate) fn crumb(s: &State) -> Option<String> {
    // A form opened from a tab names that tab, so the header keeps its back key.
    if s.market.selected.is_none() && (purchase::editing(s) || seller::editing(s)) {
        return Some(tr(match s.market.tab {
            Tab::Catalog => "市场",
            Tab::Owned => "已获取",
            Tab::Selling => "我的发布",
        }));
    }
    s.market.selected.as_ref()?;
    let name = str_at(&s.market.listing, "name");
    Some(if name.is_empty() {
        tr("Bot")
    } else {
        name.to_owned()
    })
}

/// One step back: closes an open market form first, then returns from an open Bot to the list.
pub(crate) fn back(s: &mut State) -> bool {
    if purchase::editing(s) {
        purchase::close(s);
        return true;
    }
    if seller::editing(s) {
        seller::close(s);
        return true;
    }
    s.market.selected.is_some() && {
        s.market.back();
        true
    }
}

fn listing_open(s: &State) -> bool {
    s.market.connected == Some(true)
        && s.market.selected.is_none()
        && !purchase::editing(s)
        && !seller::editing(s)
}

pub(crate) fn tabs(s: &State, k: &Kit, iconic: bool) -> Option<El> {
    if !listing_open(s) {
        return None;
    }
    let strip = "market-tabs";
    Some(
        super::tabs::choices(k, strip, "助手").children(
            [
                (Tab::Catalog, "市场", &icons::STORE),
                (Tab::Owned, "已获取", &icons::ARCHIVE),
                (Tab::Selling, "我的发布", &icons::UPLOAD),
            ]
            .into_iter()
            .map(|(tab, label, glyph)| {
                super::tabs::named(
                    s,
                    k,
                    strip,
                    &format!("market-tab-{}", tab.key()),
                    &tr(label),
                    glyph,
                    iconic,
                    s.market.tab == tab,
                    false,
                    move |s| {
                        s.market.tab = tab;
                        s.market.open.clear();
                    },
                )
            }),
        ),
    )
}

/// The catalogue's search.
pub(crate) fn tools(s: &State, k: &Kit) -> Option<El> {
    (listing_open(s) && s.market.tab == Tab::Catalog).then(|| {
        row().w_full().child(
            super::panels::search_well_with(s, k, SEARCH, "搜索 Bot", Vec::new(), |input| {
                input.on_change(|_: &mut State, tx| tx.wake_after(Duration::ZERO))
            })
            .w(300.0)
            .min_w(0.0)
            .shrink(),
        )
    })
}

/// The Assistants page under its title: the catalogue, what was bought or what is sold, an open
/// Bot, or a form.
pub(crate) fn body(s: &State, k: &Kit, wide: bool) -> El {
    let market = &s.market;
    let form = purchase::form(s, k)
        .or_else(|| seller::form(s, k))
        .map(|sheet| sheet.body);
    let mut body = col()
        .key("market-body")
        .instant_changes()
        .w_full()
        .gap(12.0);
    if let Some(feedback) = purchase::feedback(s, k) {
        body = body.child(feedback);
    }
    if let Some(feedback) = seller::feedback(s, k) {
        body = body.child(feedback);
    }
    if let Some(form) = form {
        body.child(form)
    } else if market.selected.is_some() {
        if let Some(error) = market.listing_error.as_ref() {
            body.child(read_error("market-listing-retry", error, k, |s| {
                s.market.listing_error = None;
                s.market.listing_sent = false;
            }))
        } else if market.listing.is_null() {
            body.child(crate::view::reading(s, k))
        } else {
            body.child(
                col()
                    .key("market-detail")
                    .w_full()
                    .animated_changes()
                    .transition(super::motion::page_enter(12.0, 0.0))
                    .enter_in_instant()
                    .child(detail(s, &market.listing, k).instant_entrances()),
            )
        }
    } else if let Some(error) = market.status_error.as_ref() {
        body.child(read_error("market-status-retry", error, k, |s| {
            s.market.status_error = None;
            s.market.status_sent = false;
        }))
    } else if let Some(connected) = market.connected {
        if connected {
            body.child(match market.tab {
                Tab::Catalog => catalog(s, k, wide),
                Tab::Owned => account_body(s, k, |s, account, k| owned(s, account, k, wide)),
                Tab::Selling => account_body(s, k, selling),
            })
        } else {
            body.child(empty("连接市场", k))
                .child(purchase::connect(s, k))
                .child(small_button("market-status-retry", tr("重试"), k, |s| {
                    s.market.connected = None;
                    s.market.status_sent = false;
                }))
        }
    } else {
        let body = body.child(crate::view::reading(s, k));
        if !s.ready && !s.status.is_empty() {
            body.child(note(genmubot_client_core::i18n::t_server(&s.status), k))
        } else {
            body
        }
    }
}

pub(crate) fn page_foot(s: &State, k: &Kit) -> Option<El> {
    let market = &s.market;
    if let Some(sheet) = purchase::form(s, k).or_else(|| seller::form(s, k)) {
        return Some(sheet.foot);
    }
    if market.connected != Some(true) {
        None
    } else if market.selected.is_some() {
        listing_foot(s, &market.listing, k)
    } else if market.tab == Tab::Selling && market.account.is_object() {
        Some(foot().child(seller::publish_entry(s, k)))
    } else {
        None
    }
}

fn catalog(s: &State, k: &Kit, wide: bool) -> El {
    let market = &s.market;
    let mut list = col().key("market-catalog").w_full().gap(12.0);
    if let Some(error) = market.catalog_error.as_ref() {
        list = list.child(read_error("market-catalog-retry", error, k, |s| {
            s.market.catalog_error = None;
            s.market.catalog_sent = false;
        }));
    } else if let Some(items) = &market.catalog {
        if items.is_empty() {
            list = list.child(empty(
                if market.words.is_empty() {
                    "市场还是空的"
                } else {
                    "没有找到"
                },
                k,
            ));
        } else {
            let cards: Vec<_> = items
                .iter()
                .filter_map(|item| {
                    let id = item["id"].as_str().filter(|id| listing_id(id))?;
                    Some(listing_card(s, item, id, k).grow(1.0).w(0.0).min_w(0.0))
                })
                .collect();
            let per = if wide { 2 } else { 1 };
            let mut cards = cards.into_iter().peekable();
            while cards.peek().is_some() {
                let mut line = row().w_full().gap(12.0).items_start();
                for _ in 0..per {
                    line = line.child(
                        cards
                            .next()
                            .unwrap_or_else(|| el().grow(1.0).w(0.0).px(10.0)),
                    );
                }
                list = list.child(line);
            }
        }
    } else {
        list = list.child(super::loading(k));
    }
    list
}

/// ProductCard: a raised key with the avatar, name and free/acquired tag on top, two lines of text, then figures.
fn listing_card(s: &State, item: &Value, id: &str, k: &Kit) -> El {
    let owned = array(&s.market.account, "licenses")
        .iter()
        .any(|license| license["listing"] == id);
    let value = if owned {
        text(tr("已获取"))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
    } else {
        text(tr("免费"))
            .font(font(k, 12.0, 500.0))
            .color(k.c.text_accent)
    };
    let mut meta = Vec::new();
    if votes(item) > 0 {
        meta.push(t("好评 {0}", &[&share(item)]));
    }
    if number(item, "holders") > 0 {
        meta.push(t("{0} 人持有", &[&number(item, "holders").to_string()]));
    }
    let id = id.to_owned();
    let mut card = crate::theme::card(k)
        .key(format!("market-listing-{id}"))
        .role("button")
        .label(str_at(item, "name"))
        .focusable(true)
        .gap(2.0)
        .py(8.0)
        .px(10.0)
        .hover_group()
        .press(super::menu::sunken(k))
        .press_scale(0.985)
        // Under the pointer: a 1pt accent ring inside the edge.
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(crate::theme::radius::MD)
                .border(1.0, k.c.bg_accent.alpha(0.4))
                .group_opacity(0.0, 1.0)
                .a11y_hidden(),
        )
        .child(
            row()
                .gap(8.0)
                .w_full()
                .center_y()
                .child(emoji(s, &item["manifest"], 24.0, k))
                .child(
                    text(str_at(item, "name").to_owned())
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(value),
        )
        .child(
            text(str_at(item, "summary").to_owned())
                .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8)))
                .color(k.c.text_weak)
                .max_lines(2),
        );
    if !meta.is_empty() {
        card = card.child(note(meta.join(" · "), k));
    }
    crate::theme::focus_ring(k, card, crate::theme::radius::MD).on_press(
        move |s: &mut State, tx: &mut rune::Tx| {
            s.market.select(&id);
            tx.instant();
        },
    )
}

/// A listing's page: the header row, the pitch, two figures, what it needs, then three disclosures.
fn detail(s: &State, item: &Value, k: &Kit) -> El {
    let author = &item["author"];
    let stats = &item["stats"];
    let manifest = &item["manifest"];
    let requests = &manifest["requests"];
    let mut overview = vec![
        super::list_row(
            k,
            "market-detail-head",
            emoji(s, manifest, 56.0, k),
            str_at(item, "name"),
            k.c.text_base,
            Some(str_at(author, "name").to_owned()),
            Some(
                text(tr("免费"))
                    .font(font(k, 14.0, 500.0))
                    .color(k.c.text_accent),
            ),
        )
        .py(4.0),
    ];
    let pitch = str_at(item, "summary");
    if !pitch.trim().is_empty() {
        overview.push(
            text(pitch.to_owned())
                .font(font(k, 14.0, 400.0).lh(crate::theme::line(k, 19.6)))
                .color(k.c.text_base)
                .wrap_anywhere()
                .py(6.0),
        );
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(super::grouped(k, overview).key("market-detail-overview"))
        .child(stat_group(
            &[
                (tr("好评率"), share(item), None),
                (
                    tr("持有"),
                    number(item, "holders").to_string(),
                    Some(tr("人")),
                ),
            ],
            false,
            k,
        ));
    let needed = capabilities(requests);
    if !needed.is_empty() {
        body = body.child(advice(t("需要{0}", &[&needed.join(&tr("、"))]), k));
    }
    let tally = if votes(item) > 0 {
        t(
            "{0} 好评 · {1} 差评",
            &[
                &number(item, "good").to_string(),
                &number(item, "bad").to_string(),
            ],
        )
    } else {
        tr("暂无")
    };
    body = body.child(disclosure(
        s,
        "market-reviews",
        summary(tr("评价"), k),
        Some(tally),
        Disclosure::Reviews,
        k,
        || {
            let mut reviews = col().w_full().gap(8.0);
            if let Some(review) = purchase::review_entry(s, item, k) {
                reviews = reviews.child(review);
            }
            let rows =
                array(item, "reviews")
                    .iter()
                    .enumerate()
                    .map(|(i, review)| {
                        let good = review["good"] == true;
                        let mut said =
                            col()
                                .key(format!("market-review-{i}"))
                                .w_full()
                                .child(small_row(
                                    format!("market-review-{i}-row"),
                                    Some(
                                        rune::icon(
                                            if good {
                                                &icons::THUMBS_UP
                                            } else {
                                                &icons::THUMBS_DOWN
                                            },
                                            16.0,
                                        )
                                        .color(k.c.text_weak)
                                        .label(tr(if good { "好评" } else { "差评" })),
                                    ),
                                    str_at(review, "name"),
                                    day(s, &review["at"]),
                                    k,
                                ));
                        if !str_at(review, "text").is_empty() {
                            said = said.child(body_text(str_at(review, "text").to_owned(), k));
                        }
                        said
                    })
                    .collect::<Vec<_>>();
            if !rows.is_empty() {
                reviews = reviews.child(super::divided(k, rows));
            }
            reviews
        },
    ));
    body = body.child(disclosure(
        s,
        "market-author",
        row()
            .gap(6.0)
            .center_y()
            .child(avatar(
                s,
                str_at(author, "avatar"),
                str_at(author, "name"),
                20.0,
                k,
            ))
            .child(summary(str_at(author, "name").to_owned(), k)),
        Some(t("好评 {0}", &[&share(author)])),
        Disclosure::Author,
        k,
        || {
            col()
                .w_full()
                .gap(8.0)
                .child(body_text(
                    t(
                        "{0} 个 Bot · {1} 人持有",
                        &[
                            &number(author, "listings").to_string(),
                            &number(author, "holders").to_string(),
                        ],
                    ),
                    k,
                ))
                .child(links(&author["links"], k))
        },
    ));
    body.child(disclosure(
        s,
        "market-facts",
        summary(tr("详细数据"), k),
        None,
        Disclosure::Data,
        k,
        || {
            let facts = [
                ("上架时间", day(s, &stats["listed_at"])),
                ("最近更新", day(s, &stats["updated_at"])),
                (
                    "版本",
                    t("{0} 个", &[&number(stats, "versions").to_string()]),
                ),
                ("引擎", provider(str_at(requests, "provider")).into()),
                ("文件", names(manifest, "files")),
                ("定时任务", names(manifest, "routines")),
                ("挂件", names(manifest, "islands")),
            ];
            let rows = facts
                .into_iter()
                .enumerate()
                .map(|(i, (name, value))| {
                    small_row(format!("market-fact-{i}"), None, &tr(name), value, k)
                })
                .collect();
            let mut facts = col().w_full().gap(8.0).child(super::divided(k, rows));
            if let Some(report) = purchase::report_entry(s, item, k) {
                facts = facts.child(report);
            }
            facts
        },
    ))
}

/// market-foot: under the scroll, a hairline over the buttons that act on a listing.
/// No foot while there is nothing to act on, so no empty band shows.
fn listing_foot(s: &State, item: &Value, k: &Kit) -> Option<El> {
    purchase::listing_actions(s, item, k).map(|actions| foot().child(actions))
}

fn foot() -> El {
    col()
        .key("market-foot")
        .w_full()
        .gap(8.0)
        .pt(8.0)
        .px(12.0)
        .pb(12.0)
}

/// The author's links as small LinkButtons with their network's mark.
fn links(values: &Value, k: &Kit) -> El {
    row()
        .gap(8.0)
        .flex_wrap()
        .children(SOCIALS.iter().filter_map(|(id, label, allowed)| {
            let destination = safe_link(values[*id].as_str()?, allowed)?;
            let glyph = match *id {
                "linkedin" => &icons::LINKEDIN,
                "facebook" => &icons::FACEBOOK,
                "x" => &icons::TWITTER,
                _ => &icons::GITHUB,
            };
            Some(web_button(
                format!("market-link-{id}"),
                (*label).to_owned(),
                ButtonVariant::Neutral,
                ControlSize::Small,
                Some(glyph),
                false,
                false,
                k,
                move |s| s.dispatch(Action::OpenUrl(destination.clone())),
            ))
        }))
}

fn capabilities(requests: &Value) -> Vec<String> {
    let mut needed = Vec::new();
    if requests["network"] == true {
        needed.push(tr("联网"));
    }
    if requests["computer"] == true {
        needed.push(tr("电脑控制"));
    }
    needed.extend(
        array(requests, "connectors")
            .iter()
            .filter_map(Value::as_str)
            .map(|id| t("连接器 {0}", &[id])),
    );
    needed
}

fn account_body(s: &State, k: &Kit, body: impl Fn(&State, &Value, &Kit) -> El) -> El {
    if let Some(error) = s.market.account_error.as_ref() {
        read_error("market-account-retry", error, k, |s| {
            s.market.account_error = None;
            s.market.account_sent = false;
        })
    } else if s.market.account.is_null() {
        super::loading(k)
    } else {
        body(s, &s.market.account, k)
    }
}

fn owned(s: &State, account: &Value, k: &Kit, wide: bool) -> El {
    let licenses = array(account, "licenses");
    let mut body = col().key("market-owned").w_full().gap(12.0);
    if licenses.is_empty() {
        body = body.child(super::empty_note(k, "还没有获取过 Bot"));
    } else {
        let rows = licenses
            .iter()
            .enumerate()
            .map(|(i, license)| {
                let subtitle = str_at(license, "seller").to_owned();
                let listing = str_at(license, "listing").to_owned();
                let lead = emoji(s, &license["manifest"], 32.0, k);
                let line = if license["blocked"] == true {
                    super::list_row(
                        k,
                        format!("market-license-{i}"),
                        lead,
                        str_at(license, "name"),
                        k.c.text_base,
                        Some(subtitle),
                        Some(badge(tr("已被下架"), Tone::Danger, k)),
                    )
                } else if let Some(update) = seller::update_entry(s, license, k) {
                    let actions = row()
                        .gap(6.0)
                        .center_y()
                        .flex_wrap()
                        .child(update)
                        .child(purchase::license_action(s, license, k));
                    if wide {
                        super::list_row(
                            k,
                            format!("market-license-{i}"),
                            lead,
                            str_at(license, "name"),
                            k.c.text_base,
                            Some(subtitle),
                            Some(actions),
                        )
                    } else {
                        col()
                            .key(format!("market-license-{i}"))
                            .w_full()
                            .pb(6.0)
                            .gap(4.0)
                            .radius(crate::theme::radius::MD)
                            .child(super::list_row(
                                k,
                                format!("market-license-head-{i}"),
                                lead,
                                str_at(license, "name"),
                                k.c.text_base,
                                Some(subtitle),
                                None,
                            ))
                            .child(
                                row()
                                    .w_full()
                                    .pl(40.0)
                                    .justify_end()
                                    .center_y()
                                    .child(actions),
                            )
                    }
                } else {
                    super::list_row(
                        k,
                        format!("market-license-{i}"),
                        lead,
                        str_at(license, "name"),
                        k.c.text_base,
                        Some(subtitle),
                        Some(purchase::license_action(s, license, k)),
                    )
                };
                // The whole row opens the Bot's details and reviews, as a selling row opens its
                // page; the buttons in it keep their own press.
                if !listing_id(&listing) {
                    return line;
                }
                super::list_row::states(
                    k,
                    line.role("button")
                        .label(t("{0} 的详情和评价", &[str_at(license, "name")]))
                        .focusable(true),
                    false,
                )
                .on_press(move |s: &mut State| s.market.select(&listing))
            })
            .collect();
        body = body.child(crate::theme::card(k).child(super::divided(k, rows).px(10.0)));
    }
    body.child(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .child(seller::import_entry(s, k)),
    )
}

/// Badge: an 18pt tag in its tone's glass (the tone's surface, ringed by the tone), words in its ink.
fn selling(s: &State, account: &Value, k: &Kit) -> El {
    let owner = &account["account"];
    let name = str_at(owner, "name");
    let networks = SOCIALS
        .iter()
        .filter(|(id, ..)| !str_at(&owner["links"], id).is_empty())
        .map(|(_, label, _)| *label)
        .collect::<Vec<_>>()
        .join(" · ");
    let mut rows = vec![seller::profile_entry(
        s,
        super::list_row(
            k,
            "market-profile-row",
            avatar(s, str_at(owner, "avatar"), name, 32.0, k),
            name,
            k.c.text_base,
            Some(if networks.is_empty() {
                tr("作者资料")
            } else {
                networks
            }),
            None,
        ),
        k,
    )];
    for item in array(account, "listings") {
        let (status, tone) = listing_state(item);
        let description = item["reason"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| t("{0} 人持有", &[&number(item, "holders").to_string()]));
        let line = super::list_row(
            k,
            format!("market-selling-{}", str_at(item, "id")),
            // The Bot it was packed from, while that Bot is still here.
            match s.bots.iter().find(|bot| bot["id"] == item["source"]) {
                Some(bot) => crate::art::avatar(s, bot, 32.0, k.dark),
                None => avatar(s, "", str_at(item, "name"), 32.0, k),
            },
            str_at(item, "name"),
            k.c.text_base,
            Some(description),
            Some(badge(tr(status), tone, k)),
        );
        rows.push(seller::listing_entry(s, item, line, k));
    }
    let mut page = col().key("market-selling").w_full().gap(12.0);
    if !s.market.shared {
        page = page.child(row().child(badge(tr("仅本设备可见"), Tone::Plain, k)));
    }
    page.child(crate::theme::card(k).child(super::divided(k, rows).px(10.0)))
}

/// One's own listing: the word and tone of its state, on its row and on its page.
fn listing_state(item: &Value) -> (&'static str, Tone) {
    if item["status"] == "blocked" {
        ("已被平台下架", Tone::Danger)
    } else if item["review"] == "rejected" {
        ("未通过", Tone::Danger)
    } else if item["review"] == "pending" {
        ("审核中", Tone::Warning)
    } else if item["status"] == "live" {
        ("已上架", Tone::Success)
    } else {
        ("已下架", Tone::Plain)
    }
}

fn safe_link(value: &str, allowed: &[&str]) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    let host = url.host_str()?;
    if value.len() > 200
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !allowed.iter().any(|domain| {
            host == *domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    {
        return None;
    }
    Some(url.to_string())
}

fn avatar_bytes(value: &str) -> Option<Vec<u8>> {
    if value.len() > 48 * 1024 {
        return None;
    }
    let (prefix, data) = value.split_once(";base64,")?;
    let format = match prefix {
        "data:image/png" => image::ImageFormat::Png,
        "data:image/jpeg" => image::ImageFormat::Jpeg,
        "data:image/webp" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = STANDARD.decode(data).ok()?;
    if image::guess_format(&bytes).ok()? != format {
        return None;
    }
    let (width, height) = image::ImageReader::with_format(Cursor::new(&bytes), format)
        .into_dimensions()
        .ok()?;
    (width > 0 && height > 0 && width <= 1024 && height <= 1024).then_some(bytes)
}

pub fn avatar(s: &State, value: &str, name: &str, size: f32, k: &Kit) -> El {
    let initial = || {
        text(name.chars().take(1).collect::<String>())
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_accent)
    };
    let base = crate::theme::raise_on(
        k,
        el(),
        crate::theme::accent_wash(k, crate::theme::lifted_fill(k)),
    )
    .size(size, size)
    .radius(crate::theme::radius::MD)
    .clip_rounded(crate::theme::radius::MD);
    if value.is_empty() || value.len() > 48 * 1024 {
        return base.center().child(initial());
    }
    let mut images = s.artwork.borrow_mut();
    let key = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        format!("market-author:{:016x}:{}", hasher.finish(), value.len())
    };
    if let Some(image) = images.get(&key) {
        return base.pixels_fit(image.pixels(), SurfaceFit::Fill);
    }
    if let Some(cache) = &s.images
        && let Some(bytes) = avatar_bytes(value)
    {
        crate::art::make_room(&mut images, &key);
        let image = images.entry(key).or_insert_with(|| cache.load(bytes));
        return base.pixels_fit(image.pixels(), SurfaceFit::Fill);
    }
    base.center().child(initial())
}

fn emoji(s: &State, manifest: &Value, size: f32, k: &Kit) -> El {
    crate::art::avatar(
        s,
        &serde_json::json!({"avatar_emoji": manifest["emoji"]}),
        size,
        k.dark,
    )
}

/// A market Disclosure, open or shut by its id in `s.market.open`.
fn disclosure(
    s: &State,
    key: &str,
    summary: El,
    meta: Option<String>,
    id: Disclosure,
    k: &Kit,
    content: impl FnOnce() -> El,
) -> El {
    let open = s.market.open.contains(&id);
    let toggle = move |s: &mut State| {
        if let Some(index) = s.market.open.iter().position(|value| *value == id) {
            s.market.open.remove(index);
        } else {
            s.market.open.push(id);
        }
    };
    super::disclosure(k, key, summary, meta, open, toggle, content)
}

/// A disclosure's words: 13/500 ink.
fn summary(words: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(words)
        .font(font(k, 13.0, 500.0))
        .color(k.c.text_base)
        .max_lines(1)
}

/// Words inside a disclosure: 13pt ink-2 at 1.6.
fn body_text(words: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(words)
        .font(font(k, 13.0, 400.0).lh(crate::theme::line(k, 20.8)))
        .color(k.c.text_weak)
        .wrap_anywhere()
}

/// ListRow size="sm" in a disclosure: 32pt, ink-2 title, the value at the end in ink-3.
fn small_row(
    key: impl rune::memo::IntoMemoKey,
    lead: Option<El>,
    title: &str,
    value: String,
    k: &Kit,
) -> El {
    let mut line = row()
        .key(key)
        .w_full()
        .min_h(32.0)
        .py(2.0)
        .gap(8.0)
        .center_y();
    if let Some(lead) = lead {
        line = line.child(lead);
    }
    line.child(
        text(title.to_owned())
            .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 20.8)))
            .color(k.c.text_weak)
            .max_lines(1)
            .grow(1.0)
            .min_w(0.0),
    )
    .child(
        text(value)
            .font(font(k, 13.0, 400.0).lh(crate::theme::line(k, 20.8)))
            .color(k.c.text_muted)
            .max_w(220.0)
            .wrap_anywhere(),
    )
}

/// A web Button in any variant and size, an icon before its words, as wide as its row when `block`.
#[allow(clippy::too_many_arguments)]
pub(super) fn web_button(
    key: impl rune::memo::IntoMemoKey,
    label: String,
    variant: ButtonVariant,
    size: ControlSize,
    glyph: Option<&'static rune::Icon>,
    block: bool,
    disabled: bool,
    k: &Kit,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let words = label.clone();
    let mut button = crate::theme::Button::new(label)
        .variant(variant)
        .control_size(size)
        .disabled(disabled)
        .on_press(press);
    if let Some(glyph) = glyph {
        button = button.label_with(move |style, ink| {
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(glyph, 16.0).color(ink))
                .child(text(words).font(style).color(ink).max_lines(1))
        });
    }
    let button = button.build(k).key(key);
    if block {
        button.grow(1.0).min_w(0.0)
    } else {
        button
    }
}

/// A form takes the widget over: its fields scroll and its buttons stay under them.
struct Sheet {
    body: El,
    foot: El,
}

impl Sheet {
    fn new(body: El, cancel: El, submit: Option<El>) -> Self {
        Self {
            body,
            foot: foot().child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(cancel)
                    .children(submit.map(|submit| submit.grow(1.0).min_w(0.0))),
            ),
        }
    }
}

/// A form's name: 15/600 ink over its fields.
fn heading(words: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(words)
        .role("heading")
        .font(font(k, 15.0, 600.0).lh(crate::theme::line(k, 21.0)))
        .color(k.c.text_base)
        .wrap_anywhere()
}

/// Terms and cautions: a line on `--gm-tint` with a mark before it, never bare on the pane.
fn advice(words: impl rune::el::IntoTextStr, k: &Kit) -> El {
    row()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .child(
            rune::icon(&icons::CIRCLE_ALERT, 16.0)
                .color(k.c.text_muted)
                .mt(1.0)
                .a11y_hidden(),
        )
        .child(
            text(words)
                .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8)))
                .color(k.c.text_weak)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// A settings row in a card: the words, then a Switch in the accent when on.
fn switch_row(
    k: &Kit,
    key: &str,
    label: String,
    on: bool,
    disabled: bool,
    toggle: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(3.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label.clone())
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            crate::theme::Toggle::new(on)
                .label(label)
                .hide_label()
                .disabled(disabled)
                .on_toggle(toggle)
                .build(k)
                .key(key),
        )
}

/// The buttons of a form's foot: a web Button at the regular size.
fn foot_button(
    key: &str,
    label: String,
    variant: ButtonVariant,
    disabled: bool,
    k: &Kit,
    press: impl Fn(&mut State) + 'static,
) -> El {
    web_button(
        key,
        label,
        variant,
        ControlSize::Regular,
        None,
        false,
        disabled,
        k,
        press,
    )
}

fn unreadable(label: &str) -> String {
    t("无法读取{0}，请重试。", &[&tr(label)])
}

fn read_error(key: &str, error: &str, k: &Kit, retry: impl Fn(&mut State) + 'static) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(super::notice::danger(k, error))
        .child(small_button(key, tr("重试"), k, retry))
}

fn small_button(
    key: impl rune::memo::IntoMemoKey,
    label: String,
    k: &Kit,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(label)
        .control_size(ControlSize::Small)
        .on_press(press)
        .build(k)
        .key(key)
}

fn empty(label: &str, k: &Kit) -> El {
    super::empty_note(k, label)
}

fn paragraph(value: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(value)
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_base)
        .wrap_anywhere()
}

fn fact(label: &str, value: String, k: &Kit) -> El {
    row()
        .w_full()
        .min_h(28.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(note(tr(label), k).shrink())
        .child(paragraph(value, k).max_w(150.0).shrink())
}

/// StatGroup: figures side by side on one raised slab, split by thin lines; a hero figure is 32pt.
pub(in crate::view) fn stat_group(
    items: &[(String, String, Option<String>)],
    hero: bool,
    k: &Kit,
) -> El {
    let mut slab = crate::theme::raise_on(k, row(), crate::theme::lifted_fill(k))
        .w_full()
        .radius(crate::theme::radius::MD);
    for (index, (label, value, unit)) in items.iter().enumerate() {
        if index > 0 {
            slab = slab.child(el().w(1.0).h_full().fill(crate::theme::separator(k)));
        }
        let mut figure = row().gap(2.0).center_y().child(
            text(value.clone())
                .font(crate::theme::tnum(font(
                    k,
                    if hero { 32.0 } else { 20.0 },
                    600.0,
                )))
                .color(k.c.text_base),
        );
        if let Some(unit) = unit {
            figure = figure.child(
                text(unit.clone())
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_muted),
            );
        }
        slab = slab.child(
            col()
                .grow(1.0)
                .min_w(72.0)
                .gap(2.0)
                .py(8.0)
                .px(10.0)
                .child(note(label.clone(), k))
                .child(figure),
        );
    }
    slab
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn str_at<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn number(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap_or_default()
}

fn votes(item: &Value) -> u64 {
    number(item, "good").saturating_add(number(item, "bad"))
}

fn share(item: &Value) -> String {
    let total = votes(item);
    if total == 0 {
        tr("暂无")
    } else {
        format!(
            "{}%",
            (100.0 * number(item, "good") as f64 / total as f64).round() as u64
        )
    }
}

fn names(manifest: &Value, key: &str) -> String {
    let names: Vec<&str> = array(manifest, key)
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if names.is_empty() {
        tr("无")
    } else {
        names.join(&tr("、"))
    }
}

fn provider(id: &str) -> &str {
    match id {
        "codex" => "Codex",
        "claude" => "Claude",
        "cursor" => "Grok Build",
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "gemini" => "Gemini",
        _ => "—",
    }
}

pub(super) fn day(s: &State, value: &Value) -> String {
    value
        .as_i64()
        .filter(|at| *at != 0)
        .and_then(|at| DateTime::from_timestamp(at, 0))
        .map(|at| super::day(s, at.with_timezone(&Local).date_naive()))
        .unwrap_or_else(|| "—".into())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn market_read_routes_encode_search_and_reject_unknown_listing_paths() {
        let mut state = MarketState::default();
        state.begin(Some(17));
        let Some(Action::ReadMarket(catalog)) = state.queue(ReadKind::Catalog("東京 &_%".into()))
        else {
            panic!("missing market search read");
        };
        let path = catalog.path().unwrap();
        let url = url::Url::parse(&format!("https://fixture.invalid{path}")).unwrap();
        assert_eq!(url.path(), "/market/listings");
        assert_eq!(url.query_pairs().next().unwrap().1, "東京 &_%");
        let Some(Action::ReadMarket(listing)) = state.queue(ReadKind::Listing("../do/buy".into()))
        else {
            panic!("missing invalid listing read");
        };
        assert!(listing.path().is_err());
        assert!(state.queue(ReadKind::Catalog("another".into())).is_none());
    }

    #[test]
    fn market_drops_old_queries_and_details_and_limits_external_profile_content() {
        let mut state = MarketState::default();
        state.begin(Some(17));
        state.words = "old".into();
        let Some(Action::ReadMarket(old)) = state.queue(ReadKind::Catalog("old".into())) else {
            panic!("missing catalog read");
        };
        state.words = "new".into();
        assert!(state.accept(&old, Ok(json!({"listings": [{"id": "old"}]}))));
        assert!(state.catalog.is_none());

        state.select("old");
        let Some(Action::ReadMarket(detail)) = state.queue(ReadKind::Listing("old".into())) else {
            panic!("missing detail read");
        };
        state.select("new");
        assert!(state.accept(&detail, Ok(json!({"id": "old"}))));
        assert!(state.listing.is_null());
        assert!(safe_link("https://github.com/example", &["github.com"]).is_some());
        assert!(safe_link("https://github.com.evil.invalid/example", &["github.com"]).is_none());
        assert!(safe_link("https://user@github.com/example", &["github.com"]).is_none());
        assert!(avatar_bytes("data:image/png;base64,PHN2Zy8+").is_none());
        assert!(avatar_bytes("https://example.invalid/tracker.png").is_none());
        let mut pixels = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 1)
            .write_to(&mut pixels, image::ImageFormat::WebP)
            .unwrap();
        let encoded = STANDARD.encode(pixels.into_inner());
        assert!(avatar_bytes(&format!("data:image/webp;base64,{encoded}")).is_some());
        state.begin(Some(18));
        assert!(!state.accept(&detail, Ok(json!({"id": "old"}))));
    }

    #[test]
    fn market_bookmark_opens_catalog_and_read_only_detail_then_returns() {
        let state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.update(|s, _| sheet::open(s, sheet::ASSISTANTS));
        rt.frame(0.0);
        assert!(rt.find("market-sheet").is_some());
        rt.update(|s, _| {
            s.market.connected = Some(true);
            s.market.catalog = Some(vec![listing()]);
            s.market.account = json!({"account":{"name":"合成用户"},"licenses":[],"listings":[]});
        });
        rt.frame(0.0);
        tap(&mut rt, "market-listing-abc");
        assert_eq!(rt.state.market.selected.as_deref(), Some("abc"));
        rt.update(|s, _| s.market.listing = listing());
        rt.frame(0.0);
        assert!(rt.find("market-reviews").is_some());
        assert!(rt.find("market-author").is_some());
        assert!(rt.find("market-facts").is_some());
        assert!(rt.find("market-buy").is_some());
        // While the account read is pending there is nothing to act on, so no empty foot.
        let account = rt.state.market.account.clone();
        rt.update(|s, _| s.market.account = Value::Null);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("market-facts").is_some());
        assert!(rt.find("market-foot").is_none());
        rt.update(|s, _| s.market.account = account);
        rt.frame(0.0);
        assert!(rt.find("market-foot").is_some());
        tap(&mut rt, "market-back");
        assert!(rt.find("market-listing-abc").is_some());
        tap(&mut rt, "market-tab-owned");
        assert!(rt.find("market-owned").is_some());
        tap(&mut rt, "market-tab-selling");
        assert!(rt.find("market-profile-row").is_some());
        tap(&mut rt, "stage-close");
        assert!(rt.find("market-sheet").is_none());
        assert!(rt.state.actions.is_empty());
    }

    #[test]
    fn market_bookmark_returns_to_bots_on_narrow_screens() {
        let state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (390.0, 844.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        tap(&mut rt, "tab-widgets");
        assert!(rt.find("market-sheet").is_some());
        assert!(rt.find("island-pane-bots").is_none());
        // The phone's market page is paper, as settings is: no glass over the window's light.
        let page = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("stage-market"))
            .unwrap();
        assert_eq!(page.fill.a, 1.0);
        tap(&mut rt, "stage-close");
        assert!(rt.find("market-sheet").is_none());
        assert!(rt.find("island-pane-bots").is_some());
    }

    #[test]
    fn market_back_closes_open_forms_and_preserves_in_flight_forms() {
        let state = State {
            fixture: true,
            ready: true,
            backend_session: Some(12),
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.update(|s, _| {
            sheet::open(s, sheet::ASSISTANTS);
            s.market.begin(Some(12));
            s.market.connected = Some(true);
            s.market.account = json!({"account":{"name":"合成用户"},"licenses":[],"listings":[]});
            s.market.select("abc");
            s.market.listing = listing();
        });
        rt.frame(0.0);

        // Open purchase form: back() closes the form first and keeps selected listing.
        tap(&mut rt, "market-buy");
        assert!(purchase::editing(&rt.state));
        assert!(back(&mut rt.state));
        assert!(!purchase::editing(&rt.state));
        assert_eq!(rt.state.market.selected.as_deref(), Some("abc"));

        // In-flight purchase form: back() intercepts without closing the form.
        rt.frame(0.0);
        tap(&mut rt, "market-buy");
        tap(&mut rt, "market-action-submit");
        assert!(purchase::pending(&rt.state));
        assert!(back(&mut rt.state));
        assert!(purchase::editing(&rt.state));

        // Reset session to test seller form and listing return cleanly.
        rt.update(|s, _| {
            s.backend_session = Some(13);
            s.market.begin(Some(13));
            s.market.connected = Some(true);
            s.market.tab = Tab::Selling;
            s.market.account = json!({"account":{"name":"合成用户"},"licenses":[],"listings":[]});
        });
        rt.frame(0.0);
        tap(&mut rt, "market-profile-row");
        assert!(seller::editing(&rt.state));
        // A form opened from a tab names that tab and keeps the back key on a wide card.
        assert_eq!(crumb(&rt.state).as_deref(), Some("我的发布"));
        tap(&mut rt, "market-back");
        assert!(!seller::editing(&rt.state));
        tap(&mut rt, "market-profile-row");
        assert!(back(&mut rt.state));
        assert!(!seller::editing(&rt.state));

        // With no form open, back() leaves a selected listing and then returns false.
        rt.update(|s, _| {
            s.market.select("abc");
            s.market.listing = listing();
        });
        assert!(back(&mut rt.state));
        assert!(rt.state.market.selected.is_none());
        assert!(!back(&mut rt.state));
    }

    #[test]
    fn owned_license_two_button_row_fits_desktop_and_narrow_320_viewport() {
        for size in [(1180.0, 800.0), (320.0, 800.0)] {
            let mut state = State {
                fixture: true,
                ready: true,
                bots: vec![json!({"id": "b1", "name": "助手", "access": "workspace"})],
                backend_session: Some(12),
                ..State::default()
            };
            sheet::open(&mut state, sheet::ASSISTANTS);
            state.stage.reading = true;
            state.market.begin(Some(12));
            state.market.connected = Some(true);
            state.market.tab = Tab::Owned;
            state.market.account = json!({
                "account": {"name": "合成用户"},
                "licenses": [{
                    "id": "lic-1",
                    "listing": "lst-1",
                    "bot": "b1",
                    "name": "Very Long Assistant Name For Narrow Layout",
                    "seller": "Author",
                    "update": true,
                    "blocked": false,
                    "manifest": {"emoji": "🤖"}
                }],
                "listings": []
            });
            let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
            for _ in 0..4 {
                rt.frame(0.0);
            }
            for key in ["market-update-b1", "market-license-open-lic-1"] {
                let [x, _, w, _] = rt.presented(key).unwrap_or_else(|| panic!("{key}")).0;
                assert!(
                    x >= -0.5 && x + w <= size.0 + 0.5,
                    "{key} overflowed viewport {size:?}: x={x}, w={w}"
                );
            }
            // Narrow or wide, the whole row is a button with the corners its hover, press and
            // focus ring follow.
            let row = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("market-license-0"))
                .unwrap();
            assert_eq!(row.role, "button", "{size:?}");
            assert_eq!(row.radius, crate::theme::radius::MD, "{size:?}");
            if size.0 <= 320.0 {
                let head = rt.presented("market-license-head-0").unwrap().0;
                let update = rt.presented("market-update-b1").unwrap().0;
                assert!(
                    update[1] >= head[1] + head[3] - 0.5,
                    "narrow two-button strip should stack below license header: head={head:?}, update={update:?}"
                );
                // The update key inside the pressable row opens its own form, not the details.
                tap(&mut rt, "market-update-b1");
                assert!(seller::editing(&rt.state));
                assert!(rt.state.market.selected.is_none());
            }
        }
    }

    #[test]
    fn owned_row_opens_the_bots_details_and_its_install_key_keeps_its_own_press() {
        let build = || {
            let mut state = State {
                fixture: true,
                ready: true,
                backend_session: Some(12),
                ..State::default()
            };
            sheet::open(&mut state, sheet::ASSISTANTS);
            state.stage.reading = true;
            state.market.begin(Some(12));
            state.market.connected = Some(true);
            state.market.tab = Tab::Owned;
            state.market.account = json!({
                "account": {"name": "合成用户"},
                "licenses": [{
                    "id": "lic-1",
                    "listing": "lst-1",
                    "bot": null,
                    "name": "合成助手",
                    "seller": "Author",
                    "update": false,
                    "blocked": false,
                    "manifest": {"emoji": "🤖"}
                }],
                "listings": []
            });
            let mut rt = Runtime::new(
                state,
                crate::view::view,
                (1180.0, 800.0),
                Env::new(false, 1.0),
            );
            for _ in 0..4 {
                rt.frame(0.0);
            }
            rt
        };
        // The middle of the row, between its name and its button, opens the details.
        let mut rt = build();
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("market-license-0"))
            .unwrap();
        assert_eq!(row.role, "button");
        assert!(row.focusable);
        tap(&mut rt, "market-license-0");
        assert_eq!(rt.state.market.selected.as_deref(), Some("lst-1"));
        // The install key inside the row opens the install form, not the details.
        let mut rt = build();
        tap(&mut rt, "market-license-install-lic-1");
        assert!(purchase::editing(&rt.state));
        assert!(rt.state.market.selected.is_none());
    }

    fn listing() -> Value {
        json!({"id":"abc","name":"合成商品","summary":"本地合成测试","manifest":{"emoji":"🐱","files":["AGENTS.md"],"requests":{"network":true}},"holders":2,"good":1,"bad":0,"author":{"name":"合成作者","links":{"github":"https://github.com/example"}},"stats":{"versions":1},"reviews":[]})
    }

    pub(in crate::view) fn tap(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
}
