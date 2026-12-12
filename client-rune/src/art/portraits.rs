//! AI-generated chibi mascot portraits inspired by community AI model personifications.
use rune::{El, Pixels, el};
use std::sync::OnceLock;

pub(crate) const CHOICES: &[(&str, &str)] = &[
    ("deepseek", "蓝色大肥鱼"),
    ("claude", "Claude 大小姐"),
    ("gpt", "GPT 小龙娘"),
    ("gemini", "Gemini"),
    ("glm", "GLM"),
    ("kimi", "Kimi"),
    ("qwen", "千问"),
    ("grok", "Grok"),
    ("minimax", "MiniMax"),
    ("doubao", "豆包"),
];

// Each portrait is pre-cropped to 144 px so the app never decodes or downscales a full sheet at startup.
fn art(id: &str) -> Option<image::RgbaImage> {
    let png: &[u8] = match id {
        "deepseek" => include_bytes!("../../assets/ai-portraits/deepseek.png"),
        "claude" => include_bytes!("../../assets/ai-portraits/claude.png"),
        "gpt" => include_bytes!("../../assets/ai-portraits/gpt.png"),
        "gemini" => include_bytes!("../../assets/ai-portraits/gemini.png"),
        "glm" => include_bytes!("../../assets/ai-portraits/glm.png"),
        "kimi" => include_bytes!("../../assets/ai-portraits/kimi.png"),
        "qwen" => include_bytes!("../../assets/ai-portraits/qwen.png"),
        "grok" => include_bytes!("../../assets/ai-portraits/grok.png"),
        "minimax" => include_bytes!("../../assets/ai-portraits/minimax.png"),
        "doubao" => include_bytes!("../../assets/ai-portraits/doubao.png"),
        _ => return None,
    };
    let art = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    Some(art.into_rgba8())
}

pub(crate) fn selection(material: &str) -> Option<(&str, bool)> {
    let suffix = material.strip_prefix("portrait-")?;
    let auto = suffix.strip_prefix("auto-");
    let id = auto.unwrap_or(suffix);
    CHOICES
        .iter()
        .any(|&(known, _)| known == id)
        .then_some((id, auto.is_some()))
}

fn portrait_pixels_from(
    slots: &[OnceLock<Option<Pixels>>; CHOICES.len()],
    index: usize,
) -> Option<&Pixels> {
    slots[index]
        .get_or_init(|| {
            let art = art(CHOICES[index].0)?;
            let pixels = Pixels::new();
            pixels.set(art.width(), art.height(), art.into_raw());
            Some(pixels)
        })
        .as_ref()
}

pub(crate) fn portrait(id: &str, size: f32) -> Option<El> {
    static PORTRAITS: [OnceLock<Option<Pixels>>; CHOICES.len()] =
        [const { OnceLock::new() }; CHOICES.len()];
    let index = CHOICES.iter().position(|&(known, _)| known == id)?;
    let pixels = portrait_pixels_from(&PORTRAITS, index)?;
    Some(
        el().key(format!("ai-portrait-{id}"))
            .size(size, size)
            .pixels_fit(pixels, rune::SurfaceFit::Fit)
            .a11y_hidden(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_has_its_144_px_picture() {
        for &(id, _) in CHOICES {
            let art = art(id).unwrap();
            assert_eq!(art.width().max(art.height()), 144, "{id}");
        }
    }

    #[test]
    fn portrait_decodes_only_the_requested_slot() {
        let slots: [OnceLock<Option<Pixels>>; CHOICES.len()] =
            [const { OnceLock::new() }; CHOICES.len()];
        assert!(portrait_pixels_from(&slots, 0).is_some());
        assert!(slots[0].get().is_some());
        for (i, slot) in slots.iter().enumerate().skip(1) {
            assert!(slot.get().is_none(), "slot {i} decoded eagerly");
        }
    }
}
