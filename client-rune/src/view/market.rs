//! Market sheet entry and shared author/member avatar helper.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use rune::SurfaceFit;
use rune_kit::Kit;
use std::io::Cursor;

pub(crate) mod sheet;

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
    let corner = if size <= 28.0 {
        crate::theme::radius::XS
    } else {
        crate::theme::radius::MD
    };
    let base = crate::theme::raise_on(
        k,
        el(),
        crate::theme::accent_wash(k, crate::theme::lifted_fill(k)),
    )
    .size(size, size)
    .radius(corner)
    .clip_rounded(corner);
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

#[cfg(test)]
pub(in crate::view) mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn avatar_bytes_rejects_untrusted_payloads_and_decodes_valid_data_urls() {
        assert!(avatar_bytes("data:image/png;base64,PHN2Zy8+").is_none());
        assert!(avatar_bytes("https://example.invalid/tracker.png").is_none());
        let mut pixels = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 1)
            .write_to(&mut pixels, image::ImageFormat::WebP)
            .unwrap();
        let encoded = STANDARD.encode(pixels.into_inner());
        assert!(avatar_bytes(&format!("data:image/webp;base64,{encoded}")).is_some());
    }

    #[test]
    fn the_market_covers_a_narrow_screen_and_returns_to_bots() {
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
        tap(&mut rt, "tab-me");
        tap(&mut rt, "settings-market");
        assert!(rt.find("market-sheet").is_some());
        assert!(rt.find("island-pane-bots").is_none());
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
