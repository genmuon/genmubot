//! Pictures for every Bot: one tool that draws with whichever connected source can. The Bot's
//! own source comes first, then a signed-in CLI (its plan pays), then the owner's API vendors.
use super::*;
use crate::gemini_bridge::{AuthState, VendorKind};
use crate::providers::{GOOGLE, VERTEX};
use crate::runner::{Access, Vendor};
use crate::tool_proxy::ToolLease;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::path::Path;
use std::time::Duration;

pub(crate) const TOOL: &str = "make_picture";
/// How long the tool may take. The parts below stay under it, so their own words reach the Bot.
pub(crate) const LIMIT: Duration = Duration::from_secs(330);
const DRAW: Duration = Duration::from_secs(240);
const FETCH: Duration = Duration::from_secs(60);
/// What a chat attachment may hold, and the same picture in base64 with room for the rest.
const PICTURE_BYTES: usize = 25 * 1024 * 1024;
const REPLY_BYTES: usize = 40 * 1024 * 1024;
const REFERENCE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Api {
    OpenAi,
    /// An address the owner added that speaks OpenAI's API. Its picture model is asked for.
    Custom,
    Gemini(VendorKind),
    OpenRouter,
    Xai,
    Zhipu,
    DashScope,
    Ark,
    MiniMax,
    SiliconFlow,
}

/// How a vendor draws: its API, the model used unless the Bot names one, and how many reference
/// pictures it takes. A vendor without a picture API is not here (Anthropic, DeepSeek, Kimi,
/// OpenCode Console, Ollama, LM Studio, and Qwen's coding plan).
fn vendor_api(id: &str, base: &str) -> Option<(Api, &'static str, usize)> {
    Some(match id {
        "openai" => (Api::OpenAi, "gpt-image-2.6-flare", 16),
        GOOGLE => (Api::Gemini(VendorKind::Google), "gemini-nano-banana-3", 14),
        VERTEX => (Api::Gemini(VendorKind::Vertex), "gemini-nano-banana-3", 14),
        "openrouter" => (Api::OpenRouter, "google/gemini-nano-banana-3", 14),
        "xai" => (Api::Xai, "grok-imagine-image-2.0", 5),
        "zhipu" => (Api::Zhipu, "glm-image", 0),
        "dashscope" if !base.contains("//coding.") => (Api::DashScope, "qwen-image-2.0-pro", 3),
        "ark" => (Api::Ark, "doubao-seedream-5-5-261028", 10),
        "minimax" => (Api::MiniMax, "image-01", 0),
        "siliconflow" => (Api::SiliconFlow, "Qwen/Qwen-Image", 1),
        _ if crate::providers::custom_api_base(id, base) => (Api::Custom, "", 16),
        _ => return None,
    })
}

struct Source {
    id: String,
    name: String,
    /// None is a signed-in CLI that draws by itself.
    api: Option<Api>,
    model: &'static str,
    references: usize,
}

/// What can draw for this Bot now, its own source first. A team's models are its company's list,
/// which names no picture model, so nothing is offered there.
fn sources(a: &App, c: &Connection, bot: &str) -> rusqlite::Result<(Vec<Source>, bool)> {
    let policy = a.hooks.policy();
    if policy.company_models(a)
        || policy.shared(a)
        || policy.in_team(a)
        || policy.member(a).is_some()
    {
        return Ok((Vec::new(), false));
    }
    let provider: String =
        c.query_row("SELECT provider FROM bots WHERE id=?1", [bot], |r| r.get(0))?;
    let choice = bot_config::model_choice(c, bot);
    let own = choice.vendor.as_deref().unwrap_or(&provider);
    let mut found: Vec<Source> = ["codex", "antigravity"]
        .into_iter()
        .filter(|id| {
            // Nobody watches this run, so on Windows it needs a CLI with a wall there.
            (!cfg!(windows) || reactions::walled_on_windows(id))
                && runner::cli_installed(a, id)
                && providers::signed_in_lately(&a.probes, id) == Some(true)
        })
        .filter_map(|id| {
            Some(Source {
                id: id.to_owned(),
                name: runner::cli_spec(id)?.name.to_owned(),
                api: None,
                model: "",
                references: 5,
            })
        })
        .collect();
    for (id, name, base) in providers::keyed_vendors(a, c)? {
        if let Some((api, model, references)) = vendor_api(&id, &base) {
            found.push(Source {
                id,
                name,
                api: Some(api),
                model,
                references,
            });
        }
    }
    found.sort_by_key(|source| source.id != own);
    // Codex draws by itself, and its pictures already go in the chat.
    let draws_itself = provider == "codex" && found.first().is_some_and(|s| s.id == "codex");
    if draws_itself {
        found.remove(0);
    }
    Ok((found, draws_itself))
}

/// The tool as this Bot sees it, or none when nothing connected can draw.
pub(crate) fn definition(a: &App, c: &Connection, bot: &str) -> Option<Value> {
    let (found, draws_itself) = sources(a, c, bot).ok()?;
    if found.is_empty() {
        return None;
    }
    let names = found
        .iter()
        .map(|s| format!("{}={}", s.id, s.name))
        .collect::<Vec<_>>()
        .join("，");
    let (when, which, required) = if draws_itself {
        (
            "你自带生图；用户点名下面的供应商时才用它。",
            "用户点名的供应商",
            json!(["prompt", "from"]),
        )
    } else {
        (
            "用户要图片、插画、海报或改图时用它。",
            "用哪家，默认第一个",
            json!(["prompt"]),
        )
    };
    Some(bot_tools::tool(
        TOOL,
        &format!("画一张图，或按参考图改图。{when}画好会直接显示在对话里，不用再发。失败不要自动重试，多半按张计费。"),
        json!({
            "type":"object",
            "required":required,
            "additionalProperties":false,
            "properties":{
                "prompt":{"type":"string","description":"画面描述：主体、风格、构图，要出现的文字原样写"},
                "references":{"type":"array","items":{"type":"string"},"description":"参考图或要改的图，工作目录内路径"},
                "shape":{"type":"string","enum":["square","landscape","portrait"]},
                "from":{"type":"string","enum":found.iter().map(|s| &s.id).collect::<Vec<_>>(),"description":format!("{which}：{names}")},
                "model":{"type":"string","description":"用户点名的生图模型 ID，要连同 from 一起给；一般不填"}
            }
        }),
    ))
}

struct Reference {
    path: String,
    mime: &'static str,
    bytes: Vec<u8>,
}
impl Reference {
    fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, STANDARD.encode(&self.bytes))
    }
}

/// A picture's type and extension, from its first bytes.
fn kind(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(("image/png", "png")),
        [0xff, 0xd8, 0xff, ..] => Some(("image/jpeg", "jpg")),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => {
            Some(("image/webp", "webp"))
        }
        _ => None,
    }
}

/// Draws one picture, puts it in the Bot's `images/` and shows it in the chat.
pub(crate) async fn draw(a: &App, bot: &str, task: &str, asked: &Value) -> Result<Value, String> {
    let prompt = asked["prompt"].as_str().unwrap_or("").trim();
    if prompt.is_empty() {
        return Err("Give the prompt".into());
    }
    if crate::chat_secrets::contains(prompt.as_bytes()) {
        return Err(crate::chat_secrets::REJECTED.into());
    }
    let (mut found, draws_itself) = sources(a, &a.db(), bot).map_err(|e| e.to_string())?;
    let named = asked["model"]
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    if let Some(from) = asked.get("from") {
        found.retain(|source| Some(source.id.as_str()) == from.as_str());
        if found.is_empty() {
            return Err("Choose a connected picture source in `from`.".into());
        }
    } else if draws_itself || named.is_some() {
        return Err("Give the picture source in `from`.".into());
    }
    if named.is_some() {
        // A CLI draws with its own model, so it cannot follow a named one.
        found.retain(|source| source.api.is_some());
    }
    if found.is_empty() {
        return Err("Nothing connected can draw this. The owner can sign in to Codex or Antigravity, or add an API key for a vendor with a picture model in Settings.".into());
    }
    let shape = asked["shape"].as_str();
    let mut references = Vec::new();
    let mut room = REFERENCE_BYTES;
    for path in asked["references"].as_array().into_iter().flatten() {
        let path = path.as_str().ok_or("Give each reference picture's path")?;
        let (_, _, _, bytes) =
            attachments::workspace_files::read_for_bot(a, bot, task, path).await?;
        let (mime, _) =
            kind(&bytes).ok_or_else(|| format!("{path} is not a PNG, JPEG or WebP picture"))?;
        room = room
            .checked_sub(bytes.len())
            .ok_or("The reference pictures are over 20 MB together")?;
        references.push(Reference {
            path: path.to_owned(),
            mime,
            bytes,
        });
    }
    found.retain(|source| references.len() <= source.references);
    if found.is_empty() {
        return Err(format!(
            "No source here can work from {} reference picture(s). Use fewer, or describe the picture instead.",
            references.len()
        ));
    }
    for source in &found {
        let Some(api) = source.api else {
            let path = draw_with_cli(a, bot, task, source, prompt, shape, &references).await?;
            return shown(a, bot, task, &path, source, None).await;
        };
        let vendor = providers::launch_vendor(a, &source.id).await?;
        let model = match named {
            Some(model) => model.to_owned(),
            None if api == Api::Custom => match custom_model(&vendor).await {
                Some(model) => model,
                None => continue,
            },
            None if api == Api::SiliconFlow && !references.is_empty() => {
                "Qwen/Qwen-Image-Edit".to_owned()
            }
            None => source.model.to_owned(),
        };
        let bytes = ask(api, &vendor, &model, prompt, shape, &references).await?;
        let (_, extension) =
            kind(&bytes).ok_or_else(|| format!("{} did not answer with a picture", source.name))?;
        let id = Uuid::new_v4().simple().to_string();
        let path = format!("images/picture-{}.{extension}", &id[..8]);
        attachments::workspace_files::save_for_bot(a, bot, task, &path, bytes).await?;
        return shown(a, bot, task, &path, source, Some(&model)).await;
    }
    Err(format!(
        "{} lists no picture model. Ask the owner which one to use and give it as `model`.",
        found[0].name
    ))
}

async fn shown(
    a: &App,
    bot: &str,
    task: &str,
    path: &str,
    source: &Source,
    model: Option<&str>,
) -> Result<Value, String> {
    attachments::share(a, bot, task, path).await?;
    Ok(
        json!({"status":"sent","message":"图片已经显示在对话里，不用再发。","path":path,"from":source.name,"model":model}),
    )
}

/// One read-only run of a signed-in CLI in the Bot's folder, outside the conversation. It can do
/// no more than the Bot's own turn; only the picture comes back, or why there is none.
async fn draw_with_cli(
    a: &App,
    bot: &str,
    task: &str,
    source: &Source,
    prompt: &str,
    shape: Option<&str>,
    references: &[Reference],
) -> Result<String, String> {
    a.admit_unqueued().map_err(|error| error.1)?;
    let project: String = a
        .db()
        .query_row("SELECT project FROM bots WHERE id=?1", [bot], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let mut order = "Make exactly one picture with your image generation tool, then reply with the single word done. Do nothing else.".to_owned();
    if let Some(shape) = shape {
        order += &format!("\nShape: {shape}.");
    }
    if !references.is_empty() {
        let paths: Vec<_> = references.iter().map(|r| r.path.as_str()).collect();
        order += &format!("\nEdit or follow these pictures: {}", paths.join(", "));
    }
    order += &format!("\nThe picture:\n{prompt}");
    let none: crate::tool_proxy::Executor =
        Arc::new(|_, _| Box::pin(async { Err("This run has no tools".into()) }));
    let lease = ToolLease::start(json!([]), none, Some(lease_file(a))).await?;
    let choice = Default::default();
    let origins = a.origins();
    let data = a.data_dir();
    let (_keep, stop) = watch::channel(false);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Value)>(128);
    let run = runner::run(
        runner::Launch {
            app: a,
            bot_id: Some(bot),
            provider: &source.id,
            project: &project,
            prompt: &order,
            connector_directory: None,
            resume_id: None,
            access: Access::ReadOnly,
            choice: &choice,
            vendor: None,
            lease: lease.file(),
            permission_prompt: false,
            redact: vec![lease.config().token.clone()],
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            workspaces: &a.workspace_root,
            data: &data,
            origins: &origins,
            profile: &a.profile,
            run: None,
            scoped_desktop_profile: None,
            team_desktop: false,
        },
        stop,
        tx,
    );
    let read = async {
        let (mut picture, mut session, mut said) = (None, None, None);
        while let Some((kind, value)) = rx.recv().await {
            for (kind, value) in event_parts(&kind, &value) {
                picture = turn_engine::picture(kind, value).or(picture);
                if kind == "output" {
                    session = value["session_id"].as_str().map(str::to_owned).or(session);
                    said = bot_config::display_text(value).or(said);
                }
            }
        }
        (picture, session, said)
    };
    let both = async { tokio::join!(run, read) };
    let (result, (picture, session, said)) = tokio::time::timeout(DRAW, both)
        .await
        .map_err(|_| format!("{} took too long to draw", source.name))?;
    drop(lease);
    result?;
    if let Some(path) = picture {
        return Ok(path);
    }
    // Antigravity leaves its picture in the conversation's own folder.
    if let Some(session) =
        session.filter(|id| source.id == "antigravity" && runner::valid_session_id(id))
    {
        let folder = a
            .profile
            .cli_home()
            .join(".gemini/antigravity-cli/brain")
            .join(session);
        let made = tokio::task::spawn_blocking(move || newest_picture(&folder))
            .await
            .ok()
            .flatten();
        if let Some((extension, bytes)) = made {
            let id = Uuid::new_v4().simple().to_string();
            let path = format!("images/picture-{}.{extension}", &id[..8]);
            attachments::workspace_files::save_for_bot(a, bot, task, &path, bytes).await?;
            return Ok(path);
        }
    }
    let said: String = said.unwrap_or_default().chars().take(300).collect();
    Err(format!("{} made no picture: {said}", source.name))
}

fn newest_picture(folder: &Path) -> Option<(&'static str, Vec<u8>)> {
    let (_, path) = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let named = entry.path().extension().is_some_and(|e| {
                ["png", "jpg", "jpeg", "webp"]
                    .iter()
                    .any(|known| e.eq_ignore_ascii_case(known))
            });
            (named && meta.is_file() && meta.len() <= PICTURE_BYTES as u64)
                .then(|| Some((meta.modified().ok()?, entry.path())))?
        })
        .max()?;
    let bytes = std::fs::read(path).ok()?;
    Some((kind(&bytes)?.1, bytes))
}

enum Body {
    Json(Value),
    /// OpenAI's edits take the pictures as files, and so do the servers that copy its API.
    Form(Vec<(&'static str, String)>),
}

/// The address and body for one picture. Gemini's address comes with its sign-in (`ask`).
fn request(
    api: Api,
    base: &str,
    model: &str,
    prompt: &str,
    shape: Option<&str>,
    references: &[Reference],
) -> (String, Body) {
    // Each vendor names sizes its own way: square, landscape, portrait.
    let size = |names: [&'static str; 3]| match shape {
        Some("square") => Some(names[0]),
        Some("landscape") => Some(names[1]),
        Some("portrait") => Some(names[2]),
        _ => None,
    };
    let ratio = size(["1:1", "3:2", "2:3"]);
    let urls = || references.iter().map(Reference::data_url);
    let origin = reqwest::Url::parse(base)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    let mut body = json!({"model":model,"prompt":prompt});
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            body[key] = value;
        }
    };
    let url = match api {
        Api::OpenAi | Api::Custom => {
            let root = crate::api_bridge::openai_base_url(base);
            let size = size(["1024x1024", "1536x1024", "1024x1536"]);
            if !references.is_empty() {
                let mut fields = vec![("model", model.to_owned()), ("prompt", prompt.to_owned())];
                fields.extend(size.map(|size| ("size", size.to_owned())));
                return (format!("{root}/images/edits"), Body::Form(fields));
            }
            put("size", size.map(Value::from));
            format!("{root}/images/generations")
        }
        Api::Gemini(_) => {
            let mut parts = vec![json!({"text":prompt})];
            parts.extend(references.iter().map(
                |r| json!({"inlineData":{"mimeType":r.mime,"data":STANDARD.encode(&r.bytes)}}),
            ));
            let mut config = json!({"responseModalities":["TEXT","IMAGE"]});
            if let Some(ratio) = ratio {
                config["imageConfig"] = json!({"aspectRatio":ratio});
            }
            return (
                String::new(),
                Body::Json(
                    json!({"contents":[{"role":"user","parts":parts}],"generationConfig":config}),
                ),
            );
        }
        Api::OpenRouter => {
            put("aspect_ratio", ratio.map(Value::from));
            let list: Vec<_> = urls()
                .map(|url| json!({"type":"image_url","image_url":{"url":url}}))
                .collect();
            put("input_references", (!list.is_empty()).then(|| json!(list)));
            format!("{}/v1/images", base.trim_end_matches('/'))
        }
        Api::Xai => {
            put("response_format", Some("b64_json".into()));
            put("aspect_ratio", ratio.map(Value::from));
            let mut list: Vec<_> = urls().map(|url| json!({"url":url})).collect();
            let root = base.trim_end_matches('/');
            match list.len() {
                0 => format!("{root}/images/generations"),
                1 => {
                    put("image", list.pop());
                    format!("{root}/images/edits")
                }
                _ => {
                    put("images", Some(json!(list)));
                    format!("{root}/images/edits")
                }
            }
        }
        Api::Zhipu => {
            put(
                "size",
                size(["1280x1280", "1568x1056", "1056x1568"]).map(Value::from),
            );
            format!("{origin}/api/paas/v4/images/generations")
        }
        Api::DashScope => {
            let mut content: Vec<_> = urls().map(|url| json!({"image":url})).collect();
            content.push(json!({"text":prompt}));
            let mut parameters = json!({"n":1,"watermark":false});
            if let Some(size) = size(["1536*1536", "1536*1024", "1024*1536"]) {
                parameters["size"] = size.into();
            }
            return (
                format!("{origin}/api/v1/services/aigc/multimodal-generation/generation"),
                Body::Json(
                    json!({"model":model,"input":{"messages":[{"role":"user","content":content}]},"parameters":parameters}),
                ),
            );
        }
        Api::Ark => {
            put("response_format", Some("b64_json".into()));
            put("watermark", Some(false.into()));
            put(
                "size",
                Some(
                    size(["2048x2048", "2304x1536", "1536x2304"])
                        .unwrap_or("2K")
                        .into(),
                ),
            );
            let list: Vec<_> = urls().collect();
            put("image", (!list.is_empty()).then(|| json!(list)));
            format!("{origin}/api/v3/images/generations")
        }
        Api::MiniMax => {
            put("response_format", Some("base64".into()));
            put("aspect_ratio", ratio.map(Value::from));
            format!("{origin}/v1/image_generation")
        }
        Api::SiliconFlow => {
            match urls().next() {
                Some(url) => put("image", Some(url.into())),
                None => put(
                    "image_size",
                    Some(
                        size(["1328x1328", "1664x928", "928x1664"])
                            .unwrap_or("1328x1328")
                            .into(),
                    ),
                ),
            }
            format!("{origin}/v1/images/generations")
        }
    };
    (url, Body::Json(body))
}

/// The picture in a vendor's answer, as base64 or as an address. The shapes do not overlap.
fn answered(reply: &Value) -> Option<&str> {
    [
        "/data/0/b64_json",
        "/data/0/url",
        "/images/0/url",
        "/data/image_base64/0",
    ]
    .iter()
    .find_map(|at| reply.pointer(at)?.as_str().filter(|s| !s.is_empty()))
    .or_else(|| {
        reply
            .pointer("/output/choices/0/message/content")?
            .as_array()?
            .iter()
            .find_map(|part| part["image"].as_str())
    })
    .or_else(|| {
        // A thinking model may send its drafts first, marked as thoughts.
        reply
            .pointer("/candidates/0/content/parts")?
            .as_array()?
            .iter()
            .rev()
            .filter(|part| part["thought"] != true)
            .find_map(|part| part["inlineData"]["data"].as_str())
    })
}

/// Why an answer without a picture has none, in the vendor's words.
fn refusal(reply: &Value) -> Option<&str> {
    [
        "/base_resp/status_msg",
        "/promptFeedback/blockReason",
        "/candidates/0/finishMessage",
        "/candidates/0/finishReason",
        "/error/message",
        "/data/0/error/message",
        "/message",
    ]
    .iter()
    .find_map(|at| reply.pointer(at)?.as_str().filter(|s| !s.is_empty()))
}

fn client(base: &str) -> &'static reqwest::Client {
    if crate::api_bridge::is_loopback_base_url(base) {
        crate::http_client::no_proxy_no_redirect()
    } else {
        crate::http_client::no_redirect()
    }
}

/// Asks once: a picture is paid for each time, also when its answer is lost on the way.
async fn ask(
    api: Api,
    vendor: &Vendor,
    model: &str,
    prompt: &str,
    shape: Option<&str>,
    references: &[Reference],
) -> Result<Vec<u8>, String> {
    let name = &vendor.name;
    let client = client(&vendor.base_url);
    let (mut url, body) = request(api, &vendor.base_url, model, prompt, shape, references);
    let mut secrets = Vec::new();
    let mut signed = None;
    if let Api::Gemini(kind) = api {
        let mut auth = AuthState::new(kind, vendor.base_url.clone(), vendor.key.clone())?;
        url = auth
            .stream_endpoint(model)?
            .replace(":streamGenerateContent?alt=sse", ":generateContent");
        signed = Some(auth.auth_header(client).await.map_err(|(_, why)| why)?);
        secrets = auth.secrets_to_scrub();
    }
    let mut send = client.post(url).timeout(DRAW);
    send = match body {
        Body::Json(body) => send.json(&body),
        Body::Form(fields) => {
            let mut form = reqwest::multipart::Form::new();
            for (key, value) in fields {
                form = form.text(key, value);
            }
            for (at, reference) in references.iter().enumerate() {
                let extension = kind(&reference.bytes).map_or("png", |(_, extension)| extension);
                let part = reqwest::multipart::Part::bytes(reference.bytes.clone())
                    .file_name(format!("{at}.{extension}"))
                    .mime_str(reference.mime)
                    .map_err(|e| e.to_string())?;
                form = form.part("image[]", part);
            }
            send.multipart(form)
        }
    };
    send = match signed {
        Some((header, value)) => send.header(header, value),
        None if vendor.key.is_empty() => send,
        None => send.bearer_auth(&vendor.key),
    };
    let lost = || {
        format!("The answer from {name} was lost, and it may still charge for the picture. Do not try again without asking the user.")
    };
    let response = send.send().await.map_err(|error| {
        if error.is_connect() {
            format!("Could not reach {name}")
        } else {
            lost()
        }
    })?;
    let status = response.status();
    let (bytes, cut) = connectors::capped(response, REPLY_BYTES)
        .await
        .map_err(|_| lost())?;
    let explain = |text: &str| {
        crate::api_bridge::extract_error_message_with_secrets(text, &vendor.key, &secrets)
    };
    if !status.is_success() {
        let why = explain(&String::from_utf8_lossy(&bytes));
        return Err(format!("{name} answered HTTP {}: {why}", status.as_u16()));
    }
    if cut {
        return Err(format!("The picture from {name} is too large"));
    }
    let reply: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("{name} did not answer with a picture"))?;
    let Some(picture) = answered(&reply) else {
        let why = refusal(&reply).map_or_else(|| "no reason given".to_owned(), explain);
        return Err(format!("{name} made no picture: {why}"));
    };
    if picture.starts_with("https://") || picture.starts_with("http://") {
        return fetch(picture, name).await;
    }
    let data = match picture.strip_prefix("data:") {
        Some(rest) => rest.split_once(',').map_or("", |(_, data)| data),
        None => picture,
    };
    let bytes = STANDARD
        .decode(data.trim())
        .map_err(|_| format!("{name} did not answer with a picture"))?;
    if bytes.len() > PICTURE_BYTES {
        return Err(format!("The picture from {name} is too large"));
    }
    Ok(bytes)
}

/// A picture the vendor keeps at an address for a while. The key does not go there, and neither
/// does a request to this computer or its network.
async fn fetch(url: &str, name: &str) -> Result<Vec<u8>, String> {
    let failed = || {
        format!("{name} made the picture, but it could not be downloaded. Do not draw it again without asking the user.")
    };
    if !url.starts_with("https://")
        || crate::virtual_browser::cdp::validate_navigation_url(url).is_err()
    {
        return Err(failed());
    }
    let response = crate::http_client::https_no_redirect()
        .get(url)
        .timeout(FETCH)
        .send()
        .await
        .map_err(|_| failed())?;
    if !response.status().is_success() {
        return Err(failed());
    }
    match connectors::capped(response, PICTURE_BYTES).await {
        Ok((bytes, false)) => Ok(bytes),
        Ok((_, true)) => Err(format!("The picture from {name} is too large")),
        Err(_) => Err(failed()),
    }
}

/// The first picture model an added address lists.
async fn custom_model(vendor: &Vendor) -> Option<String> {
    let root = crate::api_bridge::openai_base_url(&vendor.base_url);
    let mut send = client(&vendor.base_url)
        .get(format!("{root}/models"))
        .timeout(Duration::from_secs(10));
    if !vendor.key.is_empty() {
        send = send.bearer_auth(&vendor.key);
    }
    let response = send.send().await.ok()?;
    let (bytes, _) = connectors::capped(response, 4 * 1024 * 1024).await.ok()?;
    let list: Value = serde_json::from_slice(&bytes).ok()?;
    list["data"]
        .as_array()?
        .iter()
        .filter_map(|model| model["id"].as_str())
        .find(|id| draws(id))
        .map(str::to_owned)
}

/// Known limit: told by name, since these lists say nothing about what a model makes.
fn draws(id: &str) -> bool {
    let id = id.to_lowercase();
    [
        "image",
        "seedream",
        "nano-banana",
        "dall-e",
        "flux",
        "cogview",
        "imagen",
    ]
    .iter()
    .any(|word| id.contains(word))
        && !["edit", "video", "vision", "embed"]
            .iter()
            .any(|word| id.contains(word))
}

#[cfg(test)]
mod tests;
