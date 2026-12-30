//! The native image preview keeps its selection in image coordinates.
use super::*;
use crate::{attachments::MAX_FILE_BYTES, desktop::downloads, model::AttachmentScope};
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader};
use rune::{Cursor, Drag, Phase, Pixels, SurfaceFit};
use std::{
    io::Cursor as Bytes,
    sync::{Arc, mpsc},
    time::Duration,
};

const IMAGE_PIXELS: u64 = 24_000_000;
const PREVIEW_SIDE: u32 = 1600;
/// A picture this many times as tall as wide, as a long screenshot is, fills the width and scrolls.
const TALL: u32 = 3;
/// The tallest texture every graphics card takes.
const TALL_SIDE: u32 = 8192;
/// A small picture is not blown up past this on its longer side.
const SMALL_SIDE: f32 = 240.0;
const INTERVAL: Duration = Duration::from_millis(40);
const READ_ERROR: &str = "读不了这张图片";
const CROP_ERROR: &str = "无法准备图片选区。";

type ResultRx<T> = mpsc::Receiver<Result<T, String>>;

struct Image {
    bytes: Arc<[u8]>,
    pixels: Pixels,
}

#[derive(Clone, Copy)]
struct Selection {
    anchor: [f32; 2],
    corner: [f32; 2],
}

impl Selection {
    fn bounds(self) -> [f32; 4] {
        let [x, y] = self.anchor;
        let [r, b] = self.corner;
        [x.min(r), y.min(b), x.max(r), y.max(b)]
    }

    fn has_area(self) -> bool {
        let [x, y, r, b] = self.bounds();
        r > x && b > y
    }
}

pub(crate) struct Preview {
    session: Option<u32>,
    scope: Option<AttachmentScope>,
    name: String,
    reading: Option<ResultRx<Image>>,
    image: Option<Image>,
    viewport: [f32; 2],
    selecting: bool,
    drawing: Option<Selection>,
    selection: Option<Selection>,
    preparing: Option<ResultRx<Vec<u8>>>,
}

fn source(request: &Request) -> Option<(&str, Result<String, String>)> {
    let (name, path) = match request {
        Request::File { bot, id, name } => (name, downloads::attachment_route(bot, id)),
        Request::WorkspaceFile { bot, path, name } => (name, downloads::workspace_route(bot, path)),
        Request::SpaceFile { path, name } => (name, Ok(crate::view::space::file_route(path))),
        Request::Receipt { route, name } | Request::CompanyFile { route, name } => {
            (name, Ok(route.clone()))
        }
        Request::Page(_) | Request::CodePreview { .. } => return None,
    };
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp").then_some((name, path))
}

fn read_image(bytes: &[u8]) -> Result<DynamicImage, ()> {
    let mut reader = ImageReader::new(Bytes::new(bytes))
        .with_guessed_format()
        .map_err(|_| ())?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return Err(());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(IMAGE_PIXELS * 8);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| ())?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > IMAGE_PIXELS {
        return Err(());
    }
    let orientation = decoder.orientation().map_err(|_| ())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| ())?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn preview(bytes: Vec<u8>) -> Result<Image, String> {
    let image = read_image(&bytes).map_err(|_| READ_ERROR.to_owned())?;
    let tallest = if tall([image.width(), image.height()]) {
        TALL_SIDE
    } else {
        PREVIEW_SIDE
    };
    let image = if image.width() > PREVIEW_SIDE || image.height() > tallest {
        image.resize(PREVIEW_SIDE, tallest, image::imageops::FilterType::Triangle)
    } else {
        image
    }
    .into_rgba8();
    let pixels = Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    Ok(Image {
        bytes: bytes.into(),
        pixels,
    })
}

fn current_session(s: &State) -> Option<u32> {
    s.backend_session.or(s.fixture.then_some(0))
}

pub(super) fn current(s: &State) -> Option<&Preview> {
    s.content.as_ref()?;
    s.image_region
        .as_ref()
        .filter(|p| p.session == current_session(s) && p.scope == s.attachment_scope())
}

pub(super) fn open(s: &State, request: &Request) -> Option<Preview> {
    let (name, path) = source(request)?;
    let (send, receive) = mpsc::sync_channel(1);
    let api = downloads::current_api();
    let started = std::thread::Builder::new()
        .name("rune-image-region-read".into())
        .spawn(move || {
            let result = path
                .and_then(|path| {
                    api.ok_or_else(|| READ_ERROR.to_owned())?
                        .bytes_limited(&path, MAX_FILE_BYTES)
                })
                .map_err(|_| READ_ERROR.to_owned())
                .and_then(preview);
            let _ = send.send(result);
        })
        .is_ok();
    Some(Preview {
        session: current_session(s),
        scope: s.attachment_scope(),
        name: downloads::filename(name),
        reading: started.then_some(receive),
        image: None,
        viewport: [0.0; 2],
        selecting: false,
        drawing: None,
        selection: None,
        preparing: None,
    })
}

fn tall([w, h]: [u32; 2]) -> bool {
    h > w.saturating_mul(TALL)
}

fn fit([w, h]: [u32; 2], [vw, vh]: [f32; 2]) -> [f32; 4] {
    let scale = (vw / w as f32).min(vh / h as f32);
    let (w, h) = (w as f32 * scale, h as f32 * scale);
    [(vw - w) * 0.5, (vh - h) * 0.5, w, h]
}

fn image_bounds(image: &Image, viewport: [f32; 2]) -> [f32; 4] {
    let (width, height) = image.pixels.size();
    fit([width, height], viewport)
}

fn point(rect: [f32; 4], x: f32, y: f32) -> [f32; 2] {
    [(x - rect[0]) / rect[2], (y - rect[1]) / rect[3]]
}

fn drag(s: &mut State, event: &mut Drag, tx: &mut rune::Tx) {
    let Some(preview) = s
        .image_region
        .as_mut()
        .filter(|p| p.selecting && p.preparing.is_none())
    else {
        return;
    };
    let Some(image) = &preview.image else {
        return;
    };
    if event.w <= 0.0 || event.h <= 0.0 {
        return;
    }
    let bounds = image_bounds(image, [event.w, event.h]);
    let position = point(bounds, event.x, event.y);
    if !position.iter().all(|p| p.is_finite()) {
        return;
    }
    let clamped = position.map(|p| p.clamp(0.0, 1.0));
    match event.phase {
        Phase::Down if position == clamped => {
            preview.drawing = Some(Selection {
                anchor: clamped,
                corner: clamped,
            });
        }
        Phase::Move => {
            if let Some(dragging) = &mut preview.drawing {
                dragging.corner = clamped;
            }
        }
        Phase::Up => {
            if let Some(mut drawing) = preview.drawing.take().filter(|_| !event.cancelled()) {
                drawing.corner = clamped;
                if drawing.has_area() {
                    preview.selection = Some(drawing);
                }
            }
        }
        _ => {}
    }
    s.content_status = None;
    tx.instant();
}

/// A preview-only record (`Request::CompanyFile`) is only looked at: no part of it goes
/// into a chat, so Select area and Ask Bot are not offered for it.
fn askable(s: &State) -> bool {
    !matches!(s.content, Some(Request::CompanyFile { .. }))
}

fn can_select(s: &State, p: &Preview) -> bool {
    askable(s)
        && s.ready
        && !s.busy
        && s.attachments_ready()
        && p.scope.is_some()
        && p.scope == s.attachment_scope()
        && p.image.is_some()
        && p.drawing.is_none()
        && p.preparing.is_none()
}

pub(super) fn select_button(s: &State, k: &Kit) -> Option<El> {
    let p = current(s).filter(|_| askable(s))?;
    p.image.as_ref()?;
    p.scope.as_ref()?;
    let label = tr(if p.selecting {
        "取消圈选"
    } else {
        "圈选区域"
    });
    let look = if p.selecting {
        crate::view::icon_key::Look::secondary()
    } else {
        crate::view::icon_key::Look::default()
    }
    .disabled(!can_select(s, p));
    Some(
        crate::view::icon_key::icon_key(
            "image-region-select",
            label,
            &crate::view::icons::SQUARE,
            28.0,
            k,
            look,
            |s| {
                if let Some(p) = &mut s.image_region {
                    p.selecting = !p.selecting;
                    p.drawing = None;
                    p.selection = None;
                    s.content_status = None;
                }
            },
        )
        .expanded(p.selecting),
    )
}

fn crop(bytes: &[u8], selection: Selection) -> Result<Vec<u8>, String> {
    let image = read_image(bytes).map_err(|_| CROP_ERROR.to_owned())?;
    let [x, y, r, b] = selection.bounds();
    let (w, h) = image.dimensions();
    let left = (x * w as f32).floor() as u32;
    let top = (y * h as f32).floor() as u32;
    let right = ((r * w as f32).ceil() as u32).min(w);
    let bottom = ((b * h as f32).ceil() as u32).min(h);
    if !selection.has_area() || left >= right || top >= bottom {
        return Err(CROP_ERROR.to_owned());
    }
    let mut encoded = Bytes::new(Vec::new());
    image
        .crop_imm(left, top, right - left, bottom - top)
        .write_to(&mut encoded, ImageFormat::Png)
        .map_err(|_| CROP_ERROR.to_owned())?;
    Ok(encoded.into_inner())
}

fn ask(s: &mut State) {
    let Some(p) = current(s).filter(|p| can_select(s, p)) else {
        return;
    };
    let (Some(selection), Some(image)) = (p.selection, p.image.as_ref()) else {
        return;
    };
    let bytes = image.bytes.clone();
    let (send, receive) = mpsc::sync_channel(1);
    let started = std::thread::Builder::new()
        .name("rune-image-region-crop".into())
        .spawn(move || {
            let _ = send.send(crop(&bytes, selection));
        })
        .is_ok();
    if started {
        s.image_region.as_mut().unwrap().preparing = Some(receive);
    } else {
        s.content_status = Some(tr(CROP_ERROR));
    }
}

fn cropped_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let end = stem
        .char_indices()
        .find_map(|(at, _)| (at >= 180).then_some(at))
        .unwrap_or(stem.len());
    format!("{}-region.png", &stem[..end])
}

fn attach(s: &mut State, bytes: Vec<u8>) -> bool {
    let Some(p) = current(s).filter(|_| askable(s)) else {
        return false;
    };
    let (Some(scope), Some(image)) = (p.scope.clone(), &p.image) else {
        return false;
    };
    let name = p.name.clone();
    let cropped = cropped_name(&name);
    let already_attached = matches!(
        s.content.as_ref(),
        Some(Request::File { bot, id, .. }) if *bot == scope.bot
            && s.selected_attachments().iter().any(|file| file["id"] == *id)
    );
    let mut files = Vec::with_capacity(2);
    if !already_attached {
        files.push((name.clone(), image.bytes.to_vec()));
    }
    files.push((cropped.clone(), bytes));
    if !s.queue_image_region(scope, files) {
        return false;
    }
    let words =
        genmubot_client_core::i18n::t("截图 {0} 的圈选区域见附件 {1}。", &[&name, &cropped]);
    let cursor = (s.composer.anchor, s.composer.focus);
    let composition = s
        .composer
        .preedit()
        .map(|(text, sel)| (text.to_owned(), sel, s.composer.preedit_clauses()));
    if composition.is_some() {
        s.composer.cancel_composition();
    }
    let end = s.composer.text.len();
    s.composer.anchor = end;
    s.composer.focus = end;
    let prefix = if end == 0 { "" } else { "\n\n" };
    s.composer.insert(&format!("{prefix}{words}"));
    s.composer_edited();
    if let Some((text, sel, clauses)) = composition {
        (s.composer.anchor, s.composer.focus) = cursor;
        s.composer.ime(&rune::Ime::Preedit(text, sel, clauses));
    }
    super::close(s);
    s.panel = None;
    s.composer.focused = true;
    true
}

fn take_result<T>(slot: &mut Option<ResultRx<T>>, error: &str) -> Option<Result<T, String>> {
    let result = match slot.as_ref()?.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => return None,
        Err(mpsc::TryRecvError::Disconnected) => Err(error.to_owned()),
    };
    *slot = None;
    Some(result)
}

pub(crate) fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    if s.image_region.is_none() {
        return false;
    }
    if !crate::view::context_menu::shows(s, "content") {
        s.image_region = None;
        return true;
    }
    if current(s).is_none() {
        super::close(s);
        return true;
    }
    let p = s.image_region.as_mut().unwrap();
    if p.reading.is_some() || p.preparing.is_some() {
        tx.wake_after(INTERVAL);
    }
    if let Some(result) = take_result(&mut p.reading, READ_ERROR) {
        p.image = result.ok();
        return true;
    }
    if let Some(result) = take_result(&mut p.preparing, CROP_ERROR) {
        match result {
            Ok(bytes) => {
                if !attach(s, bytes) {
                    s.content_status = Some(s.error.take().unwrap_or_else(|| tr(CROP_ERROR)));
                }
            }
            Err(error) => s.content_status = Some(tr(&error)),
        }
        return true;
    }
    false
}

pub(super) fn panel(s: &State, k: &Kit, p: &Preview) -> El {
    let Some(image) = &p.image else {
        let status = if p.reading.is_some() {
            text(tr("正在读取…"))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_muted)
        } else {
            crate::view::notice::danger(k, tr(READ_ERROR))
        };
        return el().w_full().grow(1.0).center().px(12.0).child(status);
    };
    let (wide, high) = image.pixels.size();
    let natural = (SMALL_SIDE / wide.max(high) as f32).max(1.0);
    let scrolls = tall([wide, high]);
    let canvas = el()
        .key("image-region-canvas")
        .role("image")
        .label(p.name.clone())
        .w_full()
        .max_w(wide as f32 * natural);
    let canvas = if scrolls {
        canvas.h(p.viewport[0] * high as f32 / wide as f32)
    } else {
        canvas.h_full().max_h(high as f32 * natural)
    };
    let mut canvas = canvas
        .pixels_fit(&image.pixels, SurfaceFit::Fit)
        .on_layout_tx(|s: &mut State, rect, tx| {
            if let Some(p) = &mut s.image_region {
                let next = [rect[2], rect[3]];
                if next != p.viewport {
                    p.viewport = next;
                    tx.instant();
                    return;
                }
            }
            tx.live_only();
        });
    let selecting = p.selecting && askable(s);
    if selecting {
        canvas = canvas.cursor(Cursor::Crosshair).on_drag(drag);
        if let Some(selection) = p
            .drawing
            .or(p.selection)
            .filter(|selection| selection.has_area())
        {
            let [ox, oy, w, h] = image_bounds(image, p.viewport);
            let [x, y, r, b] = selection.bounds();
            canvas = canvas.child(
                el().key("image-region-box")
                    .absolute(ox + x * w, oy + y * h)
                    .size((r - x) * w, (b - y) * h)
                    .border(2.0, k.c.text_accent)
                    .fill(k.c.bg_accent.alpha(0.22))
                    .a11y_hidden(),
            );
        }
    }
    let frame = el().w_full().grow(1.0).min_h(0.0);
    let frame = if scrolls {
        super::super::parts::bare_scrollbar(
            k,
            frame
                .key("image-region-scroll")
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(row().w_full().justify_center().child(canvas)),
        )
    } else {
        frame.center().child(canvas)
    };
    let mut body = col().w_full().grow(1.0).min_h(0.0).child(frame);
    if selecting {
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_end()
                .flex_wrap()
                .gap(8.0)
                .px(12.0)
                .pt(8.0)
                .child(
                    crate::theme::Button::new(tr("取消"))
                        .control_size(rune_kit::ControlSize::Small)
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .disabled(p.preparing.is_some())
                        .on_press(|s| {
                            if let Some(p) = &mut s.image_region {
                                p.selecting = false;
                                p.drawing = None;
                                p.selection = None;
                                s.content_status = None;
                            }
                        })
                        .build(k)
                        .key("image-region-cancel"),
                )
                .child(
                    crate::theme::Button::new(tr("问 Bot"))
                        .control_size(rune_kit::ControlSize::Small)
                        .loading(p.preparing.is_some())
                        .disabled(p.selection.is_none() || !can_select(s, p))
                        .on_press(ask)
                        .build(k)
                        .key("image-region-ask"),
                ),
        );
    }
    body
}

/// An offline preview for the same native controls on desktop and phone layouts.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(s: &mut State) {
    crate::fixtures::models(s);
    let picture = image::RgbImage::from_fn(800, 460, |x, y| {
        image::Rgb(if y < 42 {
            [34, 40, 56]
        } else if x < 144 {
            [239, 242, 249]
        } else if (178..760).contains(&x) && (89..383).contains(&y) {
            if (575..718).contains(&x) && (286..335).contains(&y) {
                [161, 151, 219]
            } else if (203..497).contains(&x) && y % 37 < 6 {
                [169, 176, 190]
            } else {
                [251, 252, 255]
            }
        } else if (185..435).contains(&x) && (59..72).contains(&y) {
            [110, 119, 141]
        } else {
            [219, 226, 237]
        })
    });
    let mut original = Bytes::new(Vec::new());
    picture.write_to(&mut original, ImageFormat::Png).unwrap();
    let id = "fixture-image";
    let name = crate::fixtures::loc(s, "截图.png", "screenshot.png", "スクリーンショット.png");
    let bot = s.selected.as_deref().unwrap_or("fixture-main");
    s.content = Some(Request::File {
        bot: bot.to_owned(),
        id: id.into(),
        name: name.into(),
    });
    s.panel = Some("content".into());
    s.image_region = Some(Preview {
        scope: s.attachment_scope(),
        session: current_session(s),
        name: name.into(),
        reading: None,
        image: Some(preview(original.into_inner()).unwrap()),
        viewport: [0.0; 2],
        selecting: true,
        drawing: None,
        selection: Some(Selection {
            anchor: [0.70, 0.59],
            corner: [0.92, 0.77],
        }),
        preparing: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_read_failure_alerts_once() {
        let mut s = State::default();
        scene(&mut s);
        let p = s.image_region.as_mut().unwrap();
        p.image = None;
        let (_send, receive) = mpsc::sync_channel(1);
        p.reading = Some(receive);
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                panel(
                    s,
                    &crate::theme::kit(false),
                    s.image_region.as_ref().unwrap(),
                )
            },
            (375.0, 520.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(!rt.elements().iter().any(|e| e.role == "alert"));
        rt.update(|s, _| s.image_region.as_mut().unwrap().reading = None);
        rt.frame(0.0);
        assert_eq!(
            rt.elements().iter().filter(|e| e.role == "alert").count(),
            1
        );
    }

    #[test]
    fn image_region_crops_the_pixels_inside_the_letterboxed_area() {
        let mut source = Bytes::new(Vec::new());
        image::RgbImage::from_fn(8, 4, |x, y| image::Rgb([x as u8, y as u8, 0]))
            .write_to(&mut source, ImageFormat::Png)
            .unwrap();
        let original = source.into_inner();
        let view = fit([8, 4], [160.0, 160.0]);
        assert_eq!(view, [0.0, 40.0, 160.0, 80.0]);
        assert!(point(view, 80.0, 20.0)[1] < 0.0);
        let region = Selection {
            anchor: point(view, 120.0, 100.0),
            corner: point(view, 40.0, 60.0),
        };
        let actual = read_image(&crop(&original, region).unwrap())
            .unwrap()
            .into_rgb8();
        assert_eq!(actual.dimensions(), (4, 2));
        assert_eq!(*actual.get_pixel(0, 0), image::Rgb([2, 1, 0]));
        assert_eq!(*actual.get_pixel(3, 1), image::Rgb([5, 2, 0]));
    }

    #[test]
    fn image_region_uses_mouse_and_touch_on_a_narrow_screen() {
        let mut s = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        scene(&mut s);
        s.image_region.as_mut().unwrap().selection = None;
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (375.0, 812.0),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        let [x, y, w, h] = rt.presented("image-region-canvas").unwrap().0;
        let image = rt
            .state
            .image_region
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap();
        let [left, top, wide, high] = image_bounds(image, [w, h]);
        let at = |fx: f32, fy: f32| (x + left + wide * fx, y + top + high * fy);
        let (a, b) = at(0.75, 0.60);
        let (c, d) = at(0.25, 0.20);
        for touch in [false, true] {
            rt.state.image_region.as_mut().unwrap().selection = None;
            if touch {
                use rune::TouchPhase::*;
                rt.touch(1, Started, a, b, 0.0);
                rt.touch(1, Moved, c, d, 0.02);
                rt.touch(1, Ended, c, d, 0.04);
            } else {
                rt.pointer_move(a, b);
                rt.pointer_down(a, b);
                rt.pointer_move(c, d);
                rt.pointer_up(c, d);
            }
            rt.frame(0.0);
            let p = rt.state.image_region.as_ref().unwrap();
            let points = p
                .selection
                .expect("the drag over the picture selects an area")
                .bounds();
            for (value, expected) in points.into_iter().zip([0.25, 0.20, 0.75, 0.60]) {
                assert!((value - expected).abs() < 0.02, "{points:?}");
            }
            assert!(rt.find("image-region-ask").is_some());
        }
    }

    #[test]
    fn a_small_picture_keeps_its_size_and_a_long_one_fills_the_width_and_scrolls() {
        let shown = |wide: u32, high: u32| {
            let mut s = State {
                fixture: true,
                ready: true,
                ..State::default()
            };
            scene(&mut s);
            let mut source = Bytes::new(Vec::new());
            image::RgbImage::new(wide, high)
                .write_to(&mut source, ImageFormat::Png)
                .unwrap();
            s.image_region.as_mut().unwrap().image = Some(preview(source.into_inner()).unwrap());
            let mut rt = rune::Runtime::new(
                s,
                crate::view::view,
                (1180.0, 800.0),
                rune::Env::new(false, 1.0),
            );
            for _ in 0..4 {
                rt.frame(0.0);
            }
            rt.settle_all();
            rt.frame(0.0);
            let canvas = rt.presented("image-region-canvas").unwrap().0;
            let scrolls = rt.find("image-region-scroll").is_some();
            let p = rt.state.image_region.as_ref().unwrap();
            let [_, _, w, h] = image_bounds(p.image.as_ref().unwrap(), [canvas[2], canvas[3]]);
            (w, h, canvas, scrolls)
        };
        let (w, h, _, scrolls) = shown(48, 24);
        assert_eq!((w.round(), h.round(), scrolls), (240.0, 120.0, false));
        let (w, h, _, scrolls) = shown(320, 200);
        assert_eq!((w.round(), h.round(), scrolls), (320.0, 200.0, false));
        // A phone's long screenshot is read by its width, not shrunk into a thin strip.
        let (w, h, canvas, scrolls) = shown(300, 3000);
        assert!(scrolls, "{canvas:?}");
        assert!(w > 250.0 && (h / w - 10.0).abs() < 0.1, "{canvas:?}");
    }

    #[test]
    fn an_identity_paper_is_only_looked_at_never_sent_to_a_bot() {
        let mut s = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        scene(&mut s);
        s.content = Some(Request::CompanyFile {
            route: "/records/item/front".into(),
            name: "record.png".into(),
        });
        let p = s.image_region.as_ref().unwrap();
        let cropped = crop(&p.image.as_ref().unwrap().bytes, p.selection.unwrap()).unwrap();
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        // The picture shows; nothing offers to select, ask, or download it.
        assert!(rt.find("image-region-canvas").is_some());
        for key in [
            "image-region-select",
            "image-region-ask",
            "content-download",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        // Nor does a crop that was already on its way reach the draft.
        assert!(!attach(&mut rt.state, cropped));
        assert!(rt.state.pending_uploads().is_empty());
        assert!(rt.state.actions.is_empty());
    }

    #[test]
    fn image_region_adds_two_attachments_and_keeps_the_draft_without_sending() {
        let mut s = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        scene(&mut s);
        s.composer = rune::TextEdit::new("把这个按钮缩小。");
        let p = s.image_region.as_ref().unwrap();
        let original = p.image.as_ref().unwrap().bytes.clone();
        let cropped = crop(&original, p.selection.unwrap()).unwrap();
        let scope = p.scope.clone().unwrap();
        s.selected = Some("other-bot".into());
        assert!(!attach(&mut s, cropped.clone()));
        assert!(s.pending_uploads().is_empty());
        s.selected = Some(scope.bot.clone());

        assert!(attach(&mut s, cropped.clone()));
        assert!(s.content.is_none());
        assert!(s.panel.is_none());
        assert!(s.composer.text.starts_with("把这个按钮缩小。\n\n"));
        assert!(s.composer.text.contains("截图-region.png"));
        assert!(s.composer.focused);
        assert_eq!(s.pending_uploads().len(), 2);
        assert!(matches!(&s.actions[..], [
            Action::UploadBytes { scope: first_scope, name: first_name, bytes: first, .. },
            Action::UploadBytes { scope: second_scope, name: second_name, bytes: second, .. }
        ] if *first_scope == scope && *second_scope == scope &&
            first_name == "截图.png" && second_name == "截图-region.png" &&
            first.as_slice() == &*original && *second == cropped));
    }

    #[test]
    fn image_region_reuses_the_original_when_it_is_in_the_current_draft() {
        let mut s = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        scene(&mut s);
        s.draft_attachments.insert(
            s.draft_key(),
            vec![
                serde_json::json!({ "id": "fixture-image" });
                crate::attachments::MAX_DRAFT_FILES - 1
            ],
        );
        let p = s.image_region.as_ref().unwrap();
        let original = p.image.as_ref().unwrap().bytes.clone();
        let cropped = crop(&original, p.selection.unwrap()).unwrap();

        assert!(attach(&mut s, cropped.clone()));
        assert_eq!(s.pending_uploads().len(), 1);
        assert!(matches!(&s.actions[..], [
            Action::UploadBytes { name, bytes, .. }
        ] if name == "截图-region.png" && *bytes == cropped));
    }

    #[test]
    fn image_region_rejects_the_whole_pair_if_only_one_attachment_fits() {
        let mut s = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        scene(&mut s);
        s.draft_attachments.insert(
            s.draft_key(),
            vec![serde_json::json!({ "id": "example" }); crate::attachments::MAX_DRAFT_FILES - 1],
        );
        assert!(!attach(&mut s, vec![1, 2, 3]));
        assert!(s.content.is_some());
        assert!(s.pending_uploads().is_empty());
        assert!(s.actions.is_empty());
    }
}
