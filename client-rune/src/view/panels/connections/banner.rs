//! Interactive showcase banner at the top of the Apps catalog.
use super::*;

/// Curated flagship apps displayed in the banner, filtered against the live catalog so hidden or
/// restricted apps never appear.
const FEATURED: &[&str] = &[
    "github",
    "notion",
    "gmail",
    "calendar",
    "drive",
    "slack",
    "figma",
    "linear",
    "stripe",
    "feishu",
    "cloudflare",
    "discord",
    "1password",
    "canva",
    "apple",
    "supabase",
    "atlassian",
    "vercel",
];

const WIDE_MIN: f32 = 680.0;
const COMPACT_MAX: f32 = 480.0;
const WIDE_ICONS: usize = 10;
const MEDIUM_ICONS: usize = 6;
const COMPACT_ICONS: usize = 5;
const CHECK_TICK: f32 = 10.0;

fn featured_apps(all: &[Value], limit: usize) -> Vec<&Value> {
    let eligible = || all.iter().filter(|item| item["policy"] != "closed");
    let mut picked = Vec::with_capacity(limit.min(all.len()));
    for id in FEATURED {
        if picked.len() >= limit {
            break;
        }
        if let Some(item) = eligible().find(|item| item["id"] == *id) {
            picked.push(item);
        }
    }
    if picked.len() < limit {
        for item in eligible() {
            if picked.len() >= limit {
                break;
            }
            let id = item["id"].as_str().unwrap_or_default();
            if !id.is_empty() && !picked.iter().any(|existing| existing["id"] == id) {
                picked.push(item);
            }
        }
    }
    picked
}

fn banner_tile(item: &Value, k: &Kit, compact: bool) -> El {
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    let name = t_server(item["name"].as_str().unwrap_or_default());
    let connected = item["status"] == "connected";
    let size = if compact { 44.0 } else { 48.0 };
    let glyph = if compact { 22.0 } else { 24.0 };
    let tile_fill = if k.dark {
        crate::theme::lifted_fill(k)
    } else {
        crate::theme::neutral_25(k)
    };
    let tile = crate::theme::raise_on(k, el(), tile_fill)
        .key(format!("connection-banner-app-{id}"))
        .role("button")
        .label(format!("{name}，{}", status(item)))
        .help(name)
        .focusable(true)
        .size(size, size)
        .radius(crate::theme::radius::LG)
        .center()
        .hover_group()
        .press(crate::view::menu::sunken(k))
        .press_scale(0.93)
        .child(brands::mark_sized(&id, glyph, k))
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(crate::theme::radius::LG)
                .fill(k.c.bg_accent.alpha(if k.dark { 0.14 } else { 0.07 }))
                .border(1.5, crate::theme::accent_line(k, k.c.bg_accent.alpha(0.65)))
                .group_opacity(0.0, 1.0)
                .a11y_hidden(),
        )
        .children(connected.then(|| {
            // Rune pin order is (left, top, right, bottom).
            let check_ink = if k.dark {
                crate::theme::neutral_25(k)
            } else {
                rune::Color::WHITE
            };
            el().pin(None, None, Some(-2.0), Some(-2.0))
                .size(16.0, 16.0)
                .radius(crate::theme::radius::PILL)
                .fill(k.c.success.fg)
                .border(1.5, tile_fill)
                .center()
                .child(rune::icon(k.glyph.check, CHECK_TICK).color(check_ink))
                .a11y_hidden()
        }));
    crate::theme::focus_ring(k, tile, crate::theme::radius::LG)
        .press_on_return()
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            select(s, Some(id.clone()));
            tx.instant();
        })
}

fn tile_row(items: &[&Value], k: &Kit, compact: bool, gap: f32) -> El {
    row()
        .gap(gap)
        .center_y()
        .children(items.iter().map(|item| banner_tile(item, k, compact)))
}

fn icon_mosaic(items: &[&Value], k: &Kit, wide: bool, compact: bool) -> El {
    if wide && items.len() > 5 {
        let split = items.len().div_ceil(2);
        let (top, bottom) = items.split_at(split);
        col()
            .gap(10.0)
            .child(tile_row(top, k, false, 10.0).pr(16.0))
            .child(tile_row(bottom, k, false, 10.0).pl(16.0))
    } else {
        tile_row(items, k, compact, if compact { 8.0 } else { 10.0 })
    }
}

/// Hero banner with clickable featured connector icons for the main Apps catalog view.
pub(super) fn view(all: &[Value], k: &Kit, width: f32) -> Option<El> {
    let wide = width >= WIDE_MIN;
    let compact = width < COMPACT_MAX;
    let limit = if wide {
        WIDE_ICONS
    } else if compact {
        COMPACT_ICONS
    } else {
        MEDIUM_ICONS
    };
    let featured = featured_apps(all, limit);
    if featured.is_empty() {
        return None;
    }

    let base_surface = if crate::theme::is_solid(k) || crate::theme::is_clay(k) {
        crate::theme::neutral_25(k)
    } else {
        crate::theme::neutral_25(k).alpha(if k.dark { 0.88 } else { 0.72 })
    };
    let start = crate::theme::mix_oklab(
        base_surface,
        k.c.bg_accent,
        if k.dark { 0.16 } else { 0.10 },
    );
    let end = crate::theme::mix_oklab(
        base_surface,
        k.c.bg_accent,
        if k.dark { 0.06 } else { 0.03 },
    );

    let heading = text(tr("连接你的常用工具"))
        .role("heading")
        .font(crate::theme::font(
            k,
            if compact { 15.0 } else { 20.0 },
            600.0,
        ))
        .color(k.c.text_base);
    let subtitle = text(tr("点按图标即可快速连接"))
        .font(crate::theme::font(k, 13.0, 400.0))
        .color(k.c.text_muted);

    let copy_col = col().gap(6.0).min_w(0.0).child(heading).child(subtitle);
    let mosaic = icon_mosaic(&featured, k, wide, compact);

    let content = if wide {
        row()
            .w_full()
            .px(24.0)
            .py(18.0)
            .gap(24.0)
            .center_y()
            .child(copy_col.grow(1.0))
            .child(mosaic)
    } else {
        col()
            .w_full()
            .px(if compact { 16.0 } else { 20.0 })
            .py(if compact { 16.0 } else { 18.0 })
            .gap(14.0)
            .child(copy_col.w_full())
            .child(mosaic)
    };

    // Soft studio-lit radial glow behind the icon mosaic, fading smoothly to transparent.
    let mosaic_glow = el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radial_gradient(
            if wide { [0.78, 0.42] } else { [0.68, 0.78] },
            if wide { 310.0 } else { 240.0 },
            [
                (0.0, k.c.bg_accent.alpha(if k.dark { 0.28 } else { 0.19 })),
                (0.52, k.c.bg_accent.alpha(if k.dark { 0.10 } else { 0.07 })),
                (1.0, k.c.bg_accent.alpha(0.0)),
            ],
        )
        .a11y_hidden();
    let corner_glow = el()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radial_gradient(
            [0.08, 0.12],
            220.0,
            [
                (0.0, k.c.bg_accent.alpha(if k.dark { 0.12 } else { 0.08 })),
                (1.0, k.c.bg_accent.alpha(0.0)),
            ],
        )
        .a11y_hidden();

    let mut shell = el()
        .key("connection-banner")
        .w_full()
        .radius(crate::theme::radius::XL)
        .clip_rounded(crate::theme::radius::XL)
        .linear_gradient(2.18, [(0.0, start), (1.0, end)]);

    shell = if crate::theme::is_solid(k) {
        shell.border(
            1.0,
            crate::theme::accent_line(k, k.c.bg_accent.alpha(if k.dark { 0.30 } else { 0.22 })),
        )
    } else if crate::theme::is_clay(k) {
        crate::theme::raised_on(k, shell, start).linear_gradient(2.18, [(0.0, start), (1.0, end)])
    } else {
        let light = if k.dark { 0.22 } else { 0.85 };
        shell.border_gradient(
            1.0,
            rune::Color::WHITE.alpha(light),
            k.c.bg_accent.alpha(if k.dark { 0.24 } else { 0.18 }),
        )
    };

    Some(shell.child(mosaic_glow).child(corner_glow).child(content))
}
