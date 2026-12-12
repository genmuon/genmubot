//! The existing BotFace.css programmes, sampled in SVG face units.
//! These are the original robot's parts and keyframes, not a second mascot drawing.
use rune::Easing;

#[derive(Clone, Copy, Debug)]
pub(super) struct Pose {
    pub gaze: [f32; 2],
    pub y: f32,
    pub scale: [f32; 2],
    pub turn: f32,
    pub sway: f32,
    pub float: f32,
    pub eyes: [[f32; 2]; 2],
    pub eyes_opacity: f32,
    pub glad: f32,
    pub glad_scale: f32,
    pub ears: [f32; 2],
    pub ear_scale: f32,
    pub zzz: bool,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            gaze: [0.0; 2],
            y: 0.0,
            scale: [1.0; 2],
            turn: 0.0,
            sway: 0.0,
            float: 0.0,
            eyes: [[1.0; 2]; 2],
            eyes_opacity: 1.0,
            glad: 0.0,
            glad_scale: 1.0,
            ears: [0.0; 2],
            ear_scale: 1.0,
            zzz: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mood {
    #[default]
    None,
    Glad,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Activity {
    pub cat: bool,
    pub busy: bool,
    pub waiting: bool,
    pub thinking: bool,
    pub reading: bool,
    pub idle: bool,
    pub blink: bool,
    /// Asleep past the plan's limit: eyes shut, z's rising (bf-cat-doze).
    pub sleeping: bool,
    pub mood: Mood,
}

/// BotFace.tsx::phase: FNV only gives each named face its stable place in the programme.
pub(super) fn phase(seed: &str) -> f64 {
    let mut hash = 2_166_136_261_u32;
    for character in seed.chars() {
        let code = character as u32;
        let first_utf16 = if code > 0xffff {
            0xd800 + ((code - 0x1_0000) >> 10)
        } else {
            code
        };
        hash = (hash ^ first_utf16).wrapping_mul(16_777_619);
    }
    f64::from(hash % 6400) / 100.0
}

fn cycle(now: f64, period: f64) -> f32 {
    (now.rem_euclid(period) / period * 100.0) as f32
}

fn keys(at: f32, frames: &[(f32, f32)], ease: Easing) -> f32 {
    let Some(pair) = frames.windows(2).find(|pair| at < pair[1].0) else {
        return frames.last().unwrap().1;
    };
    let (a, b) = (pair[0], pair[1]);
    let t = ease.eval(((at - a.0) / (b.0 - a.0)).clamp(0.0, 1.0));
    a.1 + (b.1 - a.1) * t
}

fn css(at: f32, frames: &[(f32, f32)]) -> f32 {
    keys(at, frames, Easing::cubic(0.25, 0.1, 0.25, 1.0))
}
fn smooth(at: f32, frames: &[(f32, f32)]) -> f32 {
    keys(at, frames, Easing::EASE_IN_OUT)
}
fn out(at: f32, frames: &[(f32, f32)]) -> f32 {
    keys(at, frames, Easing::cubic(0.16, 1.0, 0.3, 1.0))
}

fn hop(p: &mut Pose, at: f32) {
    p.y = out(
        at,
        &[
            (0.0, 0.0),
            (15.0, 1.3),
            (45.0, -4.0),
            (75.0, 1.5),
            (100.0, 0.0),
        ],
    );
    p.scale = [
        out(
            at,
            &[
                (0.0, 1.0),
                (15.0, 1.06),
                (45.0, 0.96),
                (75.0, 1.07),
                (100.0, 1.0),
            ],
        ),
        out(
            at,
            &[
                (0.0, 1.0),
                (15.0, 0.94),
                (45.0, 1.05),
                (75.0, 0.93),
                (100.0, 1.0),
            ],
        ),
    ];
}

fn smile(p: &mut Pose, elapsed: f64) {
    let at = (elapsed / 0.26 * 100.0).clamp(0.0, 100.0) as f32;
    p.eyes[0][1] = css(at, &[(0.0, 1.0), (36.0, 0.08), (100.0, 0.08)]);
    p.eyes[1][1] = p.eyes[0][1];
    p.eyes_opacity = css(at, &[(0.0, 1.0), (36.0, 1.0), (37.0, 0.0), (100.0, 0.0)]);
    p.glad = css(at, &[(0.0, 0.0), (36.0, 0.0), (37.0, 1.0), (100.0, 1.0)]);
    p.glad_scale = css(at, &[(0.0, 0.3), (37.0, 0.3), (100.0, 1.0)]);
}

fn blink(at: f32) -> f32 {
    css(
        at,
        &[
            (0.0, 1.0),
            (28.0, 1.0),
            (30.0, 0.08),
            (32.0, 1.0),
            (61.0, 1.0),
            (63.0, 0.08),
            (65.0, 1.0),
            (91.0, 1.0),
            (92.2, 0.08),
            (93.5, 1.0),
            (95.0, 1.0),
            (96.2, 0.08),
            (97.5, 1.0),
            (100.0, 1.0),
        ],
    )
}

// CatArrival.css, adapted from yui540/css-animations 2026-06-09/tips-1.html.
// MIT License, Copyright (c) 2026 yui540; full notice: client-rune/assets/ANIMATIONS.txt.
pub(super) fn arrival_bob(elapsed: f64, reduced: bool) -> (f32, f32, f32, f32) {
    if reduced {
        return (1.0, 1.0, 0.0, 0.0);
    }
    let (at, leaving) = if (0.2..0.9).contains(&elapsed) {
        ((elapsed - 0.2) / 0.7, false)
    } else if (1.2..1.9).contains(&elapsed) {
        ((elapsed - 1.2) / 0.7, false)
    } else if (2.6..4.1).contains(&elapsed) {
        ((elapsed - 2.6) / 1.5, true)
    } else {
        (0.0, false)
    };
    let stops = &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)];
    let q = if leaving {
        keys(
            (at * 100.0) as f32,
            stops,
            Easing::cubic(0.0, 0.0, 0.58, 1.0),
        )
    } else {
        smooth((at * 100.0) as f32, stops)
    };
    if leaving {
        (1.0 + 0.1 * q, 1.0 - 0.02 * q, 6.0 * q, -4.0 * q)
    } else {
        (1.0 - 0.05 * q, 1.0 + 0.1 * q, -12.0 * q, 3.0 * q)
    }
}

pub(super) fn sample(
    now: f64,
    seed: f64,
    activity: Activity,
    follow: Option<[f32; 2]>,
    (hover, pressed): (Option<f64>, bool),
    done: Option<f64>,
    reduced: bool,
) -> Pose {
    let mut p = Pose::default();
    let t = now + seed;
    let at = cycle(t, 64.0);
    if !reduced {
        if activity.blink {
            let blink = blink(cycle(t, 9.0));
            p.eyes = [[1.0, blink]; 2];
        }
        if activity.idle
            && !activity.busy
            && !activity.waiting
            && !activity.thinking
            && !activity.reading
        {
            let breathe = smooth(cycle(t, 3.8), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
            p.scale = [1.0 + breathe * 0.015, 1.0 - breathe * 0.025];
            p.sway = css(
                cycle(t, 11.0),
                &[
                    (0.0, 0.0),
                    (72.0, 0.0),
                    (77.0, 8.0),
                    (83.0, -6.0),
                    (89.0, 3.0),
                    (95.0, -1.0),
                    (100.0, 0.0),
                ],
            );
            p.float = smooth(
                cycle(t, 8.0),
                &[(0.0, 0.0), (55.0, 0.0), (78.0, -1.6), (100.0, 0.0)],
            );
            if follow.is_none() {
                p.gaze = [
                    css(
                        at,
                        &[
                            (0.0, 0.0),
                            (3.0, 0.0),
                            (3.25, 1.4),
                            (6.0, 1.4),
                            (6.25, 0.0),
                            (8.75, 0.0),
                            (9.0, -2.4),
                            (10.5, -2.4),
                            (10.75, 2.8),
                            (12.5, 2.8),
                            (12.75, 0.0),
                            (16.0, 0.0),
                            (16.25, -1.2),
                            (19.0, -1.2),
                            (19.25, 0.0),
                            (27.0, 0.0),
                            (27.25, 1.0),
                            (29.0, 1.0),
                            (29.25, 0.0),
                            (32.75, 0.0),
                            (33.0, 2.0),
                            (36.5, 2.0),
                            (36.75, 0.0),
                            (40.0, 0.0),
                            (40.25, -1.6),
                            (42.0, -1.6),
                            (42.25, 0.0),
                            (63.0, 0.0),
                            (63.25, 1.6),
                            (66.0, 1.6),
                            (66.25, 0.0),
                            (69.0, 0.0),
                            (69.25, -1.4),
                            (71.0, -1.4),
                            (71.25, 0.0),
                            (80.0, 0.0),
                            (80.25, 2.2),
                            (83.0, 2.2),
                            (83.25, 0.0),
                            (95.0, 0.0),
                            (95.25, -1.0),
                            (97.0, -1.0),
                            (97.25, 0.0),
                            (100.0, 0.0),
                        ],
                    ),
                    css(
                        at,
                        &[
                            (0.0, 0.0),
                            (3.0, 0.0),
                            (3.25, 0.4),
                            (6.0, 0.4),
                            (6.25, 0.0),
                            (16.0, 0.0),
                            (16.25, -0.6),
                            (19.0, -0.6),
                            (19.25, 0.0),
                            (27.0, 0.0),
                            (27.25, 0.8),
                            (29.0, 0.8),
                            (29.25, 0.0),
                            (32.75, 0.0),
                            (33.0, -1.4),
                            (36.5, -1.4),
                            (36.75, 0.0),
                            (40.0, 0.0),
                            (40.25, 0.4),
                            (42.0, 0.4),
                            (42.25, 0.0),
                            (63.0, 0.0),
                            (63.25, 0.6),
                            (66.0, 0.6),
                            (66.25, 0.0),
                            (69.0, 0.0),
                            (69.25, -0.4),
                            (71.0, -0.4),
                            (71.25, 0.0),
                            (80.0, 0.0),
                            (80.25, -0.8),
                            (83.0, -0.8),
                            (83.25, 0.0),
                            (95.0, 0.0),
                            (95.25, 0.6),
                            (97.0, 0.6),
                            (97.25, 0.0),
                            (100.0, 0.0),
                        ],
                    ),
                ];
                p.turn = css(
                    at,
                    &[
                        (0.0, 0.0),
                        (20.0, 0.0),
                        (21.0, 14.0),
                        (24.0, 14.0),
                        (25.0, 0.0),
                        (47.0, 0.0),
                        (47.6, -7.0),
                        (48.2, 7.0),
                        (48.8, -7.0),
                        (49.4, 7.0),
                        (50.0, 0.0),
                        (60.0, 0.0),
                        (61.99, 360.0),
                        (62.0, 0.0),
                        (100.0, 0.0),
                    ],
                );
                p.y = css(
                    at,
                    &[
                        (0.0, 0.0),
                        (42.0, 0.0),
                        (42.8, 1.6),
                        (43.6, 0.0),
                        (44.4, 1.6),
                        (45.2, 0.0),
                        (72.0, 0.0),
                        (74.0, 1.8),
                        (75.0, 1.8),
                        (77.0, 0.0),
                        (88.0, 0.0),
                        (88.8, -4.0),
                        (89.6, 1.2),
                        (90.4, -4.0),
                        (91.2, 1.2),
                        (92.0, 0.0),
                        (100.0, 0.0),
                    ],
                );
                p.scale[0] *= css(
                    at,
                    &[
                        (0.0, 1.0),
                        (88.0, 1.0),
                        (88.8, 0.96),
                        (89.6, 1.05),
                        (90.4, 0.96),
                        (91.2, 1.05),
                        (92.0, 1.0),
                        (100.0, 1.0),
                    ],
                );
                p.scale[1] *= css(
                    at,
                    &[
                        (0.0, 1.0),
                        (88.0, 1.0),
                        (88.8, 1.05),
                        (89.6, 0.95),
                        (90.4, 1.05),
                        (91.2, 0.95),
                        (92.0, 1.0),
                        (100.0, 1.0),
                    ],
                );
                let wide = css(
                    at,
                    &[
                        (0.0, 1.0),
                        (52.75, 1.0),
                        (53.0, 1.25),
                        (56.5, 1.25),
                        (56.75, 1.0),
                        (100.0, 1.0),
                    ],
                );
                let shut = css(
                    at,
                    &[
                        (0.0, 1.0),
                        (72.75, 1.0),
                        (73.0, 0.08),
                        (76.5, 0.08),
                        (76.75, 1.0),
                        (87.5, 1.0),
                        (87.85, 0.08),
                        (92.1, 0.08),
                        (92.4, 1.0),
                        (100.0, 1.0),
                    ],
                );
                for eye in &mut p.eyes {
                    eye[0] *= wide;
                    eye[1] *= wide * shut;
                }
                p.eyes_opacity = css(
                    at,
                    &[
                        (0.0, 1.0),
                        (87.85, 1.0),
                        (87.9, 0.0),
                        (92.0, 0.0),
                        (92.1, 1.0),
                        (100.0, 1.0),
                    ],
                );
                p.glad = css(
                    at,
                    &[
                        (0.0, 0.0),
                        (87.9, 0.0),
                        (88.0, 1.0),
                        (91.9, 1.0),
                        (92.0, 0.0),
                        (100.0, 0.0),
                    ],
                );
            }
        }
    }
    if activity.cat {
        p.gaze = [0.0; 2];
        p.turn = 0.0;
        p.sway = 0.0;
        if !reduced && activity.idle && !activity.busy && !activity.waiting {
            let c = cycle(t, 40.0);
            p.turn = smooth(
                c,
                &[
                    (0.0, 0.0),
                    (16.0, 0.0),
                    (18.0, 7.0),
                    (22.0, 7.0),
                    (24.0, 0.0),
                    (84.0, 0.0),
                    (86.0, -5.0),
                    (88.0, 5.0),
                    (90.0, 0.0),
                    (100.0, 0.0),
                ],
            );
            p.y = smooth(
                c,
                &[
                    (0.0, 0.0),
                    (38.0, 0.0),
                    (41.0, -1.6),
                    (43.0, -1.6),
                    (46.0, 0.0),
                    (62.0, 0.0),
                    (66.0, 1.4),
                    (80.0, 1.4),
                    (84.0, 0.0),
                    (100.0, 0.0),
                ],
            );
            p.scale = [
                smooth(
                    c,
                    &[
                        (0.0, 1.0),
                        (38.0, 1.0),
                        (41.0, 0.95),
                        (43.0, 0.95),
                        (46.0, 1.0),
                        (62.0, 1.0),
                        (66.0, 1.06),
                        (80.0, 1.06),
                        (84.0, 1.0),
                        (100.0, 1.0),
                    ],
                ),
                smooth(
                    c,
                    &[
                        (0.0, 1.0),
                        (38.0, 1.0),
                        (41.0, 1.1),
                        (43.0, 1.1),
                        (46.0, 1.0),
                        (62.0, 1.0),
                        (66.0, 0.9),
                        (80.0, 0.9),
                        (84.0, 1.0),
                        (100.0, 1.0),
                    ],
                ),
            ];
            p.gaze[0] = css(
                c,
                &[
                    (0.0, 0.0),
                    (28.0, 0.0),
                    (30.0, 2.6),
                    (34.0, 2.6),
                    (36.0, 0.0),
                    (100.0, 0.0),
                ],
            );
            let lid = css(
                c,
                &[
                    (0.0, 1.0),
                    (70.0, 1.0),
                    (72.0, 0.1),
                    (78.0, 0.1),
                    (100.0, 1.0),
                ],
            ) * css(
                cycle(t, 13.0),
                &[
                    (0.0, 1.0),
                    (58.0, 1.0),
                    (62.0, 0.45),
                    (72.0, 0.45),
                    (76.0, 1.0),
                    (100.0, 1.0),
                ],
            );
            p.eyes = [[1.0, lid]; 2];
            p.ears = [
                css(
                    cycle(t, 7.3),
                    &[
                        (0.0, 0.0),
                        (60.0, 0.0),
                        (62.0, -14.0),
                        (64.0, 4.0),
                        (66.0, -14.0),
                        (68.0, 0.0),
                        (100.0, 0.0),
                    ],
                ),
                css(
                    cycle(t, 11.1),
                    &[
                        (0.0, 0.0),
                        (34.0, 0.0),
                        (36.0, 14.0),
                        (38.0, -4.0),
                        (40.0, 0.0),
                        (100.0, 0.0),
                    ],
                ),
            ];
        }
        if activity.busy {
            p.eyes = [[1.0, 0.1]; 2];
            p.ears = [-9.0, 9.0];
            p.zzz = !reduced;
            if !reduced {
                let q = smooth(cycle(now, 3.4), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
                p.y = 1.6 * q;
                p.turn = 4.0 * q;
                p.scale = [1.0 + 0.03 * q, 1.0 - 0.03 * q];
            }
        } else if activity.waiting {
            p.ear_scale = 1.14;
            if !reduced {
                p.turn = smooth(
                    cycle(now, 2.4),
                    &[(0.0, 0.0), (25.0, -6.0), (75.0, 6.0), (100.0, 0.0)],
                );
            }
        }
    } else if !reduced {
        if activity.busy {
            p.gaze = [
                smooth(cycle(now, 1.8), &[(0.0, -1.8), (50.0, 2.4), (100.0, -1.8)]),
                0.0,
            ];
            p.y = smooth(cycle(now, 0.9), &[(0.0, 0.0), (50.0, 1.2), (100.0, 0.0)]);
            p.turn = 0.0;
            p.scale = [1.0; 2];
            p.sway = smooth(cycle(now, 1.8), &[(0.0, -5.0), (50.0, 6.0), (100.0, -5.0)]);
            p.float = -p.y;
        } else if activity.waiting {
            p.gaze = [
                smooth(cycle(now, 2.4), &[(0.0, 1.0), (50.0, -1.0), (100.0, 1.0)]),
                -1.6,
            ];
            hop(&mut p, cycle(now, 1.2));
            p.sway = keys(
                cycle(now, 1.2),
                &[(0.0, 0.0), (25.0, 12.0), (60.0, -8.0), (100.0, 0.0)],
                Easing::cubic(0.0, 0.0, 0.58, 1.0),
            );
        }
        if activity.reading && !activity.busy {
            p.gaze = [
                smooth(cycle(now, 1.6), &[(0.0, -1.2), (50.0, 1.2), (100.0, -1.2)]),
                1.6,
            ];
            let q = smooth(cycle(now, 1.6), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
            p.y = 0.8 * q;
            p.turn = 3.0 * q;
        }
        if activity.thinking {
            let q = smooth(cycle(t, 5.6), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
            p.gaze = [1.4 + q * 0.8, -1.5 + q * 0.3];
            let q = smooth(cycle(t, 4.1), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
            p.y = -0.5 * q;
            p.turn = -6.0 + q * 1.4;
            p.sway = smooth(cycle(now, 3.6), &[(0.0, -5.0), (50.0, 6.0), (100.0, -5.0)]);
            let blink = blink(cycle(t, 12.0));
            p.eyes = [
                [1.0, blink * 0.82],
                [
                    1.0,
                    blink * smooth(cycle(now, 3.1), &[(0.0, 0.72), (50.0, 0.64), (100.0, 0.72)]),
                ],
            ];
        }
    }
    if !activity.cat
        && let Some(gaze) = follow
    {
        p.gaze = gaze;
        if done.is_none() {
            p.glad = 0.0;
            p.eyes_opacity = 1.0;
        }
    }
    if let Some(elapsed) = done {
        if activity.cat {
            p.eyes = [[1.0; 2]; 2];
            p.eyes_opacity = 1.0;
            p.glad = 0.0;
            if !reduced {
                let at = (elapsed / 1.5 * 100.0) as f32;
                p.y = out(
                    at,
                    &[
                        (0.0, 0.0),
                        (30.0, 1.0),
                        (45.0, 1.0),
                        (70.0, -3.5),
                        (100.0, 0.0),
                    ],
                );
                p.scale = [
                    out(
                        at,
                        &[
                            (0.0, 1.0),
                            (30.0, 1.12),
                            (45.0, 1.12),
                            (70.0, 0.94),
                            (100.0, 1.0),
                        ],
                    ),
                    out(
                        at,
                        &[
                            (0.0, 1.0),
                            (30.0, 0.86),
                            (45.0, 0.86),
                            (70.0, 1.08),
                            (100.0, 1.0),
                        ],
                    ),
                ];
            }
        } else {
            smile(&mut p, if reduced { 0.26 } else { elapsed });
            if !reduced {
                hop(&mut p, cycle(elapsed, 0.5));
            }
        }
    }
    if let Some(elapsed) = hover.filter(|_| !activity.busy) {
        if activity.cat {
            p.ears = [-13.0, 13.0];
            if !reduced {
                let q = keys(
                    cycle(elapsed, 0.16),
                    &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)],
                    Easing::LINEAR,
                );
                p.y = q * 0.4;
                p.scale = [1.0 + q * 0.012; 2];
            }
        } else {
            smile(&mut p, if reduced { 0.26 } else { elapsed });
            if !reduced && elapsed < 0.42 {
                hop(&mut p, (elapsed / 0.42 * 100.0) as f32);
            }
            if !reduced && elapsed < 0.6 {
                p.sway = keys(
                    (elapsed / 0.6 * 100.0) as f32,
                    &[(0.0, 0.0), (25.0, 12.0), (60.0, -8.0), (100.0, 0.0)],
                    Easing::cubic(0.0, 0.0, 0.58, 1.0),
                );
            }
        }
    }
    match activity.mood {
        Mood::Glad => {
            p.eyes_opacity = 0.0;
            p.glad = 1.0;
        }
        Mood::None => {}
    }
    if activity.sleeping {
        p = Pose {
            eyes: [[1.0, 0.1]; 2],
            zzz: true,
            ..Pose::default()
        };
        if !reduced {
            let q = smooth(cycle(now, 3.4), &[(0.0, 0.0), (50.0, 1.0), (100.0, 0.0)]);
            p.y = 1.6 * q;
            p.turn = 4.0 * q;
            p.scale = [1.0 + 0.03 * q, 1.0 - 0.03 * q];
        }
        return p;
    }
    if pressed {
        p.eyes = [[1.3; 2]; 2];
        p.eyes_opacity = 1.0;
        p.glad = 0.0;
        if activity.cat {
            p.ear_scale = 1.2;
        }
    }
    p
}

/// Duration of the brief click/tap reaction on a Bot or cat avatar.
pub(super) const POKE_DURATION: f64 = 0.38;

/// Applies a crisp tap/click bounce and facial reaction on top of a sampled pose.
pub(super) fn apply_poke(p: &mut Pose, activity: Activity, elapsed: f64, reduced: bool) {
    if reduced || !(0.0..POKE_DURATION).contains(&elapsed) {
        return;
    }
    let at = (elapsed / POKE_DURATION * 100.0).clamp(0.0, 100.0) as f32;
    hop(p, at);
    if activity.cat {
        let perk = out(at, &[(0.0, 0.0), (25.0, 1.0), (70.0, 0.7), (100.0, 0.0)]);
        p.ears = [-15.0 * perk, 15.0 * perk];
        p.ear_scale = 1.0 + 0.18 * perk;
        p.eyes = [[1.0 + 0.16 * perk; 2]; 2];
        p.eyes_opacity = 1.0;
        p.glad = 0.0;
    } else {
        smile(p, elapsed);
        p.sway = keys(
            at,
            &[(0.0, 0.0), (28.0, 14.0), (65.0, -9.0), (100.0, 0.0)],
            Easing::cubic(0.0, 0.0, 0.58, 1.0),
        );
    }
}
