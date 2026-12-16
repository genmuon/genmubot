//! Seller and installed-package operations; these use the existing owned API.
use super::{
    purchase::{EngineChoice as Engine, install_options},
    *,
};
use base64::Engine as _;
use genmubot_client_core::Api;
use image::{GenericImageView, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType};
use serde_json::json;
use std::{path::Path, sync::mpsc};

#[cfg(any(test, feature = "fixtures"))]
pub(super) mod scenes;

const PACKAGE_LIMIT: usize = 5 * 1024 * 1024;
const AVATAR_INPUT_LIMIT: usize = crate::attachments::MAX_FILE_BYTES;

#[derive(Clone, Default, PartialEq, Eq)]
struct Outgoing {
    bot: String,
    memory: bool,
    network: bool,
}

impl Outgoing {
    fn body(&self) -> Result<Value, String> {
        if !listing_id(&self.bot) {
            return Err(unreadable("Bot"));
        }
        Ok(json!({"bot":self.bot,"memory":self.memory,"network":self.network}))
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Operation {
    Preview(Outgoing),
    Publish {
        package: Outgoing,
        summary: String,
    },
    Export(Outgoing),
    Import {
        package: String,
        network: bool,
        engine: Engine,
    },
    Listed {
        listing: String,
        live: bool,
    },
    Profile {
        avatar: String,
        links: [String; 4],
    },
    UpdatePreview {
        bot: String,
    },
    Update {
        bot: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct SellerRequest {
    pub session: u32,
    generation: u64,
    operation: Operation,
}

#[cfg(test)]
impl std::fmt::Debug for SellerRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SellerRequest")
            .field("session", &self.session)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

enum Request {
    Get(String),
    Post(String, Value, u64),
}

impl SellerRequest {
    fn request(&self) -> Result<Request, String> {
        let invalid = || unreadable("市场");
        let listing_path = |id: &str, verb: &str| {
            if listing_id(id) && !id.contains('_') {
                Ok(format!("/market/do/listings/{id}/{verb}"))
            } else {
                Err(invalid())
            }
        };
        let bot_path = |id: &str| {
            if listing_id(id) {
                Ok(format!("/market/bots/{id}"))
            } else {
                Err(invalid())
            }
        };
        let post = |path: &str, body| Request::Post(path.into(), body, 15);
        Ok(match &self.operation {
            Operation::Preview(package) => post("/market/package/preview", package.body()?),
            Operation::Export(package) => post("/market/package/export", package.body()?),
            Operation::Publish { package, summary }
                if !summary.trim().is_empty() && summary.chars().count() <= 200 =>
            {
                let mut body = package.body()?;
                body["summary"] = json!(summary.trim());
                Request::Post("/market/package/publish".into(), body, 30)
            }
            Operation::Import {
                package,
                network,
                engine,
            } => {
                incoming(package)?;
                Request::Post(
                    "/market/package/import".into(),
                    json!({"package":package,"network":network,"provider":engine.provider()}),
                    60,
                )
            }
            Operation::Listed { listing, live } => Request::Post(
                listing_path(listing, "status")?,
                json!({"to":if *live { "live" } else { "unlisted" }}),
                15,
            ),
            Operation::Profile { avatar, links } => {
                if !stored_avatar(avatar) {
                    return Err(unreadable("头像"));
                }
                post(
                    "/market/do/profile",
                    json!({"avatar":avatar,"links":social_links(links)?}),
                )
            }
            Operation::UpdatePreview { bot } => Request::Get(format!("{}/update", bot_path(bot)?)),
            Operation::Update { bot } => {
                Request::Post(format!("{}/update", bot_path(bot)?), json!({}), 30)
            }
            _ => return Err(invalid()),
        })
    }

    pub(crate) fn execute(&self, api: &Api) -> Result<Value, String> {
        if api.session() != Some(self.session) || !api.is_current() {
            return Err(unreadable("市场"));
        }
        match self.request()? {
            Request::Get(path) => api.get(&path),
            Request::Post(path, body, seconds) => api.post_slow(&path, body, seconds),
        }
    }
}

fn stored_avatar(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    if value.len() > 48 * 1024 {
        return false;
    }
    let Some((prefix, data)) = value.split_once(";base64,") else {
        return false;
    };
    matches!(
        prefix,
        "data:image/png" | "data:image/jpeg" | "data:image/webp"
    ) && STANDARD.decode(data).is_ok()
}

fn social_links(links: &[String; 4]) -> Result<serde_json::Map<String, Value>, String> {
    let mut map = serde_json::Map::new();
    for ((id, label, hosts), address) in SOCIALS.iter().zip(links) {
        let address = address.trim();
        if address.is_empty() {
            continue;
        }
        let full = if address.contains("://") {
            address.to_owned()
        } else {
            format!("https://{address}")
        };
        let url =
            safe_link(&full, hosts).ok_or_else(|| format!("{} · {}", label, unreadable("链接")))?;
        map.insert((*id).into(), json!(url));
    }
    Ok(map)
}

struct Incoming {
    name: String,
    requests: Value,
}

fn incoming(text: &str) -> Result<Incoming, String> {
    let invalid = || tr("这不是 Genmubot 的 Bot 文件");
    if text.len() > PACKAGE_LIMIT {
        return Err(invalid());
    }
    let package: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    let name = str_at(&package, "name").trim();
    if package["format"] != 1
        || name.is_empty()
        || name.len() > 100
        || !package["files"]["AGENTS.md"].is_string()
        || !package["requests"].is_object()
    {
        return Err(invalid());
    }
    // The existing server validates exact package contents before installing.
    Ok(Incoming {
        name: name.into(),
        requests: package["requests"].clone(),
    })
}

fn local_bytes(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let bytes = crate::attachments::read_file(path)?;
    if bytes.len() > limit {
        return Err(tr("打不开这个文件"));
    }
    Ok(bytes)
}

fn avatar_from(bytes: &[u8]) -> Result<String, String> {
    let problem = || tr("读不了这张图片");
    if bytes.len() > AVATAR_INPUT_LIMIT {
        return Err(problem());
    }
    let format = image::guess_format(bytes).map_err(|_| problem())?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return Err(problem());
    }
    let (w, h) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| problem())?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 25_000_000 {
        return Err(problem());
    }
    let original = ImageReader::with_format(Cursor::new(bytes), format)
        .decode()
        .map_err(|_| problem())?;
    let side = w.min(h);
    let square = original
        .view((w - side) / 2, (h - side) / 2, side, side)
        .to_image();
    let small = image::imageops::resize(&square, 128, 128, FilterType::Triangle);
    let solid = image::RgbImage::from_fn(128, 128, |x, y| {
        let [r, g, b, a] = small.get_pixel(x, y).0;
        let white = |channel: u8| {
            ((u16::from(channel) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8
        };
        image::Rgb([white(r), white(g), white(b)])
    });
    let mut encoded = Vec::new();
    JpegEncoder::new_with_quality(&mut encoded, 85)
        .encode_image(&solid)
        .map_err(|_| problem())?;
    let data = format!("data:image/jpeg;base64,{}", STANDARD.encode(encoded));
    if avatar_bytes(&data).is_none() {
        return Err(problem());
    }
    Ok(data)
}

struct PublishDraft {
    package: Outgoing,
    preview: Option<Value>,
    preview_asked: Option<Outgoing>,
}

impl PublishDraft {
    fn select(bot: String) -> Self {
        Self {
            package: Outgoing {
                bot,
                memory: false,
                network: false,
            },
            preview: None,
            preview_asked: None,
        }
    }

    fn ready(&self) -> bool {
        self.preview_asked.as_ref() == Some(&self.package)
            && self.preview.as_ref().is_some_and(|preview| {
                preview["files"].is_object()
                    && preview["problem"].is_null()
                    && preview["secrets"].as_array().is_some_and(Vec::is_empty)
            })
    }

    fn publish(&self, draft: &SellerState) -> Option<Operation> {
        if !self.ready() || draft.summary.preedit().is_some() {
            return None;
        }
        let summary = draft.summary.text.trim();
        if summary.is_empty() || summary.chars().count() > 200 {
            return None;
        }
        Some(Operation::Publish {
            package: self.package.clone(),
            summary: summary.into(),
        })
    }

    fn invalidate(&mut self) {
        self.preview = None;
        self.preview_asked = None;
    }
}

struct ListingDraft {
    id: String,
    name: String,
    live: bool,
    blocked: bool,
    reason: Option<String>,
    confirmation: Option<bool>,
}

struct ProfileDraft {
    avatar: String,
}

struct ImportDraft {
    package: String,
    title: String,
    wanted: String,
    network: bool,
    engine: Engine,
}

struct UpdateDraft {
    bot: String,
    name: String,
    changes: Option<Value>,
    full: bool,
}

enum Form {
    Publish(PublishDraft),
    Listing(ListingDraft),
    Profile(ProfileDraft),
    Import(ImportDraft),
    Update(UpdateDraft),
}

/// A seller's form is open in place of the page.
pub(super) fn editing(s: &State) -> bool {
    s.market.seller.form.is_some()
}

#[derive(Default)]
pub(super) struct SellerState {
    form: Option<Form>,
    pending: Option<SellerRequest>,
    error: Option<String>,
    export: Option<(String, String)>,
    preview_open: Option<String>,
    file: Option<mpsc::Receiver<Result<FileResult, String>>>,
    summary: TextEdit,
    links: [TextEdit; 4],
}

impl SellerState {
    pub(super) fn has_active_preedit(&self) -> bool {
        self.summary.preedit().is_some() || self.links.iter().any(|edit| edit.preedit().is_some())
    }
}

fn own_bots(s: &State) -> impl Iterator<Item = &Value> {
    s.bots.iter().filter(|bot| {
        bot["main"] != true
            && bot["market"].is_null()
            && bot["members"].is_null()
            && bot["special"].is_null()
            && listing_id(str_at(bot, "id"))
    })
}

fn enabled(s: &State) -> bool {
    s.ready
        && !s.busy
        && s.market.session.is_some()
        && s.market.session == s.backend_session
        && s.market.seller.pending.is_none()
        && s.market.seller.file.is_none()
        && !super::purchase::pending(s)
}

fn open(s: &mut State, form: Form) {
    if enabled(s) {
        s.market.seller.form = Some(form);
        s.market.seller.error = None;
        s.market.seller.export = None;
        s.market.seller.preview_open = None;
    }
}

pub(super) fn close(s: &mut State) {
    if !pending(s) {
        if let Some(Form::Listing(form)) = s.market.seller.form.as_mut()
            && form.confirmation.is_some()
        {
            form.confirmation = None;
            s.market.seller.error = None;
            return;
        }
        s.market.seller.form = None;
        s.market.seller.error = None;
        s.market.seller.export = None;
        s.market.seller.preview_open = None;
        s.market.seller.summary = TextEdit::default();
        s.market.seller.links = Default::default();
    }
}

fn send(s: &mut State, operation: Operation) -> bool {
    if !enabled(s) {
        return false;
    }
    let Some(session) = s.market.session else {
        return false;
    };
    let request = SellerRequest {
        session,
        generation: s.market.generation,
        operation,
    };
    if let Err(error) = request.request() {
        s.market.seller.error = Some(error);
        return true;
    }
    s.market.seller.error = None;
    s.market.seller.pending = Some(request.clone());
    s.dispatch(Action::MarketSeller(request));
    true
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let changed = poll_file(s, tx);
    if !enabled(s) {
        return changed;
    }
    let Some(Form::Publish(form)) = s.market.seller.form.as_mut() else {
        return changed;
    };
    if form.preview_asked.as_ref() == Some(&form.package) {
        return changed;
    }
    let package = form.package.clone();
    form.preview_asked = Some(package.clone());
    form.preview = None;
    changed | send(s, Operation::Preview(package))
}

pub(crate) fn receive(
    s: &mut State,
    request: &SellerRequest,
    result: Result<Value, String>,
) -> bool {
    if s.market.session != Some(request.session) || s.backend_session != Some(request.session) {
        return false;
    }
    let matches = s.market.generation == request.generation
        && s.market.seller.pending.as_ref() == Some(request);
    if matches {
        s.market.seller.pending = None;
    }
    let refresh = matches!(
        request.operation,
        Operation::Publish { .. }
            | Operation::Listed { .. }
            | Operation::Profile { .. }
            | Operation::Update { .. }
    );
    if refresh {
        s.market.account = Value::Null;
        s.market.account_sent = false;
        s.market.account_error = None;
        s.market.catalog = None;
        s.market.catalog_sent = false;
        s.market.catalog_error = None;
    }
    if !matches {
        return refresh;
    }
    let reply = match result {
        Ok(value) => value,
        Err(error) => {
            if let Operation::Preview(package) = &request.operation
                && !matches!(s.market.seller.form.as_ref(), Some(Form::Publish(form)) if form.package == *package)
            {
                return true;
            }
            if matches!(
                request.operation,
                Operation::Publish { .. } | Operation::Import { .. } | Operation::Update { .. }
            ) {
                close(s);
            }
            s.market.seller.error = Some(error);
            return true;
        }
    };
    match &request.operation {
        Operation::Preview(package) => {
            if let Some(Form::Publish(form)) = s.market.seller.form.as_mut()
                && form.package == *package
                && form.preview_asked.as_ref() == Some(package)
            {
                if reply["files"].is_object() && reply["secrets"].is_array() {
                    form.preview = Some(reply);
                } else {
                    s.market.seller.error = Some(unreadable("预览"));
                }
            }
        }
        Operation::Export(_) => {
            let text = str_at(&reply, "package");
            if let Ok(package) = incoming(text) {
                s.market.seller.export = Some((export_name(&package.name), text.into()));
            } else {
                s.market.seller.error = Some(unreadable("文件"));
            }
        }
        Operation::Import { .. } => {
            if let Some(id) = reply["bot"]["id"].as_str().filter(|id| listing_id(id)) {
                if !s.bots.iter().any(|bot| bot["id"] == id) {
                    s.bots.push(reply["bot"].clone());
                }
                if super::sheet::shown(s) {
                    s.select_bot(id.into());
                }
            }
            close(s);
        }
        Operation::UpdatePreview { bot } => {
            if let Some(Form::Update(form)) = s.market.seller.form.as_mut()
                && form.bot == *bot
            {
                if reply["current"].is_boolean()
                    && ["added", "changed", "removed"]
                        .iter()
                        .all(|key| reply[*key].is_array())
                {
                    form.changes = Some(reply);
                } else {
                    s.market.seller.error = Some(unreadable("预览"));
                }
            }
        }
        _ => close(s),
    }
    true
}

pub(super) fn package_selected(s: &mut State, bytes: Vec<u8>) {
    let selected = String::from_utf8(bytes)
        .map_err(|_| tr("这不是 Genmubot 的 Bot 文件"))
        .and_then(|text| incoming(&text).map(|incoming| (text, incoming)));
    match selected {
        Ok((package, info)) => open(
            s,
            Form::Import(ImportDraft {
                package,
                title: info.name,
                wanted: capabilities(&info.requests).join(&tr("、")),
                network: false,
                engine: Engine::from_requests(&info.requests),
            }),
        ),
        Err(error) => s.market.seller.error = Some(error),
    }
}

fn export_name(value: &str) -> String {
    format!(
        "{}.genmubot.json",
        crate::desktop::downloads::filename(value)
    )
}

enum FileResult {
    Package(Vec<u8>),
    Avatar(String),
    Saved,
}

#[derive(Clone, Copy)]
enum Pick {
    Package,
    Avatar,
}

fn start_file(
    s: &mut State,
    tx: &mut Tx,
    job: impl FnOnce() -> Result<FileResult, String> + Send + 'static,
) {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(job());
    });
    s.market.seller.file = Some(receive);
    tx.wake_after(Duration::from_millis(33));
}

fn poll_file(s: &mut State, tx: &mut Tx) -> bool {
    let Some(result) = s.market.seller.file.as_ref().map(mpsc::Receiver::try_recv) else {
        return false;
    };
    let result = match result {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            tx.wake_after(Duration::from_millis(33));
            return false;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err(tr("打不开这个文件")),
    };
    s.market.seller.file = None;
    match result {
        Ok(FileResult::Package(bytes)) => package_selected(s, bytes),
        Ok(FileResult::Avatar(avatar)) => {
            if let Some(Form::Profile(form)) = s.market.seller.form.as_mut() {
                form.avatar = avatar;
            }
        }
        Ok(FileResult::Saved) => s.status = tr("已保存"),
        Err(error) => s.market.seller.error = Some(error),
    }
    true
}

fn pick(s: &mut State, tx: &mut Tx, target: Pick) {
    if !enabled(s) || s.market.seller.file.is_some() {
        return;
    }
    let session = s.market.session;
    let generation = s.market.generation;
    let options = match target {
        Pick::Package => rune::FileDialogOptions {
            title: tr("导入文件"),
            ..Default::default()
        }
        .filter("Genmubot", &["json"]),
        Pick::Avatar => rune::FileDialogOptions {
            title: tr("选择头像"),
            ..Default::default()
        }
        .filter(tr("头像"), &["png", "jpeg", "jpg", "webp"]),
    };
    tx.open_file(options, move |s: &mut State, result, tx| {
        if s.market.session != session || s.market.generation != generation {
            return;
        }
        match result {
            Ok(Some(path)) => start_file(s, tx, move || match target {
                Pick::Package => local_bytes(&path, PACKAGE_LIMIT).map(FileResult::Package),
                Pick::Avatar => {
                    avatar_from(&local_bytes(&path, AVATAR_INPUT_LIMIT)?).map(FileResult::Avatar)
                }
            }),
            Ok(None) => {}
            Err(error) => s.market.seller.error = Some(error.to_string()),
        }
    });
}

fn save_export(s: &mut State, tx: &mut Tx) {
    if !enabled(s) || s.market.seller.file.is_some() {
        return;
    }
    let Some((name, package)) = s.market.seller.export.clone() else {
        return;
    };
    let session = s.market.session;
    let generation = s.market.generation;
    tx.save_file(
        rune::FileDialogOptions {
            title: tr("导出文件"),
            file_name: Some(name),
            ..Default::default()
        }
        .filter("Genmubot", &["json"]),
        move |s: &mut State, result, tx| {
            if s.market.session != session || s.market.generation != generation {
                return;
            }
            match result {
                Ok(Some(path)) => start_file(s, tx, move || {
                    crate::desktop::downloads::save(&path, package.as_bytes(), || true)
                        .map(|_| FileResult::Saved)
                }),
                Ok(None) => {}
                Err(error) => s.market.seller.error = Some(error.to_string()),
            }
        },
    );
}

pub(super) fn pending(s: &State) -> bool {
    s.market.seller.pending.is_some() || s.market.seller.file.is_some()
}

pub(super) fn is_open(s: &State) -> bool {
    s.market.seller.form.is_some() || pending(s)
}

pub(super) fn keep_hidden(s: &State) -> bool {
    pending(s) || s.market.seller.export.is_some() || s.market.seller.error.is_some()
}

fn select_publish_bot(s: &mut State, bot: String) {
    if !enabled(s) {
        return;
    }
    let initial = array(&s.market.account, "listings")
        .iter()
        .find(|item| item["source"] == bot);
    let summary = initial
        .map(|item| str_at(item, "summary"))
        .unwrap_or("")
        .to_owned();
    let form = PublishDraft::select(bot);
    s.market.seller.summary = TextEdit::new(&summary);
    open(s, Form::Publish(form));
}

pub(super) fn publish_entry(s: &State, k: &Kit) -> El {
    let Some(id) = own_bots(s).next().and_then(|bot| bot["id"].as_str()) else {
        return empty("没有可以上架的 Bot", k);
    };
    let id = id.to_owned();
    super::web_button(
        "market-publish-entry",
        tr("上架一个 Bot"),
        ButtonVariant::Submit,
        ControlSize::Regular,
        Some(&icons::UPLOAD),
        true,
        !enabled(s) || pending(s),
        k,
        move |s| select_publish_bot(s, id.clone()),
    )
}

pub(super) fn import_entry(s: &State, k: &Kit) -> El {
    let disabled = !enabled(s) || pending(s);
    crate::theme::Button::new(tr("从文件导入"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .label_with(|style, ink| {
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::DOWNLOAD, 16.0).color(ink))
                .child(text(tr("从文件导入")).font(style).color(ink).max_lines(1))
        })
        .on_press_tx(|s, tx| pick(s, tx, Pick::Package))
        .build(k)
        .key("market-import-entry")
}

pub(super) fn profile_entry(s: &State, line: El, k: &Kit) -> El {
    clickable(s, line, k, |s| {
        let user = &s.market.account["account"];
        let links = SOCIALS.map(|(id, ..)| TextEdit::new(str_at(&user["links"], id)));
        let avatar = str_at(user, "avatar").to_owned();
        open(s, Form::Profile(ProfileDraft { avatar }));
        s.market.seller.links = links;
    })
    .label(tr("作者资料"))
}

/// A ListRow made a button: the tint under the pointer, sunk while pressed.
fn clickable(s: &State, line: El, k: &Kit, press: impl Fn(&mut State) + 'static) -> El {
    let ready = enabled(s) && !pending(s);
    let line = line
        .role("button")
        .focusable(ready)
        .hover(crate::theme::hover_fill(k))
        .press(super::super::menu::sunken(k))
        .focus_halo(k, crate::theme::radius::MD);
    if ready { line.on_press(press) } else { line }
}

pub(super) fn listing_entry(s: &State, listing: &Value, line: El, k: &Kit) -> El {
    let id = str_at(listing, "id").to_owned();
    if !listing_id(&id) {
        return line;
    }
    let name = str_at(listing, "name").to_owned();
    let live = listing["status"] == "live";
    let blocked = listing["status"] == "blocked";
    let reason = listing["reason"]
        .as_str()
        .filter(|r| !r.trim().is_empty())
        .map(str::to_owned);
    let key = format!("market-manage-{id}");
    clickable(s, line, k, move |s| {
        open(
            s,
            Form::Listing(ListingDraft {
                id: id.clone(),
                name: name.clone(),
                live,
                blocked,
                reason: reason.clone(),
                confirmation: None,
            }),
        );
    })
    .key(key)
}

pub(super) fn update_entry(s: &State, license: &Value, k: &Kit) -> Option<El> {
    if license["update"] != true || license["blocked"] == true {
        return None;
    }
    let id = license["bot"]
        .as_str()
        .filter(|id| listing_id(id))?
        .to_owned();
    let name = str_at(license, "name").to_owned();
    let full = s
        .bots
        .iter()
        .any(|bot| bot["id"] == id && bot["access"] == "full");
    Some(button_for(
        s,
        k,
        format!("market-update-{id}"),
        tr("更新"),
        move |s| {
            open(
                s,
                Form::Update(UpdateDraft {
                    bot: id.clone(),
                    name: name.clone(),
                    changes: None,
                    full,
                }),
            );
            send(s, Operation::UpdatePreview { bot: id.clone() });
        },
    ))
}

pub(super) fn feedback(s: &State, k: &Kit) -> Option<El> {
    if s.market.seller.form.is_some() {
        return None;
    }
    let error = s.market.seller.error.as_ref()?;
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(super::super::notice::danger(k, error))
            .child(small_button(
                "market-seller-error-dismiss",
                tr("完成"),
                k,
                |s| s.market.seller.error = None,
            )),
    )
}

pub(super) fn form(s: &State, k: &Kit) -> Option<Sheet> {
    let mut body = col().key("market-seller-form").w_full().gap(12.0);
    if let Some(error) = &s.market.seller.error {
        body = body.child(super::super::notice::danger(k, error));
    }
    let open = s.market.seller.form.as_ref()?;
    let (form, submit) = match open {
        Form::Publish(form) => publish_form(s, form, k),
        Form::Listing(form) => listing_form(s, form, k),
        Form::Profile(form) => profile_form(s, form, k),
        Form::Import(form) => import_form(s, form, k),
        Form::Update(form) => update_form(s, form, k),
    };
    // A listing's page edits nothing until a status change is asked for: there is no cancelling.
    let done = matches!(open, Form::Listing(_)) && submit.is_none();
    let cancel = foot_button(
        "market-seller-close",
        tr(if done { "完成" } else { "取消" }),
        ButtonVariant::Ghost,
        pending(s),
        k,
        close,
    );
    Some(Sheet::new(body.child(form), cancel, submit))
}

/// A labelled field around a control of this form.
fn field(k: &Kit, label: String, control: El) -> El {
    super::super::field::field(k, label, false, control).py(6.0)
}

fn publish_form(s: &State, form: &PublishDraft, k: &Kit) -> (El, Option<El>) {
    let draft = &s.market.seller;
    let off = !enabled(s) || pending(s);
    let body = col()
        .w_full()
        .gap(5.5)
        .child(heading(tr("上架一个 Bot"), k))
        .child(
            super::super::grouped(
                k,
                vec![
                    field(
                        k,
                        tr("选择 Bot"),
                        row()
                            .role("radiogroup")
                            .label(tr("选择 Bot"))
                            .w_full()
                            .gap(6.0)
                            .flex_wrap()
                            .children(
                                own_bots(s).map(|bot| bot_chip(s, bot, &form.package.bot, off, k)),
                            ),
                    ),
                    field(
                        k,
                        tr("一句话介绍"),
                        crate::theme::well(
                            k,
                            TextInput::new(&draft.summary)
                                .label(tr("一句话介绍"))
                                .width(None)
                                .disabled(pending(s))
                                .on_edit(|s: &mut State| &mut s.market.seller.summary)
                                .plain()
                                .build(k),
                            draft.summary.focused,
                        )
                        .key("market-seller-summary"),
                    ),
                ],
            )
            .key("market-publish-fields"),
        )
        .child(
            crate::theme::card(k)
                .child(switch_row(
                    k,
                    "market-seller-memory",
                    tr("包含记忆"),
                    form.package.memory,
                    off,
                    |s| {
                        if let Some(Form::Publish(form)) = s.market.seller.form.as_mut() {
                            form.package.memory = !form.package.memory;
                            form.invalidate();
                        }
                    },
                ))
                .child(crate::theme::hairline(k))
                .child(switch_row(
                    k,
                    "market-seller-network",
                    tr("需要联网"),
                    form.package.network,
                    off,
                    |s| {
                        if let Some(Form::Publish(form)) = s.market.seller.form.as_mut() {
                            form.package.network = !form.package.network;
                            form.invalidate();
                        }
                    },
                )),
        );
    let export = if draft.export.is_some() {
        crate::theme::Button::new(tr("保存"))
            .control_size(ControlSize::Small)
            .disabled(pending(s))
            .on_press_tx(save_export)
            .build(k)
            .key("market-save-export")
    } else {
        let package = form.package.clone();
        let off = !form.ready() || off || !enabled(s) || pending(s);
        crate::view::panels::export_key(
            k,
            "market-seller-export",
            "导出文件",
            off,
            move |s, _| {
                send(s, Operation::Export(package.clone()));
            },
        )
    };
    // Only a shared market has other users; the built-in one is this device's alone.
    let audience = tr(if s.market.shared {
        "其他用户会看到这些"
    } else {
        "Bot 包里会有这些"
    });
    let mut seen = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(audience)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(export),
    );
    if let Some(preview) = &form.preview {
        seen = seen.child(preview_body(s, preview, k));
    } else if draft.error.is_some() {
        seen = seen.child(row().child(button_for(
            s,
            k,
            "market-preview-retry",
            tr("重试"),
            |s| {
                if let Some(Form::Publish(form)) = s.market.seller.form.as_mut() {
                    form.invalidate();
                }
            },
        )));
    } else {
        seen = seen.child(super::super::loading(k));
    }
    let label = tr(if s.market.shared {
        "提交审核"
    } else {
        "上架"
    });
    let submit = submit_button(s, k, "market-seller-publish", label, form.publish(draft));
    (body.child(seen), Some(submit))
}

/// One of the seller's own Bots: its face and name on a capsule, tinted with the accent when chosen.
fn bot_chip(s: &State, bot: &Value, chosen: &str, off: bool, k: &Kit) -> El {
    let id = str_at(bot, "id").to_owned();
    let selected = chosen == id;
    let chip = row()
        .key(format!("market-seller-bot-{id}"))
        .role("radio")
        .label(str_at(bot, "name"))
        .checked(selected)
        .focusable(!off)
        .h(28.0)
        .pl(4.0)
        .pr(10.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::tint(k))
        .focus_halo(k, crate::theme::radius::PILL)
        .child(crate::art::avatar(s, bot, 20.0, k.dark))
        .child(
            text(str_at(bot, "name").to_owned())
                .font(font(k, 12.0, 500.0))
                .color(if selected {
                    k.c.text_accent
                } else {
                    k.c.text_weak
                })
                .max_lines(1)
                .a11y_hidden(),
        );
    let chip = if selected {
        crate::theme::chosen(k, chip)
    } else {
        chip.hover(crate::theme::hover_fill(k))
    };
    if off {
        chip.opacity(0.45)
    } else {
        chip.on_press(move |s: &mut State| select_publish_bot(s, id.clone()))
    }
}

/// What a buyer gets, in one card: files and routines open to their words, widgets and wants
/// are named. Anything that stops the listing leads, as a danger notice.
fn preview_body(s: &State, preview: &Value, k: &Kit) -> El {
    let danger = |k: &Kit, words: String| super::super::notice::danger(k, words);
    let mut body = col().w_full().gap(6.0);
    for hit in array(preview, "secrets") {
        body = body.child(danger(
            k,
            t(
                "{0} 里有 {1}，删掉才能上架",
                &[str_at(hit, "place"), str_at(hit, "kind")],
            ),
        ));
    }
    if let Some(problem) = preview["problem"].as_str() {
        body = body.child(danger(k, problem.to_owned()));
    }
    let mut rows = Vec::new();
    for (path, content) in preview["files"].as_object().into_iter().flatten() {
        rows.push(preview_row(
            s,
            &icons::FILE,
            Some(format!("file:{path}")),
            path.clone(),
            content.as_str().unwrap_or(""),
            k,
        ));
    }
    for routine in array(preview, "routines") {
        let name = str_at(routine, "name");
        let schedule = str_at(routine, "schedule");
        rows.push(preview_row(
            s,
            &icons::REPEAT,
            Some(format!("routine:{name}")),
            format!("{} · {schedule}", t("定时任务 {0}", &[name])),
            str_at(routine, "prompt"),
            k,
        ));
    }
    for widget in array(preview, "islands").iter().filter_map(Value::as_str) {
        rows.push(preview_row(
            s,
            &icons::LAYOUT_DASHBOARD,
            None,
            t("挂件 {0}", &[widget]),
            "",
            k,
        ));
    }
    let wants = capabilities(&preview["requests"]);
    if !wants.is_empty() {
        rows.push(preview_row(
            s,
            &icons::CIRCLE_ALERT,
            None,
            t("想要：{0}", &[&wants.join(&tr("、"))]),
            "",
            k,
        ));
    }
    if rows.is_empty() {
        return body;
    }
    body.child(
        crate::theme::card(k)
            .child(super::super::divided(k, rows).clip_rounded(crate::theme::radius::MD)),
    )
}

/// A 32pt line of the preview card: a mark, the name, and with an `id` a chevron that opens the
/// words in a well under it.
fn preview_row(
    s: &State,
    glyph: &'static rune::Icon,
    id: Option<String>,
    label: String,
    content: &str,
    k: &Kit,
) -> El {
    let bar = row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .child(rune::icon(glyph, 16.0).color(k.c.text_muted).a11y_hidden())
        .child(
            text(label.clone())
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .grow(1.0)
                .min_w(0.0),
        );
    let Some(id) = id else {
        return bar;
    };
    let open = s.market.seller.preview_open.as_ref() == Some(&id);
    let bar = bar
        .key(format!("market-preview-{id}"))
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::SM)
        .child(super::super::disclosure_chevron(k, open))
        .on_press(move |s: &mut State| {
            s.market.seller.preview_open = if open { None } else { Some(id.clone()) };
        });
    let mut block = col().w_full().child(bar);
    if open {
        block = block.child(crate::theme::hairline(k)).child(
            col()
                .w_full()
                .px(10.0)
                .py(8.0)
                .fill(crate::theme::well_fill(k))
                .child(body_text(content.to_owned(), k)),
        );
    }
    block
}

fn listing_form(s: &State, form: &ListingDraft, k: &Kit) -> (El, Option<El>) {
    // What its row in My listings showed, read again from the account: state, holders, pitch.
    let listing = array(&s.market.account, "listings")
        .iter()
        .find(|item| item["id"] == form.id.as_str());
    let state = if form.blocked {
        Some(("已被平台下架", Tone::Danger))
    } else {
        listing.map(super::listing_state)
    };
    let mut header = row().w_full().center_y().gap(8.0).min_h(36.0);
    let mut identity = row()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .gap(8.0)
        .flex_wrap()
        .child(heading(&form.name, k).shrink());
    if let Some((label, tone)) = state {
        identity =
            identity.child(
                row()
                    .key("market-listing-facts")
                    .center_y()
                    .gap(8.0)
                    .flex_wrap()
                    .child(badge(tr(label), tone, k))
                    .children(listing.map(|item| {
                        note(t("{0} 人持有", &[&number(item, "holders").to_string()]), k)
                    })),
            );
    }
    header = header.child(identity);
    if !form.blocked && form.confirmation.is_none() {
        let live = !form.live;
        header = header.child(button_for(
            s,
            k,
            "market-listing-status",
            tr(if live { "重新上架" } else { "下架" }),
            move |s| {
                if let Some(Form::Listing(form)) = s.market.seller.form.as_mut() {
                    form.confirmation = Some(live);
                }
            },
        ));
    }
    let mut rows = vec![header];
    if let Some(pitch) = listing
        .map(|item| str_at(item, "summary"))
        .filter(|s| !s.trim().is_empty())
    {
        rows.push(
            body_text(pitch.to_owned(), k)
                .py(6.0)
                .key("market-listing-pitch"),
        );
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(super::super::grouped(k, rows).key("market-listing-overview"))
        .children(
            form.reason
                .as_deref()
                .map(|reason| super::super::notice::danger(k, reason)),
        );
    if form.blocked {
        return (body, None);
    }
    if let Some(live) = form.confirmation {
        let label = tr(if live { "重新上架" } else { "下架" });
        let detail = tr(if live {
            "重新上架后会再次在市场中展示并开放获取。"
        } else {
            "下架后不再对新用户展示，已获取的用户仍可继续使用。"
        });
        body = body.child(crate::view::confirm_dialog::consequence(k, detail));
        let submit = crate::theme::Button::new(label)
            .variant(if live {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Danger
            })
            .control_size(ControlSize::Regular)
            .disabled(!enabled(s) || pending(s))
            .on_press({
                let listing = form.id.clone();
                move |s: &mut State| {
                    send(
                        s,
                        Operation::Listed {
                            listing: listing.clone(),
                            live,
                        },
                    );
                }
            })
            .build(k)
            .key("market-listing-confirm-status");
        let submit = if live {
            submit.default_button()
        } else {
            submit
        };
        return (body, Some(submit));
    }
    (body, None)
}

/// Examples for the author links, in SOCIALS order.
const SAMPLES: [&str; 4] = [
    "linkedin.com/in/你的名字",
    "facebook.com/你的名字",
    "x.com/你的名字",
    "github.com/你的名字",
];

fn profile_form(s: &State, form: &ProfileDraft, k: &Kit) -> (El, Option<El>) {
    let user = &s.market.account["account"];
    let name = str_at(user, "name");
    let body = col()
        .w_full()
        .gap(8.0)
        .child(heading(tr("作者资料"), k))
        .child(
            crate::theme::card(k).child(
                super::super::list_row(
                    k,
                    "market-profile-face",
                    avatar(s, &form.avatar, name, 32.0, k),
                    name,
                    k.c.text_base,
                    None,
                    Some(
                        crate::theme::Button::new(tr("换头像"))
                            .control_size(ControlSize::Small)
                            .disabled(!enabled(s) || pending(s))
                            .on_press_tx(|s, tx| pick(s, tx, Pick::Avatar))
                            .build(k)
                            .key("market-change-avatar"),
                    ),
                )
                .px(10.0),
            ),
        );
    let links = SOCIALS
        .iter()
        .enumerate()
        .map(|(index, (_, label, _))| {
            field(
                k,
                (*label).to_owned(),
                crate::theme::well(
                    k,
                    TextInput::new(&s.market.seller.links[index])
                        .label(*label)
                        .placeholder(tr(SAMPLES[index]))
                        .width(None)
                        .disabled(pending(s))
                        .on_edit(move |s: &mut State| &mut s.market.seller.links[index])
                        .plain()
                        .build(k),
                    s.market.seller.links[index].focused,
                )
                .key(format!("market-profile-link-{index}")),
            )
        })
        .collect();
    let body = body.child(super::super::grouped(k, links).key("market-profile-links"));
    let links = s
        .market
        .seller
        .links
        .each_ref()
        .map(|edit| edit.text.trim().to_owned());
    let edit_ok = s
        .market
        .seller
        .links
        .iter()
        .all(|edit| edit.preedit().is_none());
    let operation = edit_ok.then(|| Operation::Profile {
        avatar: form.avatar.clone(),
        links,
    });
    let submit = submit_button(s, k, "market-save-profile", tr("保存"), operation);
    (body, Some(submit))
}

fn import_form(s: &State, form: &ImportDraft, k: &Kit) -> (El, Option<El>) {
    let body = col()
        .w_full()
        .gap(12.0)
        .child(heading(t("安装 {0}", &[&form.title]), k))
        .child(install_options(
            k,
            pending(s),
            form.engine,
            form.network,
            &form.wanted,
            |s, engine| {
                if let Some(Form::Import(form)) = s.market.seller.form.as_mut() {
                    form.engine = engine;
                }
            },
            |s| {
                if let Some(Form::Import(form)) = s.market.seller.form.as_mut() {
                    form.network = !form.network;
                }
            },
        ));
    let submit = foot_button(
        "market-import-confirm",
        tr("安装"),
        ButtonVariant::Submit,
        !enabled(s) || pending(s),
        k,
        |s| {
            if let Some(Form::Import(form)) = s.market.seller.form.as_ref() {
                let operation = Operation::Import {
                    package: form.package.clone(),
                    network: form.network,
                    engine: form.engine,
                };
                send(s, operation);
            }
        },
    );
    (body, Some(submit))
}

fn update_form(s: &State, form: &UpdateDraft, k: &Kit) -> (El, Option<El>) {
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(heading(t("更新 {0}", &[&form.name]), k));
    let Some(changes) = &form.changes else {
        if s.market.seller.error.is_some() {
            let bot = form.bot.clone();
            return (
                body.child(row().child(button_for(
                    s,
                    k,
                    "market-update-retry",
                    tr("重试"),
                    move |s| {
                        send(s, Operation::UpdatePreview { bot: bot.clone() });
                    },
                ))),
                None,
            );
        }
        return (body.child(super::super::loading(k)), None);
    };
    let mut lines = Vec::new();
    for (key, label) in [("added", "新增"), ("changed", "更新"), ("removed", "删除")] {
        for value in array(changes, key).iter().filter_map(Value::as_str) {
            lines.push(fact(label, value.into(), k));
        }
    }
    body = if lines.is_empty() {
        body.child(super::super::empty_note(k, "文件没有变化"))
    } else {
        body.child(crate::view::parts::list_box(
            k,
            "market-update-changes",
            6.5,
            lines,
        ))
    };
    if form.full {
        body = body.child(super::super::notice::danger(
            k,
            tr("更新后，这个 Bot 的权限将从「完全」降为「工作区」，仅能读写自身工作目录。"),
        ));
    }
    let submit = submit_button(
        s,
        k,
        "market-update-confirm",
        tr("更新"),
        (changes["current"] == false).then(|| Operation::Update {
            bot: form.bot.clone(),
        }),
    );
    (body, Some(submit))
}

fn button_for(
    s: &State,
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    press: impl Fn(&mut State) + 'static,
) -> El {
    small_button(key, label, k, press).disabled(!enabled(s) || pending(s))
}

fn submit_button(
    s: &State,
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    operation: Option<Operation>,
) -> El {
    crate::theme::Button::new(label)
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .disabled(!enabled(s) || pending(s) || operation.is_none())
        .on_press(move |s: &mut State| {
            if let Some(operation) = operation.clone() {
                send(s, operation);
            }
        })
        .build(k)
        .key(key)
        .default_button()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::market::tests::tap;
    use rune::{Env, FileDialogKind, Runtime};

    fn typed(operation: Operation) -> SellerRequest {
        SellerRequest {
            session: 2,
            generation: 4,
            operation,
        }
    }

    #[test]
    fn market_seller_typed_routes_cover_read_modify_install_and_release() {
        let package = Outgoing {
            bot: "fixture".into(),
            memory: false,
            network: false,
        };
        let preview = typed(Operation::Preview(package.clone()))
            .request()
            .unwrap();
        assert!(
            matches!(preview, Request::Post(path,body,15) if path == "/market/package/preview"
            && body == json!({"bot":"fixture","memory":false,"network":false}))
        );
        let published = typed(Operation::Publish {
            package: package.clone(),
            summary: "Example".into(),
        })
        .request()
        .unwrap();
        assert!(
            matches!(published, Request::Post(path,body,30) if path == "/market/package/publish"
            && body["summary"] == "Example" && body.get("price_jpy").is_none() && body.get("plan").is_none())
        );
        assert!(
            typed(Operation::Publish {
                package,
                summary: "   ".into(),
            })
            .request()
            .is_err()
        );
        assert!(
            matches!(typed(Operation::UpdatePreview {bot:"fixture".into()}).request(),
            Ok(Request::Get(path)) if path == "/market/bots/fixture/update")
        );
        assert!(
            typed(Operation::Update {
                bot: "../fake".into()
            })
            .request()
            .is_err()
        );
    }

    #[test]
    fn market_seller_preview_requires_current_inputs_and_no_secret_findings() {
        let mut form = PublishDraft::select("fixture".into());
        assert!(!form.ready());
        form.preview_asked = Some(form.package.clone());
        form.preview = Some(json!({"files":{"AGENTS.md":"fixture"},"secrets":[],"problem":null}));
        assert!(form.ready());
        form.package.network = true;
        assert!(!form.ready());
        form.preview_asked = Some(form.package.clone());
        form.preview = Some(json!({"files":{},"secrets":[{"kind":"token"}],"problem":null}));
        assert!(!form.ready());
    }

    #[test]
    fn market_seller_profile_and_package_inputs_are_bounded() {
        assert!(
            social_links(&[
                "linkedin.com/in/example".into(),
                "".into(),
                "".into(),
                "https://github.com/example".into()
            ])
            .is_ok()
        );
        assert!(
            social_links(&[
                "".into(),
                "".into(),
                "".into(),
                "https://github.com.attacker.invalid/x".into()
            ])
            .is_err()
        );
        assert!(avatar_from(b"<svg/>").is_err());
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 1)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let photo = avatar_from(&bytes.into_inner()).unwrap();
        assert!(photo.starts_with("data:image/jpeg;base64,"));
        assert!(avatar_bytes(&photo).is_some());
        assert!(incoming("{}").is_err());
        assert!(incoming(&"a".repeat(PACKAGE_LIMIT + 1)).is_err());
        let data = json!({"format":1,"name":"Sample","files":{"AGENTS.md":"sample"},"requests":{}})
            .to_string();
        assert_eq!(incoming(&data).unwrap().name, "Sample");
    }

    #[test]
    fn market_seller_canceling_native_import_selects_no_package_and_sends_nothing() {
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
        rt.update(|s, _| super::sheet::open(s, super::sheet::ASSISTANTS));
        rt.update(|s, _| {
            s.market.begin(Some(12));
            s.market.connected = Some(true);
            s.market.tab = Tab::Owned;
            s.market.account = json!({"account":{"name":"Fixture"},"licenses":[]});
        });
        rt.frame(0.0);
        tap(&mut rt, "market-import-entry");
        assert_eq!(
            rt.file_dialog().map(|(kind, _)| kind),
            Some(FileDialogKind::Open)
        );
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.find("market-owned").is_some());
        assert!(rt.state.market.seller.form.is_none());
        assert!(rt.state.actions.is_empty());
    }

    #[test]
    fn publish_preview_claims_other_users_only_in_a_shared_market() {
        for (shared, header) in [(false, "Bot 包里会有这些"), (true, "其他用户会看到这些")]
        {
            let mut s = State {
                fixture: true,
                ready: true,
                backend_session: Some(12),
                ..State::default()
            };
            s.market.begin(Some(12));
            s.market.connected = Some(true);
            s.market.shared = shared;
            open(
                &mut s,
                Form::Publish(PublishDraft::select("fixture".into())),
            );
            let mut rt = Runtime::new(
                s,
                |s, _| form(s, &crate::theme::kit(false)).unwrap().body,
                (600.0, 700.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(header)),
                "shared={shared}"
            );
        }
    }

    #[test]
    fn listing_page_shows_state_holders_and_pitch_and_its_foot_says_done() {
        let mut s = State {
            fixture: true,
            ready: true,
            backend_session: Some(12),
            ..State::default()
        };
        s.market.begin(Some(12));
        s.market.connected = Some(true);
        s.market.account = json!({"account": {"name": "合成用户"}, "licenses": [], "listings": [
            {"id": "lst-1", "name": "示例 Bot", "summary": "每天整理日报", "status": "live", "review": "pending", "holders": 3}
        ]});
        open(
            &mut s,
            Form::Listing(ListingDraft {
                id: "lst-1".into(),
                name: "示例 Bot".into(),
                live: true,
                blocked: false,
                reason: None,
                confirmation: None,
            }),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let sheet = form(s, &crate::theme::kit(false)).unwrap();
                col().w_full().child(sheet.body).child(sheet.foot)
            },
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        for want in ["审核中", "3 人持有", "每天整理日报", "下架", "完成"] {
            assert!(texts.iter().any(|t| t == want), "missing {want}: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "取消"), "{texts:?}");
        rt.set_viewport((280.0, 500.0), 1.0);
        rt.update(|s, _| {
            if let Some(Form::Listing(draft)) = s.market.seller.form.as_mut() {
                draft.name = "Weekly planning and product quality review".into();
            }
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let [x, y, width, height] = rt.presented("market-listing-overview").unwrap().0;
        for key in [
            "market-listing-facts",
            "market-listing-pitch",
            "market-listing-status",
        ] {
            let [a, b, w, h] = rt.presented(key).unwrap().0;
            assert!(
                a >= x && b >= y && a + w <= x + width && b + h <= y + height,
                "{key}"
            );
        }
        let [fx, _, fw, _] = rt.presented("market-listing-facts").unwrap().0;
        let [sx, _, _, _] = rt.presented("market-listing-status").unwrap().0;
        assert!(fx + fw <= sx);
        // Asking to unlist is a step that can be cancelled.
        tap(&mut rt, "market-listing-status");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("取消"))
        );
        // A listing the account no longer holds leaves no empty facts row under the name.
        rt.update(|s, _| s.market.account["listings"] = json!([]));
        rt.frame(0.0);
        assert!(rt.find("market-listing-facts").is_none());
    }

    #[test]
    fn listing_form_unlist_relist_confirmation_copy_non_default_danger_and_cancel() {
        let build = |live: bool| {
            let mut s = State {
                fixture: true,
                ready: true,
                backend_session: Some(12),
                ..State::default()
            };
            s.market.begin(Some(12));
            s.market.connected = Some(true);
            open(
                &mut s,
                Form::Listing(ListingDraft {
                    id: "lst-1".into(),
                    name: "示例 Bot".into(),
                    live: !live,
                    blocked: false,
                    reason: None,
                    confirmation: Some(live),
                }),
            );
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let sheet = form(s, &crate::theme::kit(false)).unwrap();
                    col().w_full().child(sheet.body).child(sheet.foot)
                },
                (600.0, 500.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt
        };
        let has_text = |rt: &Runtime<State>, exact: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(exact))
        };

        // Unlist confirmation: consequence copy, Danger action is NOT default_button, and Cancel backs out to ListingDraft.
        let mut unlist = build(false);
        assert!(has_text(
            &unlist,
            "下架后不再对新用户展示，已获取的用户仍可继续使用。"
        ));
        assert!(unlist.find("market-listing-confirm-status").is_some());
        unlist.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        unlist.frame(0.0);
        assert!(
            unlist.state.actions.is_empty(),
            "Return must not trigger Danger unlist confirmation"
        );
        close(&mut unlist.state);
        assert!(matches!(
            unlist.state.market.seller.form,
            Some(Form::Listing(ListingDraft {
                confirmation: None,
                ..
            }))
        ));
        close(&mut unlist.state);
        assert!(unlist.state.market.seller.form.is_none());

        // Relist confirmation: consequence copy and Cancel backs out cleanly.
        let mut relist = build(true);
        assert!(has_text(
            &relist,
            "重新上架后会再次在市场中展示并开放获取。"
        ));
        assert!(relist.find("market-listing-confirm-status").is_some());
        close(&mut relist.state);
        assert!(matches!(
            relist.state.market.seller.form,
            Some(Form::Listing(ListingDraft {
                confirmation: None,
                ..
            }))
        ));
    }
}
