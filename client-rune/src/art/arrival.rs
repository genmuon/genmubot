//! The one 4.2-second CatArrival scene. Original layers are rasterized once;
//! only their affine matrices and a fixed-size pixel buffer change during the walk.
use super::{color, data, frames};
use resvg::{
    tiny_skia::{self, FilterQuality, Pixmap, PixmapPaint, Transform},
    usvg,
};
use rune::Pixels;
use serde_json::Value;

pub(super) const PAD: f32 = 32.0;
pub(super) const SIDE: f32 = 120.0 + PAD * 2.0;
const DENSITY: f32 = 2.0;

pub(super) struct Painter {
    head: Pixmap,
    mask: Pixmap,
    eyes: Pixmap,
    ears: [Pixmap; 2],
    output: Pixmap,
    pub pixels: Pixels,
    angle: f32,
    seed: f64,
    last: Option<(u64, bool)>,
    #[cfg(test)]
    samples: usize,
}

fn raster(paths: &str) -> Pixmap {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\">{paths}</svg>"
    );
    let tree = usvg::Tree::from_data(svg.as_bytes(), &usvg::Options::default())
        .expect("bundled CatArrival paths");
    let mut pixels = Pixmap::new(128, 128).expect("fixed cat layer");
    resvg::render(&tree, Transform::from_scale(2.0, 2.0), &mut pixels.as_mut());
    pixels
}

impl Painter {
    pub fn new(bot: &Value, dark: bool) -> Self {
        let data = data();
        let head = &data["head"];
        let ink = color(
            bot["avatar_body"].as_str(),
            if dark { "#565867" } else { "#17171c" },
        );
        let paper = color(bot["avatar_face"].as_str(), "#fbfaf7");
        let eye = if crate::theme::parse(&paper).is_some_and(|c| c.luminance() < 0.27) {
            "#fbfaf7"
        } else {
            "#17171c"
        };
        let eyes = head["eyes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{eye}\"/>",
                    e["cx"], e["cy"], e["rx"], e["ry"]
                )
            })
            .collect::<String>();
        let ears = std::array::from_fn(|side| {
            let paths = data["gear"]["shape_13"]
                .as_array()
                .unwrap()
                .iter()
                .map(|layer| {
                    let (left, right) = layer["d"]
                        .as_str()
                        .unwrap()
                        .split_once("ZM")
                        .expect("two original cat ears");
                    let path = if side == 0 {
                        format!("{left}Z")
                    } else {
                        format!("M{right}")
                    };
                    format!(
                        "<path d=\"{path}\" fill=\"{}\"/>",
                        layer["fill"]
                            .as_str()
                            .unwrap()
                            .replace("var(--bf-ink)", &ink)
                    )
                })
                .collect::<String>();
            raster(&paths)
        });
        Self {
            head: raster(&format!(
                "<path d=\"{}\" fill=\"{ink}\"/>",
                head["pebble"].as_str().unwrap()
            )),
            mask: raster(&format!(
                "<path d=\"{}\" fill=\"{paper}\"/>",
                head["mask"].as_str().unwrap()
            )),
            eyes: raster(&eyes),
            ears,
            output: Pixmap::new((SIDE * DENSITY) as u32, (SIDE * DENSITY) as u32)
                .expect("fixed arrival canvas"),
            pixels: Pixels::new(),
            angle: bot["avatar_angle"]
                .as_f64()
                .filter(|v| v.is_finite())
                .unwrap_or(-20.0)
                .clamp(-45.0, 45.0) as f32,
            seed: frames::phase(bot["name"].as_str().unwrap_or("cat")),
            last: None,
            #[cfg(test)]
            samples: 0,
        }
    }

    pub fn sample(&mut self, elapsed: f64, reduced: bool) -> bool {
        let key = (
            if reduced {
                0
            } else {
                (elapsed * 60.0).floor() as u64
            },
            reduced,
        );
        if self.last == Some(key) {
            return false;
        }
        self.last = Some(key);
        let p = frames::sample(
            elapsed,
            self.seed,
            frames::Activity {
                cat: true,
                idle: true,
                blink: true,
                ..Default::default()
            },
            None,
            (None, false),
            None,
            reduced,
        );
        let (sx, sy, y, turn) = frames::arrival_bob(elapsed, reduced);
        let skew = if reduced {
            0.0
        } else if (0.2..0.9).contains(&elapsed) || (1.2..1.9).contains(&elapsed) {
            -2.0 * (sy - 1.0) / 0.1
        } else if (2.6..4.1).contains(&elapsed) {
            2.0 * (sx - 1.0) / 0.1
        } else {
            0.0
        };
        // CSS transform-origin 0 100%, then translate/scale/rotate/skewX, outside bf-lean.
        let root = Transform::from_scale(DENSITY, DENSITY)
            .pre_translate(PAD, PAD)
            .pre_translate(0.0, 120.0)
            .pre_translate(0.0, y)
            .pre_scale(sx, sy)
            .pre_rotate(turn)
            .pre_concat(Transform::from_row(
                1.0,
                0.0,
                skew.to_radians().tan(),
                1.0,
                0.0,
                0.0,
            ))
            .pre_translate(0.0, -120.0)
            .pre_scale(120.0 / 56.0, 120.0 / 56.0)
            .pre_translate(-4.0, -6.0);
        let lean = root
            .pre_translate(32.0, 40.0)
            .pre_rotate(self.angle)
            .pre_scale(
                1.0 - self.angle.abs() / 400.0,
                1.0 - self.angle.abs() / 400.0,
            )
            .pre_translate(-32.0, -40.0);
        let bob = lean
            .pre_translate(32.0, 40.0)
            .pre_translate(0.0, p.y)
            .pre_rotate(p.turn)
            .pre_scale(p.scale[0], p.scale[1])
            .pre_translate(-32.0, -40.0);
        let face = bob.pre_translate(-self.angle * 0.12, -self.angle.abs() * 0.05);
        let eyes = face
            .pre_translate(p.gaze[0], p.gaze[1])
            .pre_translate(32.0, 40.26)
            .pre_scale(p.eyes[0][0], p.eyes[0][1])
            .pre_translate(-32.0, -40.26);
        self.output.fill(tiny_skia::Color::TRANSPARENT);
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        self.output.draw_pixmap(
            0,
            0,
            self.head.as_ref(),
            &paint,
            bob.pre_scale(0.5, 0.5),
            None,
        );
        self.output.draw_pixmap(
            0,
            0,
            self.mask.as_ref(),
            &paint,
            face.pre_scale(0.5, 0.5),
            None,
        );
        self.output.draw_pixmap(
            0,
            0,
            self.eyes.as_ref(),
            &paint,
            eyes.pre_scale(0.5, 0.5),
            None,
        );
        for (side, delay) in [1.95, 2.0].into_iter().enumerate() {
            let t = elapsed - delay;
            let turn = if !reduced && (0.0..0.8).contains(&t) {
                let t = t % 0.4;
                let wave = rune::Easing::EASE_IN_OUT
                    .eval((if t < 0.2 { t / 0.2 } else { (0.4 - t) / 0.2 }) as f32);
                if side == 0 { -12.0 * wave } else { 12.0 * wave }
            } else {
                0.0
            };
            let x = if side == 0 { 20.0 } else { 44.0 };
            let ear = bob
                .pre_translate(x, 28.0)
                .pre_rotate(turn)
                .pre_translate(-x, -28.0);
            self.output.draw_pixmap(
                0,
                0,
                self.ears[side].as_ref(),
                &paint,
                ear.pre_scale(0.5, 0.5),
                None,
            );
        }
        let rgba = self
            .output
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let c = pixel.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        self.pixels
            .set(self.output.width(), self.output.height(), rgba);
        #[cfg(test)]
        {
            self.samples += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_cat_layers_are_reused_while_affine_scene_changes_and_reduce_motion_holds() {
        let mut painter = Painter::new(
            &serde_json::json!({"avatar_body":"#9b9aa1","avatar_shape":"shape_13"}),
            false,
        );
        let original = painter.ears[0].data().as_ptr();
        painter.sample(0.55, false);
        assert!(
            painter
                .output
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0)
        );
        let hopping = painter.output.data().to_vec();
        painter.sample(1.3, false);
        assert!(
            painter
                .output
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0)
        );
        painter.sample(3.35, false);
        assert!(
            painter
                .output
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0)
        );
        assert_ne!(painter.output.data(), hopping);
        assert_eq!(painter.ears[0].data().as_ptr(), original);
        painter.sample(0.55, true);
        let still = painter.output.data().to_vec();
        let count = painter.samples;
        assert!(!painter.sample(3.35, true));
        assert_eq!(painter.output.data(), still);
        assert_eq!(painter.samples, count);
        assert!(still.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
    }
}
