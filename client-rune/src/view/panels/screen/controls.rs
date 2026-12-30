//! Toolbar controls, quality/display/actions/clipboard menus, stats HUD, lock confirmation,
//! file-upload progress, and mobile shortcut bar for the remote screen.
use super::super::tr;
use super::{
    Ask, DisplayInfo, Quality, Screen, ask, can_input, computer, feed, send, send_clipboard_write,
};
use crate::model::State;
use crate::view::confirm_dialog::Confirm;
use crate::view::icon_key::{Look, round_icon_key};
use crate::view::menu::Menu;
use crate::view::{hung_menu, icons, select_open, toggle_select};
use genmubot_client_core::i18n::t;
use rune::{Color, El, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

pub(super) const QUALITY_MENU: &str = "screen-quality";
pub(super) const DISPLAY_MENU: &str = "screen-display";
pub(super) const ACTIONS_MENU: &str = "screen-actions";
pub(super) const CLIPBOARD_MENU: &str = "screen-clipboard";

fn menu_trigger(
    k: &Kit,
    menu_key: &'static str,
    label: String,
    glyph: Option<&'static rune::Icon>,
    disabled: bool,
    active: bool,
) -> El {
    let mut btn = row()
        .key(format!("{menu_key}-trigger"))
        .role("button")
        .label(label.clone())
        .expanded(active)
        .focusable(!disabled)
        .h(28.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::SM)
        .border(1.0, crate::theme::separator(k))
        .hover(crate::theme::hover_fill(k));
    if active {
        btn = crate::theme::chosen(k, btn);
    }
    if let Some(glyph) = glyph {
        btn = btn.child(icon(glyph, 14.0).color(k.c.icon_base).a11y_hidden());
    }
    btn = btn
        .child(
            text(label)
                .font(crate::theme::font(k, 12.0, 500.0))
                .color(if disabled {
                    k.c.text_faint
                } else {
                    k.c.text_base
                })
                .truncate(),
        )
        .child(
            icon(&icons::CHEVRON_DOWN, 13.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        );
    let btn = if disabled {
        btn.disabled(true)
    } else {
        btn.on_press(move |s: &mut State| toggle_select(s, menu_key))
    };
    crate::theme::focus_ring(k, btn, crate::theme::radius::SM)
}

fn toggle_chip_with_icon(
    k: &Kit,
    key: &'static str,
    label: String,
    glyph: Option<&'static rune::Icon>,
    active: bool,
    disabled: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let fg = if disabled {
        k.c.text_faint
    } else if active {
        k.c.text_accent
    } else {
        k.c.text_base
    };
    let mut chip = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .checked(active)
        .focusable(!disabled)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(crate::theme::radius::SM)
        .border(1.0, crate::theme::separator(k))
        .hover(crate::theme::hover_fill(k));
    if let Some(glyph) = glyph {
        chip = chip.child(
            icon(glyph, 14.0)
                .color(if active {
                    k.c.text_accent
                } else {
                    k.c.icon_base
                })
                .a11y_hidden(),
        );
    }
    chip = chip.child(
        text(label)
            .font(crate::theme::font(k, 12.0, 500.0))
            .color(fg)
            .truncate(),
    );
    if active {
        chip = crate::theme::chosen(k, chip);
    }
    let chip = if disabled {
        chip.disabled(true)
    } else {
        chip.on_press(action)
    };
    crate::theme::focus_ring(k, chip, crate::theme::radius::SM)
}

fn toggle_chip(
    k: &Kit,
    key: &'static str,
    label: String,
    active: bool,
    disabled: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    toggle_chip_with_icon(k, key, label, None, active, disabled, action)
}

fn display_label(displays: &[DisplayInfo], selected: Option<&str>) -> String {
    let index = selected
        .and_then(|id| displays.iter().position(|d| d.id == id))
        .or_else(|| displays.iter().position(|d| d.primary))
        .unwrap_or(0);
    t("屏幕 {0}", &[&(index + 1).to_string()])
}

/// Compact toggleable stats HUD pill: transport · RTT · FPS · resolution + codec.
pub(super) fn stats_pill(s: &State, k: &Kit) -> Option<El> {
    let video = feed(s);
    // Stills say nothing of the line but how long an answer takes.
    if video.is_none() && s.screen.rtt_ms.is_none() {
        return None;
    }
    let stats = video.as_ref().map(|f| f.stats());
    let transport = match stats.as_ref().map(|st| st.transport.as_str()) {
        Some("direct") => Some(tr("直连 (P2P)")),
        Some("relay") => Some(tr("中继")),
        Some("local") => Some(tr("本机")),
        _ => None,
    };
    let dot_color = match stats.as_ref().map(|st| st.transport.as_str()) {
        Some("direct" | "local") => k.c.success.fg,
        Some("relay") => k.c.warning.fg,
        _ => k.c.text_muted,
    };
    let audio_active = stats.as_ref().is_some_and(|st| st.audio_active);
    let summary = if s.screen.show_stats {
        let mut parts: Vec<String> = Vec::new();
        if let Some(t_label) = transport {
            parts.push(t_label);
        }
        if let Some(rtt) = s.screen.rtt_ms {
            parts.push(t("延迟 {0} ms", &[&rtt.to_string()]));
        }
        if let Some(st) = &stats {
            if st.fps > 0.0 {
                parts.push(format!("{:.0} fps", st.fps.round()));
            }
            if st.width > 0 && st.height > 0 {
                if st.codec.is_empty() {
                    parts.push(format!("{}×{}", st.width, st.height));
                } else {
                    parts.push(format!("{}×{} {}", st.width, st.height, st.codec));
                }
            }
            if st.audio_active {
                parts.push(tr("音频"));
            }
        }
        if parts.is_empty() {
            tr("连接状态")
        } else {
            parts.join("\u{2003}")
        }
    } else if let Some(rtt) = s.screen.rtt_ms {
        format!("{rtt} ms")
    } else {
        transport.unwrap_or_else(|| tr("连接状态"))
    };
    let mut pill = row()
        .key("screen-stats-toggle")
        .role("button")
        .label(summary.clone())
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .border(1.0, crate::theme::separator(k))
        .hover(crate::theme::hover_fill(k))
        .on_press(|s: &mut State| s.screen.show_stats = !s.screen.show_stats)
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot_color)
                .a11y_hidden(),
        );
    if audio_active {
        let audio_icon = if s.screen.audio_muted {
            &icons::VOLUME_X
        } else {
            &icons::VOLUME
        };
        pill = pill.child(icon(audio_icon, 13.0).color(k.c.icon_base).a11y_hidden());
    }
    let pill = pill.child(
        text(summary)
            .font(crate::theme::font(k, 12.0, 500.0))
            .color(k.c.text_muted)
            .truncate(),
    );
    Some(crate::theme::focus_ring(
        k,
        pill,
        crate::theme::radius::PILL,
    ))
}

/// Sleek secondary toolbar under the device header: quality, display switcher, zoom/fit,
/// Mac↔Win keymap toggle, clipboard, quick actions, and live stats HUD.
pub(super) fn toolbar(s: &State, k: &Kit, mobile: bool) -> El {
    let held = can_input(s);
    let mut bar = row()
        .key("screen-toolbar")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap();
    if s.screen.displays.len() > 1 {
        bar = bar.child(menu_trigger(
            k,
            DISPLAY_MENU,
            display_label(&s.screen.displays, s.screen.selected_display.as_deref()),
            None,
            !s.ready,
            select_open(s, DISPLAY_MENU),
        ));
    }
    if !crate::video::codecs().is_empty() && !s.screen.stills {
        bar = bar.child(menu_trigger(
            k,
            QUALITY_MENU,
            tr(s.screen.quality.label()),
            Some(&icons::SLIDERS_HORIZONTAL),
            !s.ready,
            select_open(s, QUALITY_MENU),
        ));
        if crate::video::audio::supported() {
            let (audio_glyph, audio_label, audio_active) = if !s.screen.audio_enabled {
                (&icons::VOLUME_X, tr("开启声音"), false)
            } else if s.screen.audio_muted {
                (&icons::VOLUME_X, tr("已静音"), false)
            } else {
                (&icons::VOLUME, tr("远程声音"), true)
            };
            bar = bar.child(toggle_chip_with_icon(
                k,
                "screen-audio-toggle",
                audio_label,
                Some(audio_glyph),
                audio_active,
                !s.ready,
                super::toggle_audio,
            ));
        }
    }
    if mobile {
        bar = bar.child(toggle_chip(
            k,
            "screen-touch-mode",
            tr(if s.screen.trackpad_mode {
                "触控板模式"
            } else {
                "直接触屏模式"
            }),
            s.screen.trackpad_mode,
            false,
            |s| {
                super::release_active_drag(s);
                s.screen.trackpad_mode = !s.screen.trackpad_mode;
                s.screen.trackpad_dragging = false;
            },
        ));
        bar = bar
            .child(round_icon_key(
                "screen-zoom-out",
                tr("缩小视图"),
                &icons::MINUS,
                28.0,
                k,
                Look::default().disabled(s.screen.zoom <= 1.0),
                |s| {
                    super::set_zoom(s, (s.screen.zoom - 0.25).max(1.0));
                },
            ))
            .child(round_icon_key(
                "screen-zoom-in",
                tr("放大视图"),
                &icons::PLUS,
                28.0,
                k,
                Look::default().disabled(s.screen.zoom >= 3.0),
                |s| {
                    super::set_zoom(s, (s.screen.zoom + 0.25).min(3.0));
                },
            ))
            .child(round_icon_key(
                "screen-zoom-fit",
                tr("适应"),
                &icons::MAXIMIZE2,
                28.0,
                k,
                Look::default().disabled(s.screen.zoom <= 1.0),
                |s| super::set_zoom(s, 1.0),
            ));
    } else {
        let zoomed = s.screen.zoom > 1.0;
        bar = bar.child(toggle_chip(
            k,
            "screen-zoom",
            tr(if zoomed {
                "100% 原比例"
            } else {
                "适应窗口"
            }),
            zoomed,
            false,
            |s| {
                if s.screen.zoom > 1.0 {
                    super::set_zoom(s, 1.0);
                } else {
                    let native_scale = super::native_zoom_scale(s);
                    super::set_zoom(s, native_scale);
                }
            },
        ));
        if zoomed && held {
            bar = bar.child(toggle_chip(
                k,
                "screen-pan-mode",
                tr("拖动画面"),
                s.screen.pan_mode,
                false,
                |s| {
                    super::release_active_drag(s);
                    s.screen.pan_mode = !s.screen.pan_mode;
                },
            ));
        }
        if super::input::should_swap_cmd_ctrl(true, super::remote_os(s)) {
            bar = bar.child(toggle_chip(
                k,
                "screen-keymap-toggle",
                tr("Mac↔Win 键位映射"),
                s.screen.map_modifiers,
                false,
                |s| s.screen.map_modifiers = !s.screen.map_modifiers,
            ));
        }
    }
    bar = bar.child(menu_trigger(
        k,
        CLIPBOARD_MENU,
        tr("剪贴板"),
        Some(&icons::COPY),
        !s.ready,
        select_open(s, CLIPBOARD_MENU),
    ));
    bar = bar.child(menu_trigger(
        k,
        ACTIONS_MENU,
        tr("快捷操作"),
        Some(&icons::ZAP),
        !s.ready,
        select_open(s, ACTIONS_MENU),
    ));
    if let Some(pill) = stats_pill(s, k) {
        bar = bar.child(el().grow(1.0)).child(pill);
    }
    bar
}

/// Upload progress pill or recent completion toast.
pub(super) fn transfer_banner(s: &State, k: &Kit) -> Option<El> {
    if let Some(upload) = &s.screen.upload {
        let (name, pct) = upload.snapshot();
        let label = t("正在发送 {0}", &[&name]);
        return Some(
            row()
                .key("screen-upload-progress")
                .role("status")
                .label(format!("{label}, {pct}%"))
                .w_full()
                .h(28.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(crate::theme::radius::SM)
                .border(1.0, crate::theme::separator(k))
                .child(
                    icon(&icons::UPLOAD, 14.0)
                        .color(k.c.icon_accent)
                        .a11y_hidden(),
                )
                .child(
                    text(&label)
                        .font(crate::theme::font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .truncate_middle()
                        .help_when_truncated(label)
                        .min_w(0.0)
                        .shrink()
                        .grow(1.0),
                )
                .child(
                    text(format!("{pct}%"))
                        .font(crate::theme::font(k, 12.0, 500.0))
                        .color(k.c.text_muted),
                ),
        );
    }
    let (message, _) = s.screen.toast.as_ref()?;
    Some(
        row()
            .key("screen-toast")
            .role("status")
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::SM)
            .border(1.0, crate::theme::separator(k))
            .child(
                icon(&icons::CHECK, 14.0)
                    .color(k.c.success.fg)
                    .a11y_hidden(),
            )
            .child(
                text(message.clone())
                    .font(crate::theme::font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .truncate_middle()
                    .help_when_truncated(message.clone())
                    .min_w(0.0)
                    .shrink()
                    .grow(1.0),
            ),
    )
}

/// Translucent drop-target overlay drawn over the screen canvas while dragging local files.
pub(super) fn drop_overlay(k: &Kit) -> El {
    col()
        .key("screen-drop-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .gap(8.0)
        .fill(if k.dark {
            Color::BLACK.alpha(0.62)
        } else {
            Color::WHITE.alpha(0.78)
        })
        .border(2.0, crate::theme::accent_line(k, k.c.bg_accent))
        .radius(crate::theme::radius::MD)
        .child(
            icon(&icons::UPLOAD, 24.0)
                .color(k.c.icon_accent)
                .a11y_hidden(),
        )
        .child(
            text(tr("松开即可将文件发送到远程桌面"))
                .font(crate::theme::font(k, 14.0, 500.0))
                .color(k.c.text_base),
        )
}

pub(super) fn virtual_cursor_pos(
    cursor: [f32; 2],
    size: [f32; 2],
    zoom: f32,
    pan: [f32; 2],
) -> Option<[f32; 2]> {
    let [w, h] = size;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let zoom = zoom.max(1.0);
    let [pan_x, pan_y] = if zoom > 1.0 { pan } else { [0.0, 0.0] };
    let sw = w * zoom;
    let sh = h * zoom;
    let x = pan_x + (cursor[0] * sw - 7.0).clamp(0.0, (sw - 14.0).max(0.0));
    let y = pan_y + (cursor[1] * sh - 7.0).clamp(0.0, (sh - 14.0).max(0.0));
    Some([x, y])
}

/// Virtual cursor drawn over the canvas in mobile trackpad mode.
pub(super) fn virtual_cursor(s: &State, k: &Kit) -> Option<El> {
    if !s.screen.trackpad_mode {
        return None;
    }
    let [x, y] = virtual_cursor_pos(s.screen.cursor, s.screen.size, s.screen.zoom, s.screen.pan)?;
    Some(
        el().key("screen-virtual-cursor")
            .absolute(x, y)
            .size(14.0, 14.0)
            .radius(crate::theme::radius::PILL)
            .fill(if s.screen.trackpad_dragging {
                k.c.bg_accent
            } else {
                Color::WHITE.alpha(0.92)
            })
            .border(2.0, Color::BLACK.alpha(0.75))
            .a11y_hidden(),
    )
}

/// Collapsible mobile bottom shortcut & sticky-modifier bar.
pub(super) fn mobile_shortcut_bar(s: &State, k: &Kit) -> El {
    let sticky = s.screen.sticky;
    let open = s.screen.mobile_bar_open;
    let mut container = col().key("screen-mobile-bar").w_full().gap(6.0).child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(toggle_chip(
                k,
                "screen-bar-toggle",
                tr("快捷按键"),
                open,
                false,
                |s| s.screen.mobile_bar_open = !s.screen.mobile_bar_open,
            ))
            .child(toggle_chip(
                k,
                "screen-keyboard-toggle",
                tr("键盘"),
                s.screen.mobile_keyboard_open,
                false,
                |s| s.screen.mobile_keyboard_open = !s.screen.mobile_keyboard_open,
            )),
    );
    if open {
        let mod_btn =
            |key: &'static str, label: &'static str, active: bool, flip: fn(&mut Screen)| {
                toggle_chip(k, key, label.to_owned(), active, false, move |s| {
                    flip(&mut s.screen)
                })
            };
        let send_key = |key_id: &'static str, wire_key: &'static str, label: String| {
            crate::theme::Button::new(label)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| super::send_shortcut_key(s, wire_key))
                .build(k)
                .key(key_id)
        };
        container = container
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .flex_wrap()
                    .child(mod_btn("screen-mod-ctrl", "Ctrl", sticky.ctrl, |sc| {
                        sc.sticky.ctrl = !sc.sticky.ctrl;
                    }))
                    .child(mod_btn("screen-mod-cmd", "Cmd", sticky.cmd, |sc| {
                        sc.sticky.cmd = !sc.sticky.cmd;
                    }))
                    .child(mod_btn("screen-mod-alt", "Alt", sticky.alt, |sc| {
                        sc.sticky.alt = !sc.sticky.alt;
                    }))
                    .child(mod_btn("screen-mod-shift", "Shift", sticky.shift, |sc| {
                        sc.sticky.shift = !sc.sticky.shift;
                    })),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .flex_wrap()
                    .child(send_key("screen-mkey-tab", "tab", "Tab".into()))
                    .child(send_key("screen-mkey-esc", "escape", "Esc".into()))
                    .child(send_key("screen-mkey-left", "left", "←".into()))
                    .child(send_key("screen-mkey-up", "up", "↑".into()))
                    .child(send_key("screen-mkey-down", "down", "↓".into()))
                    .child(send_key("screen-mkey-right", "right", "→".into()))
                    .child(send_key("screen-mkey-return", "return", tr("回车")))
                    .child(send_key("screen-mkey-backspace", "delete", tr("退格"))),
            );
    }
    container
}

fn desktop_screen_active(s: &State) -> bool {
    if super::for_bot(s) {
        return false;
    }
    let Some(comp) = computer(s) else {
        return false;
    };
    !super::terminal::is_terminal(comp)
        && comp["os"] != "virtual"
        && !comp["id"].as_str().is_some_and(super::is_virtual)
}

/// In-place lock-screen confirmation question rendered inside `screen::page` via `panels::asking`.
pub(super) fn lock_question(s: &State, k: &Kit) -> Option<super::super::Question> {
    if !s.screen.confirm_lock || !desktop_screen_active(s) {
        return None;
    }
    let title = tr("锁定远程屏幕？");
    let held = can_input(s);
    let details = if held {
        tr("锁定后需要在该电脑上重新解锁才能继续操作。")
    } else {
        format!(
            "{}\n{}",
            tr("锁定后需要在该电脑上重新解锁才能继续操作。"),
            tr("接管操作后可用"),
        )
    };
    let confirm = Confirm::ask(
        k,
        (&title, &details, &tr("锁定屏幕")),
        ("screen-lock-cancel", "screen-lock-confirm"),
        (true, false, !s.ready || !held),
    )
    .alert(
        s,
        k,
        |s| s.screen.confirm_lock = false,
        |s| {
            if !can_input(s) {
                return;
            }
            s.screen.confirm_lock = false;
            ask(s, Ask::Power("lock"));
        },
    );
    Some(super::super::question(
        s,
        k,
        "screen-lock-dialog",
        confirm,
        (360.0, false),
        |s| s.screen.confirm_lock = false,
    ))
}

/// Anchored desktop-only menus rendered in `panels::overlays`.
pub(crate) fn overlays(s: &State, k: &Kit, _view: [f32; 2]) -> Vec<El> {
    if !desktop_screen_active(s) {
        return Vec::new();
    }
    let mut layer = Vec::new();
    if select_open(s, QUALITY_MENU) {
        let mut menu = Menu::new(240.0);
        for preset in [Quality::Smooth, Quality::Hd, Quality::Original] {
            menu = menu
                .item(
                    format!("screen-quality-{}", preset.key()),
                    tr(preset.label()),
                    move |s: &mut State| {
                        toggle_select(s, QUALITY_MENU);
                        super::select_quality(s, preset);
                    },
                )
                .help(preset.detail())
                .checked(s.screen.quality == preset);
        }
        layer.extend(hung_menu(s, k, QUALITY_MENU, &tr("画质"), menu, 220.0));
    } else if select_open(s, DISPLAY_MENU) && s.screen.displays.len() > 1 {
        let mut menu = Menu::new(260.0);
        let selected = s.screen.selected_display.as_deref();
        for (i, d) in s.screen.displays.iter().enumerate() {
            let id = d.id.clone();
            let chosen = selected.map_or(d.primary, |sel| sel == id.as_str());
            let title = t("屏幕 {0}", &[&(i + 1).to_string()]);
            let detail = match (d.name.is_empty(), d.width > 0 && d.height > 0) {
                (false, true) => format!("{}\u{2003}{}×{}", d.name, d.width, d.height),
                (false, false) => d.name.clone(),
                (true, true) => format!("{}×{}", d.width, d.height),
                (true, false) => String::new(),
            };
            menu = menu.item(
                format!("screen-display-{i}"),
                title,
                move |s: &mut State| {
                    toggle_select(s, DISPLAY_MENU);
                    super::select_display(s, id.clone());
                },
            );
            if !detail.is_empty() {
                menu = menu.detail(detail);
            }
            menu = menu.checked(chosen);
        }
        layer.extend(hung_menu(s, k, DISPLAY_MENU, &tr("切换屏幕"), menu, 200.0));
    } else if select_open(s, CLIPBOARD_MENU) {
        let held = can_input(s);
        let clip_busy = s.screen.clipboard_in_flight;
        let mut menu = Menu::new(240.0)
            .item_tx(
                "screen-clip-send",
                tr("发到远程电脑"),
                |s: &mut State, tx| {
                    toggle_select(s, CLIPBOARD_MENU);
                    if !can_input(s) || s.screen.clipboard_in_flight {
                        return;
                    }
                    tx.read_clipboard(|s: &mut State, content, _| {
                        let text = content.text();
                        if !text.is_empty() && can_input(s) && !s.screen.clipboard_in_flight {
                            send_clipboard_write(s, text.to_owned());
                        }
                    });
                },
            )
            .icon(&icons::UPLOAD)
            .disabled(!held || clip_busy);
        if !held {
            menu = menu.detail(tr("接管操作后可用"));
        }
        menu = menu
            .item(
                "screen-clip-pull",
                tr("复制到本机"),
                |s: &mut State| {
                    toggle_select(s, CLIPBOARD_MENU);
                    super::request_clipboard_read(s, false);
                },
            )
            .icon(&icons::DOWNLOAD)
            .disabled(clip_busy)
            .sep()
            .item_tx(
                "screen-clip-auto",
                tr("自动同步"),
                |s: &mut State, tx| {
                    toggle_select(s, CLIPBOARD_MENU);
                    if can_input(s) {
                        super::toggle_auto_clipboard(s, tx);
                    }
                },
            )
            .checked(s.screen.auto_clipboard)
            .disabled(!held);
        if !held {
            menu = menu.detail(tr("接管操作后可用"));
        }
        layer.extend(hung_menu(s, k, CLIPBOARD_MENU, &tr("剪贴板"), menu, 200.0));
    } else if select_open(s, ACTIONS_MENU) {
        let remote_mac = computer(s).is_some_and(|c| c["os"] == "macos");
        let held = can_input(s);
        let switch_key = if remote_mac { "cmd+tab" } else { "alt+tab" };
        let desktop_key = if remote_mac { "cmd+f3" } else { "win+d" };
        let search_key = if remote_mac { "cmd+space" } else { "win" };
        let copy_key = if remote_mac { "cmd+c" } else { "ctrl+c" };
        let paste_key = if remote_mac { "cmd+v" } else { "ctrl+v" };
        let takeover_help = (!held).then(|| tr("接管操作后可用"));
        let with_help = |mut menu: Menu<State>| {
            if let Some(help) = takeover_help.as_ref() {
                menu = menu.detail(help.clone());
            }
            menu
        };
        let mut menu = with_help(
            Menu::new(240.0)
                .item(
                    "screen-act-switch",
                    tr("切换窗口"),
                    move |s: &mut State| {
                        toggle_select(s, ACTIONS_MENU);
                        send(s, serde_json::json!({"kind":"key","key":switch_key}));
                    },
                )
                .detail(if remote_mac { "Cmd+Tab" } else { "Alt+Tab" })
                .disabled(!held),
        );
        menu = with_help(
            menu.item(
                "screen-act-desktop",
                tr("回到桌面"),
                move |s: &mut State| {
                    toggle_select(s, ACTIONS_MENU);
                    send(s, serde_json::json!({"kind":"key","key":desktop_key}));
                },
            )
            .detail(if remote_mac { "Cmd+F3" } else { "Win+D" })
            .disabled(!held),
        );
        menu = with_help(
            menu.item("screen-act-search", tr("搜索"), move |s: &mut State| {
                toggle_select(s, ACTIONS_MENU);
                send(s, serde_json::json!({"kind":"key","key":search_key}));
            })
            .detail(if remote_mac { "Cmd+Space" } else { "Win" })
            .disabled(!held),
        );
        menu = with_help(
            menu.item("screen-act-copy", tr("复制"), move |s: &mut State| {
                toggle_select(s, ACTIONS_MENU);
                send(s, serde_json::json!({"kind":"key","key":copy_key}));
            })
            .detail(if remote_mac { "Cmd+C" } else { "Ctrl+C" })
            .disabled(!held),
        );
        menu = with_help(
            menu.item("screen-act-paste", tr("粘贴"), move |s: &mut State| {
                toggle_select(s, ACTIONS_MENU);
                send(s, serde_json::json!({"kind":"key","key":paste_key}));
            })
            .detail(if remote_mac { "Cmd+V" } else { "Ctrl+V" })
            .disabled(!held),
        );
        menu = with_help(
            menu.sep()
                .item("screen-act-wake", tr("唤醒屏幕"), |s: &mut State| {
                    toggle_select(s, ACTIONS_MENU);
                    ask(s, Ask::Power("wake"));
                })
                .item("screen-act-lock", tr("锁定屏幕"), |s: &mut State| {
                    toggle_select(s, ACTIONS_MENU);
                    if can_input(s) {
                        s.screen.confirm_lock = true;
                    }
                })
                .danger()
                .disabled(!held),
        );
        layer.extend(hung_menu(s, k, ACTIONS_MENU, &tr("快捷操作"), menu, 210.0));
    }
    layer
}
