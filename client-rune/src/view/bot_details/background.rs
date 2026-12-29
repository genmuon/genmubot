//! One server-owned background per Bot. Reads are scoped to the current selected workspace.
use super::{BotAction, El, Kit, State, Tx, el, locked, queue, row, tr};
use crate::bot_operations::{BACKGROUND_LIMIT, background_format};
use genmubot_client_core::Api;
use rune::{Pixels, SurfaceFit};
use serde_json::Value;
use std::{io::Cursor, path::PathBuf};

const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    bot: String,
    version: String,
}

impl Key {
    fn from_bot(bot: &Value) -> Option<Self> {
        let version = bot["background"].as_str()?;
        if version.len() != 16 || !version.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            bot: bot["id"].as_str()?.into(),
            version: version.into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Read {
    pub session: u32,
    key: Key,
    sequence: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: Vec<(Key, Result<Pixels, String>)>,
    reading: Option<Read>,
    sequence: u64,
    epoch: u64,
}

impl Cache {
    pub(super) fn reset(&mut self) {
        self.entries.clear();
        self.reading = None;
        self.epoch = self.epoch.wrapping_add(1);
    }
}

fn find<'a>(s: &'a State, id: Option<&str>) -> Option<&'a Value> {
    let id = id?;
    s.bots.iter().find(|bot| bot["id"] == id)
}

fn targets(s: &State) -> [Option<Key>; 2] {
    let selected = (s.glass_mode != "solid")
        .then(|| find(s, s.selected.as_deref()))
        .flatten()
        .and_then(Key::from_bot);
    let details = (s.panel.as_deref() == Some("bot-settings"))
        .then(|| find(s, s.bot_details.bot.as_deref()))
        .flatten()
        .filter(|bot| super::showing_profile(s, bot))
        .and_then(Key::from_bot);
    [selected, details]
}

pub(crate) fn next_read(s: &mut State) -> Option<Read> {
    let session = s.backend_session.filter(|_| s.ready)?;
    let targets = targets(s);
    let cache = &mut s.bot_details.backgrounds;
    cache
        .entries
        .retain(|(key, _)| targets.iter().flatten().any(|current| current == key));
    if cache.reading.is_some() {
        return None;
    }
    let key = targets
        .into_iter()
        .flatten()
        .find(|key| !cache.entries.iter().any(|(done, _)| done == key))?;
    cache.sequence = cache.sequence.wrapping_add(1);
    let read = Read {
        session,
        key,
        sequence: cache.sequence,
    };
    cache.reading = Some(read.clone());
    Some(read)
}

pub(crate) fn receive(s: &mut State, read: Read, result: Result<Pixels, String>) -> bool {
    let visible = targets(s)
        .into_iter()
        .flatten()
        .any(|target| target == read.key);
    let cache = &mut s.bot_details.backgrounds;
    if cache.reading.as_ref() != Some(&read) {
        return false;
    }
    cache.reading = None;
    if visible && s.backend_session == Some(read.session) {
        cache.entries.push((read.key, result));
        true
    } else {
        false
    }
}

pub(crate) fn fetch(api: &Api, read: &Read) -> Result<Pixels, String> {
    if api.session() != Some(read.session) || !api.is_current() {
        return Err(tr("后台已重新连接。"));
    }
    let bytes = api.bytes_limited(
        &format!(
            "/bots/{}/background?v={}",
            crate::composition::encode(&read.key.bot),
            read.key.version
        ),
        BACKGROUND_LIMIT,
    )?;
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Pixels, String> {
    use image::ImageDecoder;
    let invalid = || tr("读不了这张图片");
    let format = background_format(bytes).ok_or_else(invalid)?;
    let mut decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .map_err(|_| invalid())?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 40_000_000 {
        return Err(invalid());
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
    decoded.apply_orientation(orientation);
    let image = if w.max(h) > 2560 {
        decoded.resize(2560, 2560, image::imageops::FilterType::Triangle)
    } else {
        decoded
    }
    .into_rgba8();
    let pixels = Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    Ok(pixels)
}

fn image<'a>(s: &'a State, key: &Key) -> Option<&'a Result<Pixels, String>> {
    s.bot_details
        .backgrounds
        .entries
        .iter()
        .find(|(item, _)| item == key)
        .map(|(_, image)| image)
}

/// The open Bot has a background that has not been read yet (or failed) this session.
pub(crate) fn pending(s: &State) -> bool {
    let [selected, _] = targets(s);
    selected.is_some_and(|key| image(s, &key).is_none())
}

pub(crate) fn selected(s: &State) -> Option<&Pixels> {
    let key = find(s, s.selected.as_deref()).and_then(Key::from_bot)?;
    image(s, &key)?.as_ref().ok()
}

fn preview_thumb(pixels: &Pixels, h: f32) -> El {
    el().key("bot-background-preview")
        .size(42.0, h)
        .radius(crate::theme::radius::SM)
        .pixels_fit(pixels, SurfaceFit::Fill)
        .a11y_hidden()
}

fn choose_label(has_key: bool) -> String {
    tr(if has_key {
        "更换图片"
    } else {
        "选择图片"
    })
}

fn clear_bg(s: &mut State, bot: &str) {
    if s.file_picker.is_some() {
        return;
    }
    queue(
        s,
        BotAction::SetBackground {
            bot: bot.to_owned(),
            file: None,
        },
    );
}

fn with_notes(
    s: &State,
    k: &Kit,
    shown: Option<&Result<Pixels, String>>,
    line: El,
    pad: bool,
) -> El {
    let why = if crate::theme::system_opaque(s) {
        Some("受系统的对比度或透明度设置影响，不显示玻璃和聊天背景")
    } else if s.glass_mode == "solid" {
        Some("纯色质感下不显示聊天背景，可在外观设置中切换为流光或软陶")
    } else {
        None
    };
    let hidden_note = why.filter(|_| shown.is_some_and(Result::is_ok)).map(|why| {
        let note = super::muted(tr(why), k).wrap_anywhere();
        if pad { note.px(10.0).pb(6.0) } else { note }
    });
    let error_note = shown.and_then(|res| res.as_ref().err()).map(|error| {
        let err = super::super::field::field_error(k, error);
        if pad { err.px(10.0) } else { err }
    });
    if hidden_note.is_some() || error_note.is_some() {
        rune::col()
            .w_full()
            .gap(4.0)
            .child(line)
            .children(hidden_note)
            .children(error_note)
    } else {
        line
    }
}

pub(super) fn profile(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let key = Key::from_bot(bot);
    let shown = key.as_ref().and_then(|key| image(s, key));
    let disabled = locked(s) || s.file_picker.is_some();
    let mut line = row().w_full().gap(8.0).center_y().flex_wrap();
    if let Some(Ok(pixels)) = shown {
        line = line.child(preview_thumb(pixels, 30.0));
    }
    line = line.child(
        rune::text(tr("聊天背景"))
            .font(crate::theme::font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .min_w(0.0)
            .grow(1.0)
            .max_lines(1)
            .truncate(),
    );
    if key.is_some() {
        let target = id.clone();
        line = line.child(
            crate::theme::Button::new(tr("移除"))
                .variant(rune_kit::ButtonVariant::GhostMuted)
                .compact()
                .disabled(disabled)
                .on_press(move |s: &mut State| clear_bg(s, &target))
                .build_wrapped(k)
                .key("bot-background-clear"),
        );
    }
    line = line.child(
        crate::theme::Button::new(choose_label(key.is_some()))
            .compact()
            .disabled(disabled)
            .on_press_tx(move |s: &mut State, tx| pick(s, tx, id.clone()))
            .build(k)
            .key("bot-background-choose"),
    );
    with_notes(s, k, shown, line, false)
}

fn chosen(s: &mut State, bot: String, session: u32, epoch: u64, file: PathBuf) {
    if s.backend_session.or(s.fixture.then_some(0)) == Some(session)
        && s.bot_details.backgrounds.epoch == epoch
        && super::showing(s)
        && s.bot_details.bot.as_deref() == Some(bot.as_str())
    {
        queue(
            s,
            BotAction::SetBackground {
                bot,
                file: Some(file),
            },
        );
    }
}

fn pick(s: &mut State, tx: &mut Tx, bot: String) {
    if locked(s) || s.file_picker.is_some() {
        return;
    }
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    let epoch = s.bot_details.backgrounds.epoch;
    let title = tr("背景图片");
    // A phone's background comes from its photos.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (tx, title);
        return crate::view::composer_attachments::native_files(s, true, move |s, files| {
            if let Some(file) = files.into_iter().next() {
                chosen(s, bot, session, epoch, file);
            }
        });
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture {
        let future = crate::view::file_dialog(s, tx, |picker| {
            picker
                .set_title(&title)
                .add_filter(&title, EXTENSIONS)
                .pick_file()
        });
        crate::view::composer_attachments::native_picker(
            s,
            tx,
            async move { future.await.map(|file| vec![file.path().to_path_buf()]) },
            move |s, files| {
                if let Some(file) = files.into_iter().next() {
                    chosen(s, bot, session, epoch, file);
                }
            },
        );
        return;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    tx.open_file(
        rune::FileDialogOptions {
            title: title.clone(),
            ..Default::default()
        }
        .filter(title, EXTENSIONS),
        move |s: &mut State, result, _| match result {
            Ok(Some(file)) => chosen(s, bot, session, epoch, file),
            Ok(None) => {}
            Err(_) => s.error = Some(tr("无法打开文件选择器，请重试。")),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_pending_picker_blocks_removal_from_the_sidebar() {
        let mut s = State {
            ready: true,
            fixture: true,
            bots: vec![json!({"id":"a","background":"0123456789abcdef"})],
            ..State::default()
        };
        crate::view::composer_attachments::native_picker(
            &mut s,
            &mut Tx::default(),
            std::future::ready(None),
            |_, _| {},
        );
        let mut rt = rune::Runtime::new(
            s,
            |s, _| profile(s, &crate::theme::kit(false), &s.bots[0]),
            (320.0, 100.0),
            rune::Env::new(false, 1.0),
        );
        crate::view::market::tests::tap(&mut rt, "bot-background-clear");
        assert!(rt.state.actions.is_empty());
        rt.update(|s, _| s.file_picker = None);
        crate::view::market::tests::tap(&mut rt, "bot-background-clear");
        assert!(
            matches!(rt.state.actions.as_slice(), [crate::model::Action::BotOperation(BotAction::SetBackground { bot, file: None })] if bot == "a")
        );
    }

    #[test]
    fn a_picture_a_system_setting_hides_says_so_in_every_theme() {
        for mode in ["flow", "clay", "solid"] {
            let mut s = State {
                ready: true,
                backend_session: Some(7),
                selected: Some("a".into()),
                bots: vec![json!({"id":"a","background":"0123456789abcdef"})],
                ..State::default()
            };
            let read = next_read(&mut s).unwrap();
            let picture = Pixels::new();
            picture.set(1, 1, vec![0, 0, 0, 255]);
            assert!(receive(&mut s, read, Ok(picture)));
            s.glass_mode = mode.into();
            let mut rt = rune::Runtime::new(
                s,
                |s, cx| {
                    crate::theme::observe(s, cx);
                    profile(s, &crate::theme::for_state(s), &s.bots[0])
                },
                (320.0, 200.0),
                rune::Env::new(false, 1.0),
            );
            for on in [false, true, false] {
                rt.set_system_increased_contrast(on);
                rt.frame(0.0);
                let notes =
                    ["受系统的对比度或透明度设置影响", "纯色质感下不显示聊天背景"].map(|note| {
                        rt.elements()
                            .iter()
                            .any(|e| e.text.as_deref().is_some_and(|text| text.starts_with(note)))
                    });
                assert_eq!(notes, [on, mode == "solid" && !on], "{mode} {on}");
            }
        }
    }

    #[test]
    fn backgrounds_decode_each_server_format_and_reject_markup() {
        for format in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
        ] {
            let image = if format == image::ImageFormat::Jpeg {
                image::DynamicImage::ImageRgb8(image::RgbImage::new(3, 2))
            } else {
                image::DynamicImage::ImageRgba8(image::RgbaImage::new(3, 2))
            };
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            assert_eq!(decode(bytes.get_ref()).unwrap().size(), (3, 2));
        }
        assert!(decode(b"<svg onload=alert(1)>").is_err());
    }

    #[test]
    fn a_photo_taken_with_the_phone_upright_is_shown_upright() {
        // A lone Orientation entry of 6: turn the pixels a quarter to the right.
        let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut bytes = Cursor::new(Vec::new());
        let mut photo = image::codecs::jpeg::JpegEncoder::new(&mut bytes);
        image::ImageEncoder::set_exif_metadata(&mut photo, exif.to_vec()).unwrap();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(3, 2))
            .write_with_encoder(photo)
            .unwrap();
        assert_eq!(decode(bytes.get_ref()).unwrap().size(), (2, 3));
    }

    #[test]
    fn old_workspace_pixels_cannot_populate_a_new_background_cache() {
        let mut s = State {
            selected: Some("bot".into()),
            backend_session: Some(7),
            ready: true,
            bots: vec![json!({"id":"bot","background":"0123456789abcdef"})],
            ..State::default()
        };
        let old = next_read(&mut s).unwrap();
        s.bot_details.backgrounds.reset();
        let current = next_read(&mut s).unwrap();
        assert_ne!(old, current);
        assert!(!receive(&mut s, old, Ok(Pixels::new())));
        assert!(receive(&mut s, current, Ok(Pixels::new())));
        assert!(selected(&s).is_some());
        s.bots[0]["background"] = Value::Null;
        assert!(selected(&s).is_none());
    }
}
