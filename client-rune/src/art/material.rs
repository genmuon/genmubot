//! Glass and felt. Every part of the face is a picture rendered once by
//! scripts/bot-materials, tinted here with the Bot's colours in place of its vector drawing;
//! the parts move, blink and turn exactly as the vector ones do.
use serde_json::Value;

/// Avatars render at 24–64pt; 128px square plates stay crisp at 2×–4× Retina while using 11.4×
/// less memory than the raw 432×432 source PNGs (~65 KB vs ~746 KB per plate).
pub(crate) const MAX_PLATE_SIDE: u32 = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Material {
    Glass,
    Felt,
}

impl Material {
    pub(crate) fn of(bot: &Value) -> Option<Self> {
        match bot["avatar_material"].as_str() {
            Some("glass") => Some(Self::Glass),
            Some("felt") => Some(Self::Felt),
            _ => None,
        }
    }

    /// The body and face when the Bot has chosen no colour: pink glass, the logo's grey felt.
    pub(crate) fn colors(self) -> (&'static str, &'static str) {
        match self {
            Self::Glass => ("#ff9cc0", "#fbfaf7"),
            Self::Felt => ("#4a494f", "#efe6d2"),
        }
    }

    fn sprite(self, name: &str) -> Option<&'static [u8]> {
        let list = match self {
            Self::Glass => super::sprites::GLASS,
            Self::Felt => super::sprites::FELT,
        };
        list.iter()
            .find(|(part, _)| *part == name)
            .map(|(_, bytes)| *bytes)
    }

    /// The pictures a plate is made of, bottom first, each with the colour it takes; `None`
    /// keeps the vector drawing (the smile, or a part with no picture).
    pub(crate) fn layers(
        self,
        plate: &str,
        body: &str,
        face: &str,
        eye: &str,
    ) -> Option<Vec<(String, Option<String>)>> {
        let tinted = |name: &str, color: &str| (name.to_owned(), Some(color.to_owned()));
        let layers = match plate {
            "head" | "antenna-shape_05" | "antenna-shape_10" => vec![tinted(plate, body)],
            "mask" => vec![tinted("mask", face)],
            "eye" => vec![tinted("eye", eye)],
            "shape_13-Some(0)" => vec![tinted("ear-0", body), ("ear-0-inner".into(), None)],
            "shape_13-Some(1)" => vec![tinted("ear-1", body), ("ear-1-inner".into(), None)],
            _ => vec![(format!("gear-{}", plate.strip_suffix("-None")?), None)],
        };
        layers
            .iter()
            .all(|(name, _)| self.sprite(name).is_some())
            .then_some(layers)
    }

    /// The plate's straight-alpha RGBA, every layer tinted and laid over the one before.
    pub(crate) fn picture(
        self,
        layers: &[(String, Option<String>)],
    ) -> Option<(u32, u32, Vec<u8>)> {
        let mut out: Option<image::RgbaImage> = None;
        for (name, color) in layers {
            let mut layer =
                image::load_from_memory_with_format(self.sprite(name)?, image::ImageFormat::Png)
                    .ok()?
                    .to_rgba8();
            if let Some(color) = color.as_deref().and_then(srgb) {
                self.tint(&mut layer, color);
            }
            out = Some(match out {
                None => layer,
                Some(mut below) => {
                    for (b, t) in below.pixels_mut().zip(layer.pixels()) {
                        b.0 = over(b.0, t.0);
                    }
                    below
                }
            });
        }
        let mut out = out?;
        // Square like its plate, the eye's picture centred in it, so it is drawn as is: Rune's
        // own fitting panics on a plate under a pixel, a small avatar's eye at 1.25x.
        let side = out.width().max(out.height());
        if out.width() != out.height() {
            let mut square = image::RgbaImage::new(side, side);
            let (x, y) = ((side - out.width()) / 2, (side - out.height()) / 2);
            image::imageops::overlay(&mut square, &out, x.into(), y.into());
            out = square;
        }
        if side > MAX_PLATE_SIDE {
            out = image::imageops::resize(
                &out,
                MAX_PLATE_SIDE,
                MAX_PLATE_SIDE,
                image::imageops::FilterType::Triangle,
            );
        }
        let side = out.width();
        Some((side, side, out.into_raw()))
    }

    fn tint(self, image: &mut image::RgbaImage, color: [f32; 3]) {
        for pixel in image.pixels_mut() {
            if pixel.0 == [0, 0, 0, 0] {
                continue;
            }
            let [r, g, b, a] = pixel.0.map(|v| f32::from(v) / 255.0);
            let c = [r, g, b];
            let (rgb, a): ([f32; 3], f32) = match self {
                // Rendered in light grey felt (#e4e4e4): the fibres keep their light and shade.
                Self::Felt => (std::array::from_fn(|i| c[i] / 0.894 * color[i]), a),
                // Clear glass takes the colour like stained glass, more of it showing; the shine
                // on its rim and the eyes' enamel stays white.
                Self::Glass => {
                    // Tone mapping leaves the lit enamel near 0.96 and only the true shine above it.
                    let shine = smooth(0.6, 1.0, a) * smooth(0.965, 0.99, (r + g + b) / 3.0);
                    let rgb = std::array::from_fn(|i| {
                        let stained = c[i] * color[i];
                        stained + (c[i] - stained) * shine
                    });
                    (rgb, a + (1.0 - a) * 0.45 * smooth(0.0, 0.1, a))
                }
            };
            pixel.0 =
                [rgb[0], rgb[1], rgb[2], a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
}

/// `#rrggbb` as encoded sRGB, the space the pictures are in.
fn srgb(hex: &str) -> Option<[f32; 3]> {
    let hex = hex.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?].map(|v| f32::from(v) / 255.0))
}

fn smooth(from: f32, to: f32, value: f32) -> f32 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `top` laid over `below`, both straight alpha.
fn over(below: [u8; 4], top: [u8; 4]) -> [u8; 4] {
    if top[3] == 0 {
        return below;
    }
    if top[3] == 255 || below[3] == 0 {
        return top;
    }
    let ta = f32::from(top[3]) / 255.0;
    let ba = f32::from(below[3]) / 255.0;
    let a = ta + ba * (1.0 - ta);
    if a <= 0.0 {
        return [0; 4];
    }
    let mut out = [0; 4];
    for i in 0..3 {
        let c = (f32::from(top[i]) * ta + f32::from(below[i]) * ba * (1.0 - ta)) / a;
        out[i] = c.round() as u8;
    }
    out[3] = (a * 255.0).round() as u8;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_look_has_its_pictures_in_both_materials() {
        let gear: Vec<String> = super::super::data()["gear"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|name| *name != "shape_13")
            .map(|name| format!("{name}-None"))
            .collect();
        for material in [Material::Glass, Material::Felt] {
            for plate in [
                "head",
                "mask",
                "eye",
                "antenna-shape_05",
                "antenna-shape_10",
                "shape_13-Some(0)",
                "shape_13-Some(1)",
            ]
            .into_iter()
            .chain(gear.iter().map(String::as_str))
            {
                let layers = material.layers(plate, "#2f7bf6", "#fbfaf7", "#17171c");
                let (w, h, rgba) = material.picture(&layers.expect(plate)).expect(plate);
                assert_eq!(rgba.len(), (w * h * 4) as usize, "{plate}");
                assert_eq!(w, h, "{plate} is drawn on a square plate as is");
                assert!(
                    w <= MAX_PLATE_SIDE && h <= MAX_PLATE_SIDE,
                    "{material:?} {plate} exceeded {MAX_PLATE_SIDE}px: {w}x{h}"
                );
                assert!(
                    rgba.chunks(4).any(|p| p[3] > 80),
                    "{material:?} {plate} is empty"
                );
            }
            assert!(
                material
                    .layers("smile", "#000000", "#000000", "#000000")
                    .is_none()
            );
        }
    }

    #[test]
    fn felt_takes_the_colour_and_glass_keeps_its_shine() {
        assert_eq!(
            Material::of(&json!({"avatar_material":"felt"})),
            Some(Material::Felt)
        );
        assert_eq!(Material::of(&json!({"avatar_material":"wood"})), None);
        let mut felt = image::RgbaImage::from_pixel(1, 1, image::Rgba([228, 228, 228, 255]));
        Material::Felt.tint(&mut felt, [1.0, 0.0, 0.0]);
        assert_eq!(felt.get_pixel(0, 0).0, [255, 0, 0, 255]);
        let mut shine = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        Material::Glass.tint(&mut shine, [0.0, 0.0, 1.0]);
        assert_eq!(shine.get_pixel(0, 0).0, [255, 255, 255, 255]);
        let mut clear = image::RgbaImage::from_pixel(1, 1, image::Rgba([200, 200, 200, 80]));
        Material::Glass.tint(&mut clear, [0.0, 0.0, 1.0]);
        let [r, _, b, a] = clear.get_pixel(0, 0).0;
        assert!(r == 0 && b > 150 && a > 80, "{:?}", clear.get_pixel(0, 0).0);
    }
}
