//! Workbench sheets. Only connected actions are offered.
use super::{copy, vault};
use crate::model::{Action, JsonExt, State};
use crate::theme::{FocusHalo as _, tr};
use genmubot_client_core::i18n::t;
use rune::{El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::Value;

pub mod appearance;
pub mod connections;
pub mod extras;
pub mod general;
pub mod icons;
pub mod providers;
pub(super) use providers::cli_upgrade_button;
pub mod routines;
pub mod screen;
mod search;
pub mod storage;
pub mod usage;
use appearance::appearance;
pub(in crate::view) use extras::heading_text;
pub(crate) use extras::{
    ModelMenuState, chat_model_node_changed, composer_catalogue_paths, portrait_model,
};
use extras::{about, composer_tools};
pub(super) use extras::{begin as begin_reply_models, model_anchor, model_menu, reply_model};
pub(super) use extras::{composer_speed, model_chips};
pub use extras::{heading, heading_with};
use general::general;
use providers::providers;
pub(super) use search::height as search_height;
pub(super) use usage::hover as usage_hover;

pub fn active_page(s: &State) -> Option<&str> {
    s.panel.as_deref().or_else(|| {
        s.hooks
            .navigation()
            .company_stage()
            .and_then(|c| c.management_page(s))
    })
}

pub(super) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let page = active_page(s);
    let mobile_index = view[0] <= 760.0
        && s.panel.as_deref().is_some_and(|p| {
            is_settings_page(p)
                && !(p == OWNED_TEAMS_PAGE && !cfg!(any(target_os = "ios", target_os = "android")))
        })
        && !s
            .edits
            .get("settings-mobile-reading")
            .is_some_and(|e| e.text == "on");
    let mut layer = Vec::new();
    if let Some(company) = s.hooks.navigation().company_stage() {
        company.overlays(s, k, &mut layer);
    }
    if page == Some("providers") && !mobile_index {
        layer = providers::overlays(s, k);
    } else if page == Some(screen::PAGE) {
        layer = screen::overlays(s, k, view);
    } else if page == Some(routines::PAGE) {
        layer = routines::overlays(s, k, view);
    } else if s.panel.is_none()
        && !super::bot_details::showing(s)
        && super::stage::shows(s, super::stage::MARKET)
        && s.stage.market == super::market::sheet::APPS
    {
        layer = connections::overlays(s, k);
    }
    if !layer.is_empty() {
        return layer;
    }
    if super::bot_details::showing(s) {
        super::bot_details::overlays(s, k, view)
    } else if s.panel.as_deref() == Some("settings") && !mobile_index {
        let mut layer = Vec::new();
        general::language_select(s, k, Some(&mut layer));
        layer
    } else if s.panel.as_deref() == Some("appearance") && !mobile_index {
        let mut layers = appearance::colour_card(s, k);
        general::ask_select(s, k, Some(&mut layers));
        layers
    } else if s.panel.as_deref() == Some("account") && !mobile_index {
        s.hooks.navigation().account_reward_dialog(s, k, view)
    } else if s.panel.as_deref() == Some("new-bot") {
        let mut layer = Vec::new();
        if super::select_open(s, PRESET) && !s.busy && !s.local_chats.locked() {
            let choices = new_bot_templates(s);
            let labels: Vec<_> = choices.iter().map(|(name, _, _)| name.clone()).collect();
            let purpose = value(s, PURPOSE, "");
            let current = choices.iter().position(|(_, _, text)| *text == purpose);
            layer.extend(super::select_menu(
                s,
                k,
                PRESET,
                &tr("模板"),
                &labels,
                current,
                HALF,
                move |s, index, _| {
                    if let Some((name, emoji, prompt)) = choices.get(index) {
                        let prior = value(s, "new-bot-name", "");
                        if prior.trim().is_empty()
                            || choices.iter().any(|(label, _, _)| label == prior.trim())
                        {
                            s.edits.insert("new-bot-name".into(), TextEdit::new(name));
                        }
                        s.edits.insert(PURPOSE.into(), TextEdit::new(prompt));
                        s.edits.insert(PRESET_EMOJI.into(), TextEdit::new(emoji));
                    }
                },
            ));
        }
        if team_bot(s) {
            if super::select_open(s, SCOPE) && !s.busy {
                let choices = team_scope_choices(s);
                let chosen = value(s, SCOPE, "");
                let current = choices.iter().position(|(id, _)| *id == chosen);
                let labels: Vec<_> = choices.iter().map(|(_, label)| label.clone()).collect();
                layer.extend(super::select_menu(
                    s,
                    k,
                    SCOPE,
                    &tr("共享给"),
                    &labels,
                    current,
                    HALF,
                    move |s, index, _| {
                        s.edits
                            .insert(SCOPE.into(), TextEdit::new(&choices[index].0));
                    },
                ));
            }
        } else {
            let _ = new_bot_group(s, k, Some(&mut layer));
            let _ = new_bot_approval(s, k, Some(&mut layer));
            if new_bot_provider_choices(s).len() > 1 {
                let _ = new_bot_provider(s, k, Some(&mut layer));
            }
        }
        layer
    } else {
        usage::peek(s, k)
            .into_iter()
            .chain(
                (!super::island_dock::detached(s, super::island_dock::BOT))
                    .then(|| super::bot_intro::peek(s, k, view[1]))
                    .flatten(),
            )
            .chain(
                s.hooks
                    .navigation()
                    .company_stage()
                    .and_then(|c| c.peek_overlay(s, k, view)),
            )
            .collect()
    }
}

fn new_bot_avatar(s: &State, k: &Kit) -> Option<Question> {
    if !s.new_bot_look.editing() {
        return None;
    }
    let disabled = s.busy || s.local_chats.locked();
    let cancel = |s: &mut State| s.new_bot_look.cancel_edit();
    Some(
        super::bot_avatar::Dialog {
            look: &s.new_bot_look,
            choices: super::bot_avatar::Choices::Full("🤖"),
            disabled,
            edit: |s| &mut s.new_bot_look,
            use_robot: |_| {},
            close: cancel,
            buttons: [
                ghost_action(k, "bot-avatar-cancel", "取消", disabled, cancel),
                primary(
                    k,
                    "new-bot-avatar-done",
                    "保存",
                    disabled || !s.new_bot_look.valid(),
                    |s| s.new_bot_look.finish_edit(),
                ),
            ],
            error: s.error.as_deref(),
        }
        .in_place(s, k),
    )
}

pub fn note(line: &str, k: &Kit) -> El {
    text(tr(line))
        .font(crate::theme::font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8)))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

/// `.account-form`: a settings card holding a form, 10pt in.
pub fn card(k: &Kit) -> El {
    crate::theme::card(k).gap(8.0).padding(10.0)
}

/// A settings card of `List divided` rows.
pub fn list(k: &Kit, rows: Vec<El>) -> El {
    list_rows(k, crate::theme::card(k), rows)
}

/// The same rows inside a bubble or a card.
pub(in crate::view) fn inset_list(k: &Kit, rows: Vec<El>) -> El {
    list_rows(k, crate::theme::inset(k), rows)
}

/// A heading and its optional action share the surface and dividers of the rows they name.
pub fn section(k: &Kit, title: &str, action: Option<El>, rows: impl IntoIterator<Item = El>) -> El {
    section_named(k, tr(title), action, rows)
}

/// Already localized, including the unmodified names of Bots and other user data.
pub(in crate::view) fn section_named(
    k: &Kit,
    title: String,
    action: Option<El>,
    rows: impl IntoIterator<Item = El>,
) -> El {
    let face = crate::theme::font(k, 13.0, 600.0);
    // Give flex wrapping the translated title's actual width before it places the actions.
    let width = if action.is_some() {
        rune::text::measure(&title, &[], face, None).0.ceil()
    } else {
        0.0
    };
    let head = settings_line()
        .py(3.0)
        .gaps(4.0, 8.0)
        .flex_wrap()
        .justify_end()
        .child(
            text(title)
                .role("heading")
                .font(face)
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .flex_basis(width)
                .shrink()
                .wrap_anywhere(),
        )
        .children(action.map(El::shrink));
    list_rows(k, crate::theme::card(k), std::iter::once(head).chain(rows))
}

/// Separate rows inside the supplied surface, including a flat inset in a larger form.
pub fn list_rows(k: &Kit, mut card: El, rows: impl IntoIterator<Item = El>) -> El {
    for (index, line) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(crate::theme::hairline(k));
        }
        card = card.child(line);
    }
    card
}

/// The shared row frame, including for fields whose labels are supplied by a reply.
pub(in crate::view) fn settings_line() -> El {
    row().w_full().min_h(32.0).px(10.0).center_y()
}

/// `.settings-row`: a 32pt ListRow, its title on the left and its control at the end.
pub fn settings_row(label: &str, trailing: El, k: &Kit) -> El {
    settings_line()
        .py(3.0)
        .gap(12.0)
        .child(general::label(label, k))
        .child(row().grow(1.0).min_w(0.0).justify_end().child(trailing))
}

/// A settings row that opens something: the whole row is the key, a chevron at its end.
pub(in crate::view) fn open_row<S: 'static>(
    k: &Kit,
    key: impl Into<String>,
    label: &str,
    disabled: bool,
    open: impl Fn(&mut S) + 'static,
) -> El {
    let line = settings_line()
        .py(3.0)
        .gap(12.0)
        .radius(crate::theme::radius::MD)
        .key(key.into())
        .role("button")
        .label(tr(label))
        .focusable(!disabled)
        .disabled(disabled)
        .child(general::label(label, k).grow(1.0).min_w(0.0))
        .child(
            rune::icon(&super::icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        );
    if disabled {
        return line.opacity(0.5);
    }
    super::list_row::states(k, line, false).on_press(move |s: &mut S| open(s))
}

macro_rules! panel_buttons {
    ($($(#[$m:meta])* $name:ident($variant:ident, $size:ident, $def:literal);)*) => {$(
        $(#[$m])*
        pub fn $name(k: &Kit, key: &str, label: &str, disabled: bool, f: impl Fn(&mut State) + 'static) -> El {
            plain(None, k, key, label, ButtonVariant::$variant, ControlSize::$size, disabled, f, $def)
        }
    )*};
}
panel_buttons! {
    action(Neutral, Regular, false);
    /// `action` for a Cancel beside a dialog's primary: the Ghost look of `confirm_dialog`.
    ghost_action(Ghost, Regular, false);
    /// A row's own button: Button size="sm".
    small_action(Neutral, Small, false);
    /// A key on a line of words (a heading, a strip that says what is wrong): the compact key.
    line_action(Neutral, Mini, false);
    small_primary(Submit, Small, false);
    /// A toolbar key beside the page's coloured one: its words, no colour of its own.
    quiet_action(Ghost, Small, false);
    primary(Submit, Regular, false);
    /// `primary` that Return presses too, from any box of its form.
    submit(Submit, Regular, true);
}

/// A small key of the same looks on a page beside the chat: a message being typed keeps the
/// keyboard.
pub(in crate::view) fn beside_chat(
    s: &State,
    k: &Kit,
    variant: ButtonVariant,
    key: &str,
    label: &str,
    disabled: bool,
    f: impl Fn(&mut State) + 'static,
) -> El {
    plain(
        Some(s),
        k,
        key,
        label,
        variant,
        ControlSize::Small,
        disabled,
        f,
        false,
    )
}

/// A page's action key, drawn as the stage's close key is: a glyph on a rounded square, its
/// name said on hover and to readers. The rest of a page's keys are [`quiet_action`]s.
pub fn primary_key(
    k: &Kit,
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    disabled: bool,
    f: impl Fn(&mut State) + 'static,
) -> El {
    let look = super::icon_key::Look::accent().disabled(disabled);
    super::icon_key::icon_key(key, tr(label), glyph, KEY, k, look, f).help(tr(label))
}

/// A key that saves something out (a PDF, a file): the download glyph in the close key's ink,
/// its name on hover. No page writes Export on a key.
pub fn export_key(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    f: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let look = super::icon_key::Look::default().disabled(disabled);
    let e = super::icon_key::icon_key(
        key,
        tr(label),
        &super::icons::DOWNLOAD,
        KEY,
        k,
        look,
        |_| {},
    )
    .help(tr(label));
    if disabled { e } else { e.on_press(f) }
}

/// [`primary_key`] for a press that needs the frame's [`rune::Tx`], such as a file picker.
pub fn primary_key_tx(
    k: &Kit,
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    disabled: bool,
    f: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let e = primary_key(k, key, label, glyph, disabled, |_| {});
    if disabled { e } else { e.on_press(f) }
}

/// An icon key's one size, the stage's close key's: a page's action keys stand beside it.
/// Liquid Glass UI's compact row: every key of a panel row is 32pt tall.
pub const KEY: f32 = 32.0;

/// An icon key on a section or card heading row: compact (`24pt`) so it sits level with the heading.
pub const HEADING_KEY: f32 = 24.0;

/// [`HEADING_KEY`], or a finger's size in a narrow window.
pub(in crate::view) fn heading_key(s: &State) -> f32 {
    if super::island_dock::narrow(s) {
        KEY
    } else {
        HEADING_KEY
    }
}

/// A page toolbar's one height, the icon keys' own: its search and what rides in it line up
/// with the keys beside them.
pub(in crate::view) const TOOLBAR: f32 = KEY;

/// A search `field` carrying at its end, behind a hairline, what narrows the same list.
pub(in crate::view) fn filter_well(k: &Kit, field: El, focused: bool, trailing: Vec<El>) -> El {
    let divided = !trailing.is_empty();
    crate::theme::well(
        k,
        row()
            .h(TOOLBAR)
            .pr(2.0)
            .gap(2.0)
            .center_y()
            .child(field.grow(1.0).min_w(0.0))
            .children(divided.then(|| rune::el().w(0.5).h(16.0).fill(crate::theme::separator(k))))
            // The well already owns the surface. Leave only the filter's
            // label, arrow and focus ring on its side of the divider.
            .children(trailing.into_iter().map(|key| {
                key.fill(rune::Color::TRANSPARENT)
                    .hover(rune::Color::TRANSPARENT)
                    .hover_group()
            })),
        focused,
    )
}

/// A search's clear key stays inside the field. It has no separate raised or pressed face.
pub(super) fn search_clear(
    k: &Kit,
    key: impl Into<String>,
    label: &str,
    disabled: bool,
    clear: impl Fn(&mut State) + 'static,
) -> El {
    super::icon_key::icon_key(
        key,
        tr(label),
        &super::icons::X,
        28.0,
        k,
        super::icon_key::Look::inline().disabled(disabled),
        clear,
    )
    .help(tr(label))
}

/// [`input_well`] as a search: the magnifier first and `trailing` at its end ([`filter_well`]).
pub fn search_well(s: &State, k: &Kit, key: &str, name: &str, trailing: Vec<El>) -> El {
    search_well_with(s, k, key, name, trailing, |input| input)
}

/// A page's search: 300 wide, the whole line on a phone.
pub(crate) fn search_width(s: &State, well: El) -> El {
    let well = well.min_w(0.0).shrink();
    if super::island_dock::narrow(s) {
        well.grow(1.0)
    } else {
        well.w(300.0)
    }
}

fn bound_text_input(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    initial: &str,
    height: f32,
    configure: impl FnOnce(TextInput) -> TextInput,
) -> (El, bool) {
    let current = s
        .edits
        .get(key)
        .cloned()
        .unwrap_or_else(|| TextEdit::new(initial));
    let (edited, init) = (key.to_owned(), initial.to_owned());
    let field = configure(
        TextInput::new(&current)
            .label(tr(name))
            .width(None)
            .height(height)
            .on_edit(move |s: &mut State| {
                s.edits
                    .entry(edited.clone())
                    .or_insert_with(|| TextEdit::new(&init))
            }),
    )
    .plain()
    .build(k);
    #[cfg(target_os = "android")]
    let field = {
        let (held, init) = (key.to_owned(), initial.to_owned());
        field.on_secondary_press(move |s: &mut State, at, _| {
            s.edits
                .entry(held.clone())
                .or_insert_with(|| TextEdit::new(&init));
            super::context_menu::open(s, super::context_menu::Target::Field(held.clone()), at)
        })
    };
    (field, current.focused)
}

/// [`search_well`], the field set up further: what Enter does, say.
pub fn search_well_with(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    trailing: Vec<El>,
    configure: impl FnOnce(TextInput) -> TextInput,
) -> El {
    let (field, focused) = bound_text_input(s, k, key, name, "", TOOLBAR, |input| {
        configure(input)
            .placeholder(tr(name))
            .leading_icon(&super::icons::SEARCH)
    });
    filter_well(k, field, focused, trailing).key(format!("field-{key}"))
}

#[allow(clippy::too_many_arguments)]
fn plain(
    beside: Option<&State>,
    k: &Kit,
    key: &str,
    label: &str,
    variant: ButtonVariant,
    size: ControlSize,
    disabled: bool,
    f: impl Fn(&mut State) + 'static,
    default: bool,
) -> El {
    let key_el = crate::theme::Button::new(tr(label))
        .variant(variant)
        .control_size(size)
        .disabled(disabled)
        .on_press(f);
    let key_el = match beside {
        Some(s) => key_el.build_beside_chat(s, k),
        None => key_el.build(k),
    }
    .key(key);
    // A row of its own, so a column does not stretch it.
    row().child(if default {
        key_el.default_button()
    } else {
        key_el
    })
}

pub fn field(s: &State, k: &Kit, key: &str, name: &str, initial: &str) -> El {
    field_with(s, k, key, name, initial, |input| input)
}

/// Return in a company form submits that form, while the chat beside it can keep taking input.
pub fn on_submit(
    enabled: bool,
    f: impl Fn(&mut State) + 'static,
) -> impl Fn(&mut State, &mut rune::Tx) {
    move |s, tx| {
        if enabled && !tx.key_repeat() {
            f(s);
        }
    }
}

pub fn field_with(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    initial: &str,
    configure: impl FnOnce(TextInput) -> TextInput,
) -> El {
    super::field::field(
        k,
        tr(name),
        false,
        input_well(s, k, key, name, initial, configure),
    )
}

pub fn input_well(
    s: &State,
    k: &Kit,
    key: &str,
    name: &str,
    initial: &str,
    configure: impl FnOnce(TextInput) -> TextInput,
) -> El {
    let (field, focused) = bound_text_input(s, k, key, name, initial, 32.0, configure);
    let mut state = crate::theme::Field::new(focused);
    if let Some(edit) = s.edits.get(key) {
        state = super::field::state(s, key, edit);
    }
    crate::theme::well_state(k, field, state).key(format!("field-{key}"))
}

pub fn value(s: &State, key: &str, fallback: &str) -> String {
    s.edits
        .get(key)
        .map(|edit| edit.text.clone())
        .unwrap_or_else(|| fallback.to_owned())
}

/// Opens the native OS folder dialog on desktop platforms and passes the chosen folder to `apply`.
pub fn pick_folder(
    s: &mut State,
    tx: &mut rune::Tx,
    title: &str,
    apply: impl FnOnce(&mut State, std::path::PathBuf) + 'static,
) {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture && s.file_picker.is_none() {
        let future = super::file_dialog(s, tx, |picker| picker.set_title(tr(title)).pick_folder());
        crate::view::composer_attachments::native_picker(
            s,
            tx,
            async move { future.await.map(|folder| vec![folder.path().to_path_buf()]) },
            move |s, folders| {
                if let Some(folder) = folders.into_iter().next() {
                    apply(s, folder);
                }
            },
        );
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let _ = (s, tx, title, apply);
}

pub(super) fn tools_menu(s: &State) -> super::menu::Menu {
    composer_tools(s)
}

/// Escape inside the sheet: first puts away a question or card the page asked, then the sheet.
pub fn step_back(s: &mut State) -> bool {
    if vault::dismiss_personal_form(s) {
        return true;
    }
    if general::avatar_editor_open(s) {
        if !s.busy {
            general::clear_avatar_editor(s);
        }
        return true;
    }
    if s.panel.as_deref() == Some("bot-settings") && super::bot_details::step_back_panel(s) {
        return true;
    }
    if s.panel.as_deref() == Some("bot-menu") && s.bot_menu.moving {
        s.bot_menu.moving = false;
        s.bot_menu.confirm_delete_group = None;
        return true;
    }
    if s.panel.as_deref() == Some(routines::PAGE) && routines::step_back(s) {
        return true;
    }
    if active_page(s) == Some("providers") {
        let has_provider_confirm = s.edits.keys().any(|key| {
            key.starts_with("vendor-confirm-")
                || key.starts_with("provider-confirm-")
                || key == "vendor-sync-open"
        });
        if has_provider_confirm {
            if !s.busy {
                s.edits.retain(|key, _| {
                    !key.starts_with("vendor-confirm-")
                        && !key.starts_with("provider-confirm-")
                        && key != "vendor-sync-open"
                });
            }
            return true;
        }
        if s.edits.remove(super::SELECT_OPEN).is_some() {
            return true;
        }
        if s.edits.remove("providers-open").is_some() {
            providers::clear_node_edits(s);
            return true;
        }
    }
    if s.panel.as_deref() == Some(storage::PAGE)
        && s.with_hooks(|h, s| h.navigation().primary_server_step_back(s))
    {
        return true;
    }
    if s.backup_delete_confirm.is_some()
        || s.backup_import_confirm.is_some()
        || s.backup_export_confirm.is_some()
    {
        if !s.backup_busy {
            s.backup_delete_confirm = None;
            storage::clear_transfer(s);
        }
        return true;
    }
    let before = s.edits.len();
    let had_budget_edit = std::mem::take(&mut s.usage.budget_editing);
    if had_budget_edit {
        s.usage.budget_error = None;
    }
    appearance::close_colour_card(s);
    s.with_hooks(|h, s| h.navigation().team_put_away_questions(s));
    s.edits.remove(storage::PICKED);
    s.edits.remove(super::SELECT_OPEN);
    connections::put_away_questions(s) || had_budget_edit || s.edits.len() != before
}

fn leave_settings_page(s: &mut State, next_panel: Option<&str>) {
    if next_panel != Some("appearance") {
        general::clear_avatar_editor(s);
        appearance::close_colour_card(s);
    }
    s.edits.remove(super::SELECT_OPEN);
    if next_panel != Some(storage::PAGE) {
        storage::clear_transfer(s);
        s.edits.remove(storage::PICKED);
        s.backup_delete_confirm = None;
        s.with_hooks(|h, s| h.navigation().primary_server_clear(s));
    }
    // The company's own providers page has no panel: what opens over it leaves its form alone.
    if s.panel.as_deref() == Some("providers") && next_panel != Some("providers") {
        providers::clear_node_edits(s);
    }
    if s.panel.as_deref() == Some(routines::PAGE) && next_panel != Some(routines::PAGE) {
        routines::close(s);
    }
    if s.panel.as_deref() == Some(vault::PERSONAL_PAGE) && next_panel != Some(vault::PERSONAL_PAGE)
    {
        vault::discard_personal(s);
    }
    if matches!(s.panel.as_deref(), Some("mail" | "mail-card")) && s.panel.as_deref() != next_panel
    {
        s.mail.hide();
    }
    if s.panel.as_deref() == Some(OWNED_TEAMS_PAGE) && next_panel != Some(OWNED_TEAMS_PAGE) {
        s.with_hooks(|h, s| h.navigation().team_cards_put_away(s));
        choose_owned_team_settings(s, None);
    }
}

pub fn close(s: &mut State) {
    match s.panel.as_deref() {
        Some("emoji-picker") => return super::emoji_picker::close(s),
        Some("room") => return super::room::close(s),
        Some(super::repositories::PICKER) => return super::repositories::reset(s),
        Some("composer-model") => s.model_menu = Default::default(),
        Some("mail") => s.mail.hide(),
        Some(super::mail::CARD) => return super::mail::close_card(s),
        Some(super::space::CARD) => return super::space::close_card(s),
        Some("content") => return super::content::close(s),
        Some(super::connector_widget::pull::CARD) => {
            return super::connector_widget::pull::close(s);
        }
        Some(super::connector_widget::notion::CARD) => {
            return super::connector_widget::notion::close(s);
        }
        Some(super::connector_widget::calendar::CARD) => {
            return super::connector_widget::calendar::close(s);
        }
        Some("account" | "appearance") => s.with_hooks(|h, s| h.session().account_reset(s)),
        Some(OWNED_TEAMS_PAGE) => {
            s.with_hooks(|h, s| h.navigation().team_cards_put_away(s));
            choose_owned_team_settings(s, None);
        }
        Some("providers") => providers::clear_node_edits(s),
        Some(vault::PERSONAL_PAGE) => vault::discard_personal(s),
        Some(routines::PAGE) => routines::close(s),
        Some("search") => s.close_search(),
        Some("bot-settings") => super::bot_details::close_panel(s),
        Some("bot-menu") => {
            s.bot_menu.moving = false;
            s.bot_menu.confirm_delete_group = None;
        }
        Some("message-tools") => s.message_menu = None,
        Some(super::conversation::SEND_MENU) => s.menu_at = None,
        Some(super::conversation::THREAD_MENU) => s.thread_tools = None,
        Some(super::island_dock::MENU) => return super::island_dock::close_popup(s),
        Some(super::connector_widget::pull::BOT_MENU) => {
            return super::connector_widget::pull::close_bot_menu(s);
        }
        Some(super::context_menu::PANEL) => {
            s.context_menu = None;
            s.menu_at = None;
            s.panel = s.menu_over.take();
            return;
        }
        Some(super::conversation::CLOSE_THREAD_PANEL) => {
            if s.busy {
                return;
            }
            s.closing_thread = None;
        }
        Some("new-bot") => {
            if s.local_chats.locked() {
                return;
            }
            s.local_chats.close();
            s.new_bot_look = Default::default();
            // A name and a purpose typed by hand are there the next time; Cancel drops them.
            let templates = new_bot_templates(s);
            s.edits.retain(|key, words| match key.as_str() {
                "new-bot-name" => templates.iter().all(|(name, ..)| *name != words.text),
                PURPOSE => templates.iter().all(|(.., purpose)| *purpose != words.text),
                key => !key.starts_with("new-bot-"),
            });
            s.edits.remove(super::SELECT_OPEN);
        }
        _ => {}
    }
    // A widget menu does not own the card's pending edits or confirmation.
    if s.panel.is_some() && s.popouts.top().is_some() && !super::popout::has_sheet(s) {
        s.panel = None;
        return;
    }
    // A question left open goes with the sheet, so Escape never has a hidden one to put away.
    leave_settings_page(s, None);
    step_back(s);
    s.panel = None;
    s.edits.remove("settings-mobile-reading");
    if s.panel.is_none() {
        super::bot_details::sync_side_bot(s);
    }
}

pub fn open_account(s: &mut State) {
    let status = s.hooks.policy().account_status_path;
    open(s, "account", status);
}

pub const BILLING_PAGE: &str = "billing";
pub const OWNED_TEAMS_PAGE: &str = "owned-teams";
pub const OWNED_TEAMS: &str = "/desktop-setup/teams";

pub fn owned_team_nodes_path(id: &str) -> String {
    format!("{OWNED_TEAMS}/{}/nodes", crate::composition::encode(id))
}

pub fn reads_owned_team_nodes(path: &str) -> bool {
    path.strip_prefix(OWNED_TEAMS)
        .and_then(|tail| tail.strip_prefix('/'))
        .and_then(|tail| tail.strip_suffix("/nodes"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub fn remove_owned_team_from_directory(directory: &mut Value, id: &str) {
    if let Some(teams) = directory["teams"].as_array_mut() {
        teams.retain(|team| team["id"] != id);
    }
    if directory["current"] == id {
        directory["current"] = Value::Null;
    }
}

pub fn manages_owned_teams(s: &State) -> bool {
    s.team()
        .is_none_or(|team| team["user"] == "owner" && team["guest"] != true)
}

pub(super) fn shows_owned_team_management(s: &State) -> bool {
    s.hooks.policy().shows_owned_team_management
        && (s
            .panel_cache
            .get(OWNED_TEAMS)
            .and_then(|directory| directory["teams"].as_array())
            .is_some_and(|teams| !teams.is_empty())
            || s.hooks.navigation().has_team_billing(s))
}

pub fn open_owned_teams(s: &mut State) {
    super::stage::close(s);
    s.panel_cache.remove(OWNED_TEAMS);
    open(s, OWNED_TEAMS_PAGE, Some(OWNED_TEAMS));
}

pub fn choose_owned_team_settings(s: &mut State, id: Option<String>) {
    s.with_hooks(|h, s| h.navigation().set_owned_team_settings(s, id));
}

/// The first-run server chooser opens available teams and lets the owner resume a reserved deletion.
pub(crate) fn owned_team_rows(
    k: &Kit,
    directory: &Value,
    busy: bool,
    select: fn(&mut State, Option<String>),
    retry_deletion: fn(&mut State, String, bool),
) -> El {
    let mut rows = Vec::new();
    for team in directory.list("teams") {
        let (Some(id), Some(name)) = (team["id"].as_str(), team["name"].as_str()) else {
            continue;
        };
        let online = team["host"]["online"] == true;
        let deleting = team["deleting"] == true;
        // Touch and keyboard never see the tooltip, so a greyed Connect says why in the row too.
        let status = (!online && !deleting).then(|| tr(owned_team_server_status(team)));
        let title = super::copy(name, k).max_lines(1).help(name.to_owned());
        let words = match &status {
            // Read whole: several languages have no room for it beside the name on a phone.
            Some(status) => super::titled_or_under(
                title,
                text(status)
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap(),
            ),
            None => title.grow(1.0).min_w(0.0),
        };
        if deleting {
            let key = format!("owned-team-retry-deletion-{id}");
            let id = id.to_owned();
            // The relay reserves the team only after the initial deletion was confirmed.
            let action = (!super::quota::PHONE).then(|| {
                small_action(k, &key, "删除团队", busy, move |s| {
                    retry_deletion(s, id.clone(), online)
                })
            });
            rows.push(
                row()
                    .w_full()
                    .min_h(32.0)
                    .center_y()
                    .gap(8.0)
                    .padding(8.0)
                    .child(words)
                    .children(action),
            );
        } else {
            let disabled = busy || !online;
            let id = id.to_owned();
            let mut line = row()
                .key(format!("owned-team-open-{id}"))
                .role("button")
                .label(name.to_owned())
                .focusable(!disabled)
                .disabled(disabled)
                .w_full()
                .min_h(32.0)
                .center_y()
                .gap(8.0)
                .padding(8.0)
                .radius(crate::theme::radius::MD)
                .child(words)
                .child(
                    rune::icon(&super::icons::CHEVRON_RIGHT, 14.0)
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                );
            if !online {
                line = line.help(tr(owned_team_server_status(team)));
            }
            rows.push(if disabled {
                line.opacity(0.5)
            } else {
                super::list_row::states(k, line, false)
                    .on_press(move |s: &mut State| select(s, Some(id.clone())))
            });
        }
    }
    list(k, rows)
}

pub(crate) fn confirm_offline_team_removal(
    s: &State,
    k: &Kit,
    name: &str,
    cancel: impl Fn(&mut State) + 'static,
    accept: impl Fn(&mut State) + 'static,
) -> El {
    use super::confirm_dialog::Confirm;
    let title = t("删除「{0}」？", &[name]);
    let details = tr(
        "团队服务器现在连不上，上面的资料不会被清空，需要你自己到那台机器上删除。这个团队会从账号里删除，无法恢复。",
    );
    Confirm::ask(
        k,
        (&title, &details, &tr("删除团队")),
        (
            "onboarding-team-delete-cancel",
            "onboarding-team-delete-confirm",
        ),
        (true, false, false),
    )
    .alert(s, k, cancel, accept)
}

pub fn owned_team_server_status(team: &Value) -> &'static str {
    if team["host"].is_null() {
        "未连接服务器"
    } else if team["host"]["online"] == true {
        "在线"
    } else {
        "团队服务器不在线"
    }
}

pub(crate) fn owned_team_server_settings(
    s: &State,
    k: &Kit,
    directory: &Value,
    busy: bool,
    refresh: fn(&mut State),
) -> Option<El> {
    let id = s.hooks.navigation().owned_team_settings(s)?;
    let team = directory["teams"]
        .as_array()?
        .iter()
        .find(|team| team["id"] == id && team["deleting"] != true)?;
    let name = team["name"].as_str().unwrap_or_default();
    let host = &team["host"];
    let replace = !host.is_null();
    let back = super::icon_button(
        "owned-team-settings-back",
        tr("返回"),
        &super::icons::ARROW_LEFT,
        28.0,
        k,
        |s| {
            choose_owned_team_settings(s, None);
        },
    );
    let refresh = super::icon_button_off(
        "owned-team-server-refresh",
        tr("刷新"),
        &super::icons::REFRESH,
        28.0,
        k,
        busy,
        refresh,
    );
    Some(
        col()
            .w_full()
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(back)
                    .child(super::copy(name, k).grow(1.0).min_w(0.0))
                    .child(refresh),
            )
            .child(settings_row(
                "团队服务器",
                row()
                    .center_y()
                    .flex_wrap()
                    .gap(6.0)
                    .children(
                        host["name"]
                            .as_str()
                            .map(|name| super::copy(super::server_display_name(name), k)),
                    )
                    .child(text(tr(owned_team_server_status(team))).color(k.c.text_muted)),
                k,
            ))
            .child(owned_team_server_binding(s, k, id, replace)),
    )
}

pub fn owned_team_server_binding(s: &State, k: &Kit, id: &str, replace: bool) -> El {
    use super::copy_field::copy_field;
    let explanation = |message| super::copy(tr(message), k).color(k.c.text_muted);
    col()
        .w_full()
        .gap(16.0)
        .child(
            card(k)
                .child(general::label("团队 ID", k))
                .child(copy_field(
                    s,
                    k,
                    &format!("owned-team-id-{id}"),
                    "团队 ID",
                    id,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(heading(
                    k,
                    if replace {
                        "更换服务器"
                    } else {
                        "绑定服务器"
                    },
                    None,
                ))
                .child(
                    card(k)
                        .key("owned-team-server-binding-card")
                        .children(replace.then(|| {
                            explanation(
                                "先备份并停止旧服务器，再在新服务器恢复该团队的数据。团队 ID 保持不变。",
                            )
                        }))
                        .child(super::field::field(
                            k,
                            tr("服务器配置"),
                            false,
                            copy_field(
                                s,
                                k,
                                "owned-team-server-config",
                                "服务器配置",
                                &format!("GENMUBOT_TEAM_COMPANY={id}"),
                            ),
                        ))
                        .child(super::field::field(
                            k,
                            tr("登录命令"),
                            false,
                            copy_field(
                                s,
                                k,
                                "owned-team-server-login",
                                "登录命令",
                                "docker compose run --rm --no-deps entry team login",
                            ),
                        ))
                        .child(super::field::field(
                            k,
                            tr("启动命令"),
                            false,
                            copy_field(
                                s,
                                k,
                                "owned-team-server-start",
                                "启动命令",
                                "docker compose up -d",
                            ),
                        )),
                ),
        )
}

pub fn open_personal_vault(s: &mut State) {
    if vault::personal_available(s) {
        open(s, vault::PERSONAL_PAGE, Some(vault::PERSONAL_PATH));
    }
}

pub fn open(s: &mut State, panel: &str, path: Option<&str>) {
    leave_settings_page(s, Some(panel));
    if panel == vault::PERSONAL_PAGE && super::stage::shows(s, super::stage::COMPANY) {
        super::stage::close(s);
    }
    if panel == "providers"
        && s.with_hooks(|h, s| {
            h.navigation()
                .company_stage()
                .is_some_and(|c| c.open_providers(s))
        })
    {
        return;
    }
    s.edits.remove(super::sidebar::SIGN_OUT_CONFIRM);
    s.mail.cancel_assistant();
    s.with_hooks(|h, s| h.navigation().account_leave_team(s));
    s.with_hooks(|h, s| {
        if h.session().account_active(s) != (panel == "account")
            || (s.panel.as_deref() == Some("appearance")) != (panel == "appearance")
        {
            h.session().account_reset(s);
        }
    });
    if panel == "mail" {
        super::mail::open_settings(s);
    }
    if panel == storage::PAGE {
        s.dispatch(Action::ReadPanel("/settings".into()));
        if s.team().is_none() {
            s.dispatch(Action::ReadPanel(storage::BACKUPS.into()));
        }
    }
    if panel == storage::PAGE && storage::personal_desktop(s) {
        s.with_hooks(|h, s| h.navigation().on_surface_opened(s, storage::PAGE));
    }
    s.with_hooks(|h, s| h.navigation().team_cards_put_away(s));
    choose_owned_team_settings(s, None);
    super::bot_intro::dismiss(s);
    super::popout::show(s, panel);
    // What went wrong on the last page is not this one's to show.
    s.error = None;
    s.edits
        .insert("settings-mobile-reading".into(), TextEdit::new("on"));
    if panel == "providers" {
        s.dispatch(Action::ReadPanel("/computers".into()));
    }
    if panel == BILLING_PAGE {
        s.with_hooks(|h, s| h.navigation().billing_read(s));
    } else if let Some(path) = path {
        s.dispatch(Action::ReadPanel(path.to_string()));
        if panel == "providers"
            && cfg!(any(target_os = "macos", target_os = "windows"))
            && !s.panel_cache.contains_key(crate::model::USAGE_LIMITS)
        {
            s.dispatch(Action::ReadPanel(crate::model::USAGE_LIMITS.into()));
        }
    } else if panel == "appearance" {
        s.with_hooks(|h, s| h.navigation().on_surface_opened(s, "appearance"));
    }
}

fn title(panel: &str) -> &str {
    match panel {
        "account" => "订阅",
        OWNED_TEAMS_PAGE => "管理团队",
        "appearance" => "外观",
        "providers" => "模型供应商",
        vault::PERSONAL_PAGE => "保险箱",
        "usage" => "用量",
        routines::PAGE => "定时任务",
        super::conversation::READINESS_PANEL => "检查开发环境",
        super::conversation::COMPUTER_GRANTS_PANEL => super::conversation::COMPUTER_GRANTS_TITLE,
        "mail" => "邮箱",
        "about" => "关于",
        storage::PAGE => "存放位置",
        BILLING_PAGE => "账单",
        screen::PAGE => "远程屏幕",
        _ => "通用",
    }
}

pub(super) fn is_settings_page(page: &str) -> bool {
    matches!(
        page,
        "settings"
            | "appearance"
            | "providers"
            | vault::PERSONAL_PAGE
            | "mail"
            | "account"
            | "about"
            | storage::PAGE
            | BILLING_PAGE
            | OWNED_TEAMS_PAGE
    )
}

type BackAction = (&'static str, fn(&mut State));

pub fn subpage_back(s: &State, page: &str, _narrow: bool) -> Option<BackAction> {
    let (key, back): (_, fn(&mut State)) = match page {
        routines::PAGE => (routines::back_key(s), routines::close_form),
        "providers" => (providers::back_key(s), |s| {
            providers::close_more_menu(s);
            s.edits.remove("providers-open");
        }),
        _ => return s.hooks.navigation().panel_back(s, page),
    };
    key.map(|key| (key, back))
}

/// Above the scroll view, so an error stays visible when the form is far down the page.
pub fn page_alert(s: &State, k: &Kit, padding: f32) -> Option<El> {
    s.error.as_ref().map(|error| {
        el().w_full()
            .px(padding)
            .pb(8.0)
            .child(super::notice::danger(k, error))
    })
}

/// The sheet occupies the modal's own size; its content alone scrolls.
pub fn panel(s: &State, k: &Kit, width: f32) -> El {
    let page = s.panel.as_deref().unwrap_or("settings");
    if page == "search" {
        return search::panel(s, k);
    }
    if page == "emoji-picker" {
        return super::emoji_picker::panel(s, k, width);
    }
    if page == super::conversation::CLOSE_THREAD_PANEL {
        return super::conversation::close_thread_panel(s, k);
    }
    if page == "message-tools" {
        return super::timeline::tools_panel(s, k);
    }
    if page == "bot-settings" {
        return super::bot_details::panel_with_width(s, k, width);
    }
    if page == "bot-menu" {
        return super::bot_menu::panel(s, k);
    }
    if page == "room" {
        return super::room::panel(s, k);
    }
    if page == "new-bot" {
        return asking(new_bot(s, k), new_bot_avatar(s, k));
    }
    let mobile = width <= 760.0;
    let viewport = width / crate::theme::zoom(s);
    // The desktop shows Manage teams on its own, also when a narrow window opens it from
    // settings. Phones keep it inside settings.
    let desktop_teams =
        page == OWNED_TEAMS_PAGE && !cfg!(any(target_os = "ios", target_os = "android"));
    let settings = is_settings_page(page)
        && !desktop_teams
        && (mobile || !matches!(page, "account" | OWNED_TEAMS_PAGE));
    let entries = if settings && !mobile {
        settings_entries(s, false)
    } else {
        Vec::new()
    };
    let nav_width = if entries.is_empty() {
        0.0
    } else {
        super::nav_width(k, 176.0, entries.iter().map(|entry| entry.1))
    };
    let pane_width = if mobile {
        viewport
    } else {
        760.0_f32.min(viewport - 40.0) - if settings { nav_width + 0.5 } else { 0.0 }
    };
    let mut header = row()
        .key("settings-page-header")
        .w_full()
        .h(44.0)
        .pr(8.0)
        .gap(4.0)
        .center_y();
    // A page under the account page goes back one page; the phone's list is the top one.
    let under = subpage_back(s, page, mobile);
    header = header.pl(if mobile || under.is_some() { 8.0 } else { 20.0 });
    if under.is_some() || (mobile && settings) {
        header = header.child(super::icon_button(
            under.map_or("settings-back", |(key, _)| key),
            tr(if under.is_some() {
                "返回"
            } else {
                "设置页面列表"
            }),
            &super::icons::ARROW_LEFT,
            28.0,
            k,
            move |s: &mut State| {
                if let Some((_, back)) = under {
                    return back(s);
                }
                leave_settings_page(s, None);
                s.with_hooks(|h, s| {
                    if h.navigation().account_plan_page(s) {
                        h.session().account_reset(s);
                    }
                });
                s.edits.remove("settings-mobile-reading");
            },
        ));
    }
    let page_title = if page == "providers" {
        providers::header_title(s).unwrap_or_else(|| tr(title(page)))
    } else {
        tr(
            match s
                .hooks
                .navigation()
                .account_header_title(s)
                .filter(|_| page == "account")
            {
                Some(account_title) => account_title,
                None if page == screen::PAGE && screen::for_bot(s) => "终端",
                None if page == screen::PAGE && screen::for_virtual(s) => "虚拟浏览器",
                None if page == routines::PAGE => {
                    routines::form_title(s).unwrap_or_else(|| title(page))
                }
                None => title(page),
            },
        )
    };
    let title = text(page_title)
        .font(crate::theme::title_font(s, k))
        .color(k.c.text_base)
        // The window is dragged by its title.
        .unselectable()
        .grow(1.0);
    let usage_sheet = if mobile {
        viewport
    } else {
        (viewport - 40.0).min(usage::sheet(s))
    };
    header = if page == "usage" {
        let compact = usage_sheet < usage::SHEET;
        header
            .child(title.min_w(0.0).max_lines(1).truncate())
            .children(usage::scan_status(s, k, compact))
            .children(usage::page_tabs(s, k, usage_sheet))
    } else {
        header.child(title.min_w(0.0).max_lines(1).truncate())
    };
    // A window with room past the narrow sheet can widen it; a phone's is the screen already.
    if page == "usage" && !mobile && width / crate::theme::zoom(s) - 40.0 > usage::SHEET + 40.0 {
        let (label, glyph) = usage::wide_key(s);
        header = header.child(super::icon_button(
            "usage-wide",
            label,
            glyph,
            28.0,
            k,
            usage::toggle_wide::<State>,
        ));
    }
    if page == vault::PERSONAL_PAGE && vault::personal_available(s) {
        header = header.child(vault::personal_tools(s, k, pane_width < 520.0));
    }
    if page == "providers" {
        header = header.children(providers::computer_select(s, k));
    }
    if page == screen::PAGE && !mobile {
        header = header.child(super::full_key(s, k));
    }
    if page == routines::PAGE {
        header = header.child(routines::header_actions(s, k));
    }
    header = header.child(super::icon_button(
        "panel-close",
        tr(if settings {
            "关闭设置"
        } else {
            "关闭面板"
        }),
        &super::icons::X,
        28.0,
        k,
        close,
    ));
    let body_inset = if mobile { 12.0 } else { 20.0 };
    let usage_width = (usage_sheet - 2.0 * body_inset).max(1.0);
    let mut routine_footer = None;
    let content = match page {
        "account" => s.hooks.navigation().account_page(s, k),
        OWNED_TEAMS_PAGE => s.hooks.navigation().team_cards_page(s, k, mobile),
        "appearance" => appearance(
            s,
            k,
            pane_width - 2.0 * body_inset - super::parts::SCROLL_ROOM,
            !mobile,
        ),
        "providers" => providers(s, k, mobile),
        vault::PERSONAL_PAGE => vault::personal_page(s, k),
        // Less .panel-body's padding on both sides.
        "usage" => usage::panel(s, k, usage_width),
        "about" => about(s, k),
        super::conversation::READINESS_PANEL => s
            .bots
            .iter()
            .find(|bot| bot["id"].as_str() == s.selected.as_deref() && crate::model::chat_only(bot))
            .and_then(|bot| super::bot_details::development_readiness(s, k, bot))
            .unwrap_or_else(|| note("暂无记录", k)),
        super::conversation::COMPUTER_GRANTS_PANEL => {
            super::bot_details::team_computer_grants(s, k)
        }
        storage::PAGE => storage::page(s, k),
        BILLING_PAGE => s.hooks.navigation().billing_page(s, k),
        screen::PAGE => screen::page(s, k),
        routines::PAGE => match routines::builder(s, k) {
            // Stacked fields can fill more than a phone screen. Scroll just the
            // fields so the actions stay reachable above the keyboard.
            Some((body, actions)) if mobile => {
                routine_footer = Some(actions);
                body
            }
            Some((body, actions)) => body.child(actions),
            None => routines::list(s, k),
        },
        "mail" => super::mail::settings_panel(s, k),
        _ => general(s, k),
    };
    let page_content = col()
        .key("settings-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(header)
        .children(
            ((page != "usage" || s.usage.error.as_deref() != s.error.as_deref())
                && !(page == "appearance" && general::avatar_editor_open(s)))
            .then(|| page_alert(s, k, if mobile { 12.0 } else { 20.0 }))
            .flatten(),
        );
    let page_content = if page == "usage" {
        page_content.children(usage::ranges(s, k, usage_width).map(|line| line.px(body_inset)))
    } else {
        page_content
    };
    // The Stripe page is a native view over its slot: it fills the page and scrolls by itself.
    let paying = (page == "account")
        .then(|| s.hooks.navigation().account_pay_page(s, k, mobile))
        .flatten();
    let page_content = page_content.child(paying.unwrap_or_else(|| {
        let body = col()
            .key("panel-body")
            .w_full()
            .pt(if mobile { 4.0 } else { 2.0 })
            .px(body_inset)
            .pb(if mobile { 16.0 } else { 20.0 })
            .gap(16.0)
            .child(content);
        // The remote terminal takes the sheet's whole height; a shorter sheet still scrolls
        // to the rest, since the body never gets smaller than its content.
        let body = if page == screen::PAGE {
            body.grow(1.0)
        } else {
            body
        };
        let question = match page {
            "providers" => providers::question(s, k),
            routines::PAGE => routines::question(s, k),
            "appearance" => general::avatar_editor(s, k),
            _ => None,
        };
        let mut scroll = col()
            .key("settings-page-scroll")
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(body);
        if page == routines::PAGE && s.routines.form.is_some() {
            scroll = scroll.on_layout_tx(routines::reveal_missing);
        }
        asking(super::parts::dialog_scroll(k, scroll), question)
    }));
    let page_content = page_content.children(routine_footer.map(|actions| {
        col()
            .key("routines-form-actions")
            .w_full()
            .child(crate::theme::hairline(k))
            .child(actions.px(body_inset).py(8.0))
    }));
    // Small print at the card's lower right, under whatever the page scrolls.
    let page_content = page_content.children(
        (page == "account")
            .then(|| s.hooks.navigation().account_legal(s, k))
            .flatten(),
    );
    if !settings {
        return page_content.key("settings-sheet");
    }
    if mobile {
        let pane = if s
            .edits
            .get("settings-mobile-reading")
            .is_some_and(|e| e.text == "on")
        {
            super::motion::settings_page(s, page, page_content, 14.0)
        } else {
            super::motion::settings_page(
                s,
                "index",
                settings_nav(s, page, k, true, settings_entries(s, true)),
                -14.0,
            )
        };
        col().key("settings-sheet").w_full().h_full().child(pane)
    } else {
        let page_content = super::motion::settings_page(s, page, page_content, 0.0);
        row()
            .key("settings-sheet")
            .min_h(0.0)
            .child(settings_nav(s, page, k, false, entries).w(nav_width))
            // .settings-nav's border-right.
            .child(el().w(0.5).h_full().fill(crate::theme::separator(k)))
            .child(page_content)
    }
}

type NavEntry = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static rune::Icon,
);

fn settings_entries(s: &State, mobile: bool) -> Vec<NavEntry> {
    let mut personal: Vec<NavEntry> = Vec::new();
    // On a desktop the Genmu account opens from the avatar's menu; a team member has none.
    if s.hooks.policy().shows_account_entry && mobile && s.team().is_none() {
        personal.push(("account", "订阅", Some("/genmu"), &super::icons::CARD));
    }
    let handheld = cfg!(any(target_os = "ios", target_os = "android"));
    if s.hooks.policy().shows_owned_team_management
        && mobile
        && (handheld || super::island_dock::narrow(s))
        && manages_owned_teams(s)
        && (s.team().is_some() || shows_owned_team_management(s))
    {
        personal.push((
            OWNED_TEAMS_PAGE,
            "管理团队",
            Some(OWNED_TEAMS),
            &icons::USERS_GROUP,
        ));
    }
    personal.push((
        "settings",
        "通用",
        Some("/settings"),
        &super::icons::SLIDERS_HORIZONTAL,
    ));
    personal.push(("appearance", "外观", None, &icons::PALETTE));
    if s.hooks.navigation().billing_available(s) {
        personal.push((BILLING_PAGE, "账单", None, &icons::FILE_TEXT));
    }
    if s.team().is_none() {
        personal.push(("providers", "模型供应商", Some("/providers"), &icons::BOXES));
    }
    if vault::personal_available(s) {
        personal.push((
            vault::PERSONAL_PAGE,
            "保险箱",
            Some(vault::PERSONAL_PATH),
            &icons::SHIELD_CHECK,
        ));
    }
    personal.push(("mail", "邮箱", None, &icons::MAIL));
    // Downloads and the primary's own folder: a desktop's.
    if cfg!(not(any(target_os = "ios", target_os = "android"))) {
        personal.push((storage::PAGE, "存放位置", None, &super::icons::ARCHIVE));
    }
    personal.push(("about", "关于", Some("/settings"), &icons::BOT));
    personal
}

fn settings_nav(s: &State, current: &str, k: &Kit, mobile: bool, entries: Vec<NavEntry>) -> El {
    let mut nav = col()
        .w_full()
        .h_full()
        .gap(1.0)
        .key("settings-navigation")
        .role("navigation")
        .label(tr("设置页面"))
        .padding(if mobile { 12.0 } else { 8.0 })
        .pt(if mobile { 8.0 } else { 10.0 })
        .fill(if mobile {
            rune::Color::TRANSPARENT
        } else {
            crate::theme::tint(k)
        });
    let heading = text(tr("设置"))
        .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
        .color(k.c.text_base)
        .pl(8.0)
        .pt(if mobile { 17.0 } else { 5.0 })
        .pb(11.0);
    nav = nav.child(if mobile {
        row()
            .w_full()
            .gap(8.0)
            .items_start()
            .child(heading.grow(1.0))
            .child(
                super::icon_button(
                    "panel-close",
                    tr("关闭设置"),
                    &super::icons::X,
                    28.0,
                    k,
                    close,
                )
                .mt(8.0),
            )
    } else {
        heading
    });

    let mut deferred_about = None;
    for (page, name, path, glyph) in entries {
        if mobile && page == "about" {
            deferred_about = Some((page, name, path, glyph));
            continue;
        }
        nav = nav.child(super::nav_choice(
            super::nav_row(
                k,
                format!("settings-{page}"),
                &tr(name),
                glyph,
                current == page && !mobile,
                if mobile { MOBILE_ROW } else { 32.0 },
            )
            .role("button"),
            move |s, _| {
                let selected = (page == "providers").then(|| s.providers_page());
                open(s, page, selected.as_deref().or(path));
            },
        ));
    }
    if mobile {
        let mobile_entries: Vec<_> = super::sidebar::ENTRIES
            .iter()
            .filter(|entry| {
                super::sidebar::has_entry(s, entry.0) && !matches!(entry.0, "account" | "settings")
            })
            .collect();
        if !mobile_entries.is_empty() {
            nav = nav.child(
                text(tr("工作台"))
                    .font(crate::theme::font(k, 12.0, 500.0))
                    .color(k.c.text_muted)
                    .px(8.0)
                    .pt(10.0)
                    .pb(2.0),
            );
        }
        // What the desktop's avatar menu holds besides these pages: a phone, or a narrow desktop
        // window, has no such menu.
        for &&(id, name, _) in &mobile_entries {
            nav = nav.child(
                super::nav_row(
                    k,
                    format!("settings-{id}"),
                    &tr(name),
                    super::sidebar::entry_icon(id),
                    false,
                    MOBILE_ROW,
                )
                .role("button")
                .disabled(super::sidebar::entry_off(s, id))
                .on_press(move |s: &mut State| super::sidebar::open_entry(s, id)),
            );
            if id == "usage" {
                nav = nav.child(
                    super::nav_row(
                        k,
                        "settings-routines",
                        &tr("定时任务"),
                        &icons::CALENDAR_CLOCK,
                        false,
                        MOBILE_ROW,
                    )
                    .role("button")
                    .disabled(!s.ready)
                    .on_press(routines::open),
                );
            }
        }
        let has_tail = deferred_about.is_some()
            || providers::cli_upgrade(s).is_some()
            || super::sidebar::can_sign_out(s);
        if !mobile_entries.is_empty() && has_tail {
            nav = nav.child(col().w_full().py(6.0).child(crate::theme::hairline(k)));
        }
        if let Some((page, name, path, glyph)) = deferred_about {
            nav = nav.child(super::nav_choice(
                super::nav_row(
                    k,
                    format!("settings-{page}"),
                    &tr(name),
                    glyph,
                    false,
                    MOBILE_ROW,
                )
                .role("button"),
                move |s, _| open(s, page, path),
            ));
        }
        if let Some((title, ready)) = providers::cli_upgrade(s) {
            nav = nav.child(
                super::nav_row(
                    k,
                    "settings-cli-upgrade",
                    &title,
                    &super::icons::DOWNLOAD,
                    false,
                    MOBILE_ROW,
                )
                .role("button")
                .disabled(!ready)
                .on_press(providers::start_cli_upgrade),
            );
        }
        // And what the avatar's menu ends with.
        if super::sidebar::can_sign_out(s) {
            nav = nav.child(
                super::nav_row(
                    k,
                    "settings-signout",
                    &super::sidebar::sign_out_name(s),
                    &super::icons::LOG_OUT,
                    false,
                    MOBILE_ROW,
                )
                .role("button")
                .disabled(!s.ready || s.busy)
                .on_press(super::sidebar::sign_out),
            );
        }
    }
    // A team admin's list runs past a short screen or window: it scrolls.
    super::parts::bare_dialog_scroll(
        k,
        nav.min_h(0.0).scroll(ScrollSpec {
            stick_bottom: false,
        }),
    )
}

/// A phone's settings rows are a finger tall.
pub const MOBILE_ROW: f32 = 40.0;

/// Between a form's rows and the hairlines that part them.
pub(in crate::view) const FORM_GAP: f32 = 4.5;

/// The new-bot dialog: one card of fields, a link to start from local chats at its foot, and
/// Cancel / Create on the footer shelf.
fn new_bot(s: &State, k: &Kit) -> El {
    let name = value(s, "new-bot-name", "");
    // Only an active import owns the draft. A different save still blocks submission.
    let draft_locked = s.local_chats.locked();
    let locked = s.busy || draft_locked;
    // The face leads the dialog: it is what tells one Bot from the next everywhere else.
    let mut face = el()
        .key("new-bot-avatar")
        .role("button")
        .label(tr("选择 Bot 头像"))
        .help(tr("选择 Bot 头像"))
        .focusable(!locked)
        .disabled(locked)
        .expanded(s.new_bot_look.editing())
        .size(NEW_BOT_FACE, NEW_BOT_FACE)
        .radius(crate::theme::radius::LG)
        .focus_halo(k, crate::theme::radius::LG)
        .child(crate::art::avatar(
            s,
            &s.new_bot_look.preview(&value(s, PRESET_EMOJI, "🤖")),
            NEW_BOT_FACE,
            k.dark,
        ))
        .child(
            crate::theme::raise_on(
                k,
                row()
                    .size(28.0, 28.0)
                    .center()
                    .radius(crate::theme::radius::PILL),
                // Opaque: it lies over the face.
                crate::theme::neutral_25(k),
            )
            .child(rune::icon(&icons::PENCIL, 14.0).color(k.c.icon_base))
            .absolute(NEW_BOT_FACE - 28.0, NEW_BOT_FACE - 28.0)
            .a11y_hidden(),
        )
        .on_press(|s: &mut State| s.new_bot_look.begin_edit());
    if locked {
        face = face.opacity(0.45);
    }
    let name_field = input_well(s, k, "new-bot-name", "Bot 名称", "", |input| {
        input.placeholder(tr("名称")).disabled(draft_locked)
    });
    let purpose = s.edits.get(PURPOSE).cloned().unwrap_or_default();
    let purpose_field = col()
        .gap(4.0)
        .child(
            super::parts::Textarea::new(&purpose)
                .label(tr("这个 Bot 要帮你做什么？"))
                .placeholder(tr(PURPOSE_EXAMPLE))
                .rows(3)
                .disabled(draft_locked)
                .on_edit(|s: &mut State| s.edits.entry(PURPOSE.to_owned()).or_default())
                .build(k)
                .key("field-new-bot-purpose"),
        )
        .children(
            (purpose.text.chars().count() > 4000)
                .then(|| super::field::field_error(k, tr("内容不能超过 4000 字"))),
        );
    // The template in use is the one whose words are in the box below.
    let template = new_bot_templates(s)
        .into_iter()
        .find(|(_, _, words)| *words == purpose.text)
        .map(|(name, _, _)| name);
    let mut picks = vec![new_bot_select(
        k,
        &icons::FILE_TEXT,
        PRESET,
        "模板",
        template.as_deref(),
        super::select_open(s, PRESET),
        locked,
    )];
    let mut more = Vec::new();
    let team = team_bot(s);
    let scope = if team { selected_team_scope(s) } else { None };
    if team {
        let private = !s.edits.contains_key(SHUT);
        let start_private = s.edits.contains_key(START_PRIVATE);
        // What a switch does to who can read a chat is in its tooltip.
        let toggle = |key: &str, title: &str, hint: &str, on: bool, flag: &'static str| {
            super::list_row::switch_row(k, key, tr(title), on, locked, move |s| {
                s.toggle_edit_flag(flag);
            })
            .min_h(32.0)
            .px(0.0)
            .help(tr(hint))
        };
        let switches = vec![
            toggle(
                "new-team-bot-private",
                "允许私密聊天",
                "成员可与该 Bot 发起仅本人和管理员可见的私密对话",
                private,
                SHUT,
            ),
            toggle(
                "new-team-bot-start-private",
                "从私密聊天开始",
                "创建后先在仅管理员可见的私密对话中调试",
                start_private,
                START_PRIVATE,
            ),
        ];
        picks.push(new_bot_select(
            k,
            &icons::USERS_GROUP,
            SCOPE,
            "共享给",
            scope.as_ref().map(|(_, label)| label.as_str()),
            super::select_open(s, SCOPE),
            s.busy,
        ));
        more.extend(team_scope_retry(s, k));
        more.push(super::divided(k, switches).gap(FORM_GAP));
    }
    if !team {
        let new_group = (value(s, "new-bot-group-id", "") == NEW_GROUP).then(|| {
            input_well(s, k, "new-bot-group-name", "新分组名称", "", |input| {
                input.placeholder(tr("新分组")).disabled(draft_locked)
            })
            .key("new-bot-group-name")
        });
        if new_bot_provider_choices(s).len() > 1 {
            picks.push(new_bot_provider(s, k, None));
        }
        picks.push(new_bot_group(s, k, None));
        picks.push(new_bot_approval(s, k, None));
        more.extend(new_group);
        if crate::capabilities::local_chat_import(s) && s.local_chats.expanded() {
            more.push(super::local_chats::picker(s, k).py(4.0));
        }
    }
    let odd = picks.len() % 2 == 1;
    // Every field says what it is itself, so no names stand beside them.
    let fields = crate::theme::card(k)
        .padding(10.0)
        .gap(8.0)
        .child(name_field)
        .child(purpose_field)
        .child(row().w_full().flex_wrap().gaps(8.0, 8.0).children(
            picks.into_iter().enumerate().map(|(at, pick)| {
                // With an odd number the template has a line of its own, over the pairs.
                let least = if odd && at == 0 {
                    2.0 * NEW_BOT_PICK + 20.0
                } else {
                    NEW_BOT_PICK
                };
                pick.grow(1.0).flex_basis(least).min_w(0.0)
            }),
        ))
        .children(more);
    let body = col()
        .w_full()
        .gap(16.0)
        .child(row().w_full().justify_center().child(face))
        .child(fields);
    // What Create still waits for, first field first.
    let missing = if !s.local_chats.has_picks() && name.trim().is_empty() {
        Some("new-bot-name")
    } else if !team
        && value(s, "new-bot-group-id", "") == NEW_GROUP
        && value(s, "new-bot-group-name", "").trim().is_empty()
    {
        Some("new-bot-group-name")
    } else {
        None
    };
    let create = submit(
        k,
        "create-bot",
        "创建",
        locked
            || !s.ready
            || !s.new_bot_look.valid()
            || (team && scope.is_none())
            || !s.local_chats.ready_to_create(picked_provider(s).as_deref())
            || value(s, PURPOSE, "").chars().count() > 4000,
        move |s| {
            if let Some(key) = missing {
                super::field::ask_for(s, key, |s| s.edits.entry(key.to_owned()).or_default());
                return;
            }
            let name = value(s, "new-bot-name", "").trim().to_owned();
            let purpose = value(s, PURPOSE, "").trim().to_owned();
            let emoji = value(s, PRESET_EMOJI, "🤖");
            if team_bot(s) {
                if !name.is_empty() {
                    let Some((department, _)) = selected_team_scope(s) else {
                        return;
                    };
                    let mut body = Value::Object(s.new_bot_look.changes(&Value::Null));
                    body["name"] = name.into();
                    body["avatar_emoji"] = emoji.into();
                    body["department"] = (department != NOBODY).then_some(department).into();
                    if !purpose.is_empty() {
                        body["purpose"] = purpose.into();
                    }
                    body["private"] = (!s.edits.contains_key(SHUT)).into();
                    if s.edits.contains_key(START_PRIVATE) {
                        body["start_private"] = true.into();
                    }
                    s.with_hooks(|h, s| h.navigation().create_team_bot(s, body));
                }
                return;
            }
            let group = value(s, "new-bot-group-id", "");
            let group = if group == NEW_GROUP {
                // The field takes at most 20 characters.
                let name = value(s, "new-bot-group-name", "");
                Some(crate::model::GroupPick::New(
                    name.trim().chars().take(20).collect(),
                ))
            } else {
                s.groups
                    .iter()
                    .any(|item| item["id"].as_str() == Some(group.as_str()))
                    .then_some(crate::model::GroupPick::Id(group))
            };
            if s.local_chats.has_picks() {
                super::local_chats::submit(s, name, emoji, group, purpose);
            } else if !name.is_empty() {
                let appearance = s.new_bot_look.changes(&Value::Null);
                s.dispatch(Action::CreateBot {
                    name,
                    emoji,
                    appearance,
                    group,
                    approval: picked_approval(s),
                    purpose,
                    provider: picked_provider(s),
                });
            }
        },
    );
    dialog_sheet(
        s,
        k,
        "new-bot-dialog",
        &tr(if team {
            "新建团队 Bot"
        } else {
            "新建 Bot"
        }),
        body,
        (!team && crate::capabilities::local_chat_import(s))
            .then(|| super::local_chats::picker_toggle(s, k))
            .into_iter()
            .chain([row()
                .gap(6.0)
                .child(ghost_action(k, "new-bot-cancel", "取消", locked, |s| {
                    s.edits.retain(|key, _| !key.starts_with("new-bot-"));
                    close(s);
                }))
                .child(create)])
            .collect(),
        Some(close),
    )
}

/// A dialog: the title and × on top, the body scrolling under them, buttons on a well shelf.
pub(in crate::view) fn dialog_sheet(
    s: &State,
    k: &Kit,
    key: &str,
    title: &str,
    body: El,
    buttons: Vec<El>,
    // None in a page's own place: the sheet around it has the close key and says the error.
    close: Option<fn(&mut State)>,
) -> El {
    let empty = buttons.is_empty();
    let footer = row()
        .key(format!("{key}-footer"))
        .w_full()
        .min_h(44.0)
        .px(8.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        .fill(if close.is_some() {
            crate::theme::well_fill(k)
        } else {
            rune::Color::TRANSPARENT
        })
        .children(buttons);
    // In a page's own place the page is already named above.
    let header = close.is_some().then(|| {
        let inset = crate::theme::corner(s, 5) - crate::theme::radius::MD;
        row()
            .key("settings-page-header")
            .w_full()
            .pt(inset)
            .pl(12.0)
            .pr(inset)
            .gap(4.0)
            .center_y()
            .child(
                text(title)
                    .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .children(close.map(|close| {
                super::icon_button_off(
                    "panel-close",
                    tr("关闭面板"),
                    &super::icons::X,
                    28.0,
                    k,
                    s.panel.as_deref() == Some("new-bot") && s.local_chats.locked(),
                    close,
                )
            }))
    });
    col()
        .key(key)
        .label(title)
        .w_full()
        .h_full()
        .children(header)
        .children(close.and_then(|_| page_alert(s, k, 12.0)))
        .child(super::parts::dialog_scroll(
            k,
            col()
                .key("settings-page-scroll")
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .key("panel-body")
                        .w_full()
                        .pt(6.0)
                        .px(12.0)
                        .pb(12.0)
                        .child(body),
                ),
        ))
        .children(
            (!empty)
                .then(|| [crate::theme::hairline(k), footer])
                .into_iter()
                .flatten(),
        )
}

/// What a page shows in its own place, and whether that is an editor.
pub(in crate::view) type Question = (El, bool);

/// A page that asks its question, or opens its editor, in its own place rather than in a second
/// dialog over it. A question is a raised card and the page fades behind it, so what it is about
/// stays in view; an editor takes the whole page. The page keeps its scroll position either way,
/// as the wrapper is always the same.
pub(in crate::view) fn asking(page: El, question: Option<Question>) -> El {
    let page = col()
        .key("page-asking")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(page)
        .opacity(match &question {
            None => 1.0,
            Some((_, false)) => 0.35,
            Some((_, true)) => 0.0,
        });
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(page)
        .children(question.map(|(content, _)| content))
}

/// What [`asking`] shows: a card as tall as it needs, or the whole page for an editor.
pub(in crate::view) fn question(
    s: &State,
    k: &Kit,
    key: &'static str,
    content: El,
    (width, editor): (f32, bool),
    close: impl Fn(&mut State) + 'static,
) -> Question {
    let face = if editor {
        col().h_full().child(content)
    } else {
        crate::theme::surface(
            col().child(content.clip_rounded(crate::theme::corner(s, 7))),
            s,
            k,
            7,
        )
    };
    let layer = row()
        .key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        // An editor brings its own inset.
        .px(if editor { 0.0 } else { 14.0 })
        .center()
        .child(
            face.role("dialog")
                .w(width)
                .max_w_full()
                .max_h_full()
                .transition(super::motion::dialog_fade(s))
                .modal(true, close),
        );
    (layer, editor)
}

/// A small Dialog over the open one.
pub fn stacked(
    s: &State,
    k: &Kit,
    sheet: El,
    height: f32,
    view: [f32; 2],
    close: fn(&mut State),
) -> El {
    stacked_w(s, k, sheet, 400.0, height, view, close)
}

/// A stacked Dialog `width` wide.
pub(in crate::view) fn stacked_w(
    s: &State,
    k: &Kit,
    sheet: El,
    width: f32,
    height: f32,
    view: [f32; 2],
    close: fn(&mut State),
) -> El {
    if super::popout::in_prompt(s) {
        return sheet.role("dialog").w_full().h_full().window_drag();
    }
    let w = width.min(view[0] - 40.0);
    let h = height.min(760.0).min(view[1] - 32.0);
    let label = sheet.label_ref().map(str::to_owned);
    let mut dialog = crate::theme::surface(
        super::clip_inside(sheet, [crate::theme::corner(s, 13); 4]),
        s,
        k,
        13,
    )
    .role("dialog");
    if let Some(title) = label {
        dialog.set_label(title);
    }
    el().key("stacked-dialog-layer")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .child(modal_shade(s, k, Some("stacked-dialog-shade"), view))
        .child(
            dialog
                .size(w, h)
                .transition(super::motion::dialog_fade(s))
                .modal(true, close),
        )
}

/// Keys, ARIA metadata, and dimensions for a modal surface over a blurred scrim.
pub(in crate::view) struct ModalShell {
    pub shade_key: Option<&'static str>,
    pub sheet_key: &'static str,
    pub role: &'static str,
    pub label: String,
    pub width: f32,
    pub height: f32,
    pub fixed_height: bool,
}

pub(super) fn modal_shade(s: &State, k: &Kit, key: Option<&'static str>, bounds: [f32; 2]) -> El {
    let mut base = el().absolute(0.0, 0.0).size(bounds[0], bounds[1]);
    if let Some(key) = key {
        base = base.key(key);
    }
    crate::theme::shade(base, s, k).a11y_hidden()
}

fn modal_surface(
    s: &State,
    k: &Kit,
    body: El,
    shell: ModalShell,
    bounds: [f32; 2],
) -> (El, [f32; 4]) {
    let radius = crate::theme::corner(s, 13);
    let left = (bounds[0] - shell.width) * 0.5;
    let top = if shell.fixed_height {
        (bounds[1] - shell.height) * 0.5
    } else {
        (bounds[1] - shell.height).max(0.0) * 0.5
    };
    let sheet = crate::theme::surface(super::clip_inside(body, [radius; 4]), s, k, 13)
        .corners([radius; 4])
        .key(shell.sheet_key)
        .role(shell.role)
        .label(shell.label)
        .absolute(left, top);
    let sheet = if shell.fixed_height {
        sheet.size(shell.width, shell.height)
    } else {
        sheet.w(shell.width)
    };
    (sheet, [left, top, shell.width, shell.height])
}

/// Container-scoped blurred scrim + centered modal surface.
pub(in crate::view) fn modal_overlay(
    s: &State,
    k: &Kit,
    body: El,
    shell: ModalShell,
    bounds: [f32; 2],
    close: impl Fn(&mut State) + 'static,
) -> El {
    let shade = modal_shade(s, k, shell.shade_key, bounds);
    let (sheet, _) = modal_surface(s, k, body, shell, bounds);
    el().absolute(0.0, 0.0)
        .size(bounds[0], bounds[1])
        .child(shade)
        .child(
            sheet
                .transition(super::motion::dialog_fade(s))
                .modal(true, close),
        )
}

/// Window-level animated scrim + page probe + centered modal surface.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn modal_layer(
    s: &State,
    k: &Kit,
    body: El,
    shell: ModalShell,
    anchor: &str,
    view: [f32; 2],
    reduced: bool,
    close: impl Fn(&mut State) + 'static,
) -> [El; 3] {
    let shade = modal_shade(s, k, shell.shade_key, view);
    let (sheet, rect) = modal_surface(s, k, body, shell, view);
    let sheet = sheet
        .transition(super::motion::anchored_overlay(
            s,
            anchor,
            rect,
            reduced,
            [0.0, 0.0],
        ))
        .modal(true, close);
    [shade, crate::theme::page_probe(s), sheet]
}

/// What stands in the box for what a Bot is for; the dialog's height makes room for its lines.
const PURPOSE_EXAMPLE: &str = "例如：每天整理收件箱，提醒我回复重要的邮件";

/// The new-bot dialog's height, `width` wide: it hugs its content.
pub(super) fn new_bot_height(s: &State, k: &Kit, width: f32) -> f32 {
    let team = team_bot(s);
    let importing = !team && crate::capabilities::local_chat_import(s) && s.local_chats.expanded();
    let inner = width - 24.0 - super::parts::SCROLL_ROOM - 20.0;
    // The example's own lines where they run past three; the well pads them by 11 a side.
    let example = tr(PURPOSE_EXAMPLE);
    let face = crate::theme::font(k, 13.0, 400.0);
    let one = rune::text::measure(&example, &[], face, None).1;
    let lines = rune::text::measure(&example, &[], face, Some(inner - 22.0)).1 / one;
    let purpose = lines.round().max(3.0) * 1.6 * 13.0 * s.font_size.max(12.0) / 14.0 + 16.0;
    let picks = if team {
        2
    } else {
        3 + usize::from(new_bot_provider_choices(s).len() > 1)
    };
    let columns = (((inner + 8.0) / (NEW_BOT_PICK + 8.0)) as usize).clamp(1, picks);
    let mut height =
        NEW_BOT_FACE + 16.0 + 32.0 + 8.0 + purpose + picks.div_ceil(columns) as f32 * (32.0 + 8.0);
    if team {
        height += 8.0 + 2.0 * 32.0 + 2.0 * FORM_GAP + 1.0;
    }
    if importing {
        height += 8.0 + 276.0;
    }
    if value(s, "new-bot-group-id", "") == NEW_GROUP {
        height += 8.0 + 32.0;
    }
    // The title, the shelf and what stands around the card.
    height += 118.0 + (s.font_size - 14.0).max(0.0) * 1.5;
    if s.new_bot_look.editing() {
        let picker = super::bot_avatar::dialog_height(
            &s.new_bot_look,
            width,
            super::bot_avatar::FULL_HEIGHT,
        );
        height = height.max(picker);
    }
    height
}

const PRESET: &str = "new-bot-template";
const PRESET_EMOJI: &str = "new-bot-emoji";

fn new_bot_templates(s: &State) -> Vec<(String, String, String)> {
    let mut templates: Vec<_> = NEW_BOT_PRESETS
        .iter()
        .map(|(title, purpose)| (tr(title), "🤖".into(), tr(purpose)))
        .collect();
    templates.extend(super::market::sheet::bot_templates(s));
    templates
}

pub const TEAM_BOT: &str = "new-bot-team";
/// Its chats are not private: everyone it is shared with talks only in its first conversation.
const SHUT: &str = "new-bot-team-shut";
/// The admin's first chat with it is a tab of their own, which members never see, private or not.
pub(in crate::view) const START_PRIVATE: &str = "new-bot-team-start-private";
/// Who it is shared with: a department, `""` the whole company, else nobody but the admins.
const SCOPE: &str = "new-bot-team-scope";
pub(super) const NOBODY: &str = "\u{0}nobody";

fn team_bot(s: &State) -> bool {
    s.edits.contains_key(TEAM_BOT)
}

pub fn refresh_team_scope(s: &mut State) {
    if let Some(path) = s.hooks.policy().team_org_path
        && s.bot_details.reading.insert(path.into())
    {
        s.bot_details.errors.remove(path);
        s.dispatch(Action::ReadPanel(path.into()));
    }
}

pub(super) fn team_scope_retry(s: &State, k: &Kit) -> Option<El> {
    let path = s.hooks.policy().team_org_path?;
    s.bot_details.errors.contains_key(path).then(|| {
        line_action(k, "team-scope-retry", "重试", s.busy, refresh_team_scope).self_start()
    })
}

fn selected_team_scope(s: &State) -> Option<(String, String)> {
    let chosen = value(s, SCOPE, "");
    team_scope_label(s, &chosen).map(|label| (chosen, label))
}

pub(super) fn team_scope_label(s: &State, scope: &str) -> Option<String> {
    match scope {
        "" => Some(tr("全公司")),
        NOBODY => Some(tr("不共享")),
        _ => team_scope_choices(s)
            .into_iter()
            .find(|(id, _)| id == scope)
            .map(|(_, label)| label.trim_start().to_owned()),
    }
}

pub(super) fn team_scope_choices(s: &State) -> Vec<(String, String)> {
    let company = tr("全公司");
    let nobody = tr("不共享");
    let mut choices = vec![(String::new(), company.clone())];
    if let Some(org) = s
        .hooks
        .policy()
        .team_org_path
        .and_then(|path| s.panel_cache.get(path))
    {
        for (id, mut label) in s.hooks.decorators().department_choices(org) {
            if id.is_empty() || id == NOBODY || label.trim().is_empty() {
                continue;
            }
            if label.trim() == company || label.trim() == nobody {
                label = format!("{}\u{2003}{}", tr("部门"), label.trim());
            }
            choices.push((id, label));
        }
    }
    choices.push((NOBODY.to_owned(), nobody));
    choices
}

/// The new-bot dialog's face, and the least one of its selects is squeezed to before it takes a
/// line of its own.
const NEW_BOT_FACE: f32 = 112.0;
const NEW_BOT_PICK: f32 = 150.0;

/// One of the new-bot dialog's selects: its icon stands for its name, which hovering it and a
/// screen reader still give. With nothing chosen it says the name itself, as a hint.
fn new_bot_select(
    k: &Kit,
    icon: &'static rune::Icon,
    key: &str,
    label: &str,
    shown: Option<&str>,
    open: bool,
    disabled: bool,
) -> El {
    let target = key.to_owned();
    super::select_trigger(
        k,
        row()
            .key(format!("{key}-trigger"))
            .label(tr(label))
            .help(tr(label))
            .a11y_value(shown.unwrap_or_default().to_owned()),
        row()
            .gap(6.0)
            .center_y()
            .child(rune::icon(icon, 16.0).color(k.c.icon_base).a11y_hidden())
            .child(
                text(shown.map_or_else(|| tr(label), str::to_owned))
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(if shown.is_some() {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    })
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            ),
        open,
        disabled,
        move |s| super::toggle_select(s, &target),
    )
}

/// The group choice that makes a new group by the name typed under it.
const NEW_GROUP: &str = "\u{0}new";
pub(super) const PURPOSE: &str = "new-bot-purpose";

const NEW_BOT_PRESETS: [(&str, &str); 4] = [
    (
        "通用助手",
        "帮我处理日常事务、整理资料、拆解任务并给出清晰可执行建议",
    ),
    (
        "代码开发",
        "帮我编写、审查、调试代码，排查问题并给出可靠的工程实现方案",
    ),
    (
        "调研写作",
        "帮我查资料、对比信息、提炼要点，并起草结构清晰的文档和文章",
    ),
    (
        "日程邮件管家",
        "帮我整理邮件和日程，提炼重点待办，并起草简洁得体的回复",
    ),
];

fn new_bot_provider_choices(s: &State) -> Vec<(String, String)> {
    let mut choices = vec![(String::new(), tr("自动"))];
    let data = s.catalogue(None);
    if data["company"] == true {
        return choices;
    }
    let list = data["providers"]
        .as_array()
        .or_else(|| s.boot["providers"].as_array());
    for provider in list.into_iter().flatten() {
        let Some(id) = provider.str_nonempty("id") else {
            continue;
        };
        let available = provider["installed"] != false
            && provider["enabled"] != false
            && provider["signed_in"] == true;
        if id == "gemini" || !available || choices.iter().any(|(existing, _)| existing == id) {
            continue;
        }
        let name = provider.str_nonempty("name").unwrap_or(id);
        choices.push((id.to_owned(), name.to_owned()));
    }
    choices
}

pub(super) fn picked_provider(s: &State) -> Option<String> {
    let chosen = value(s, "new-bot-provider", "");
    (!chosen.is_empty()
        && new_bot_provider_choices(s)
            .iter()
            .any(|(id, _)| id == &chosen))
    .then_some(chosen)
}

fn new_bot_provider(s: &State, k: &Kit, layer: Option<&mut Vec<El>>) -> El {
    let choices = new_bot_provider_choices(s);
    let labels: Vec<_> = choices.iter().map(|(_, label)| label.clone()).collect();
    let chosen = value(s, "new-bot-provider", "");
    let current = choices
        .iter()
        .position(|(id, _)| *id == chosen)
        .unwrap_or(0);
    let shown = labels[current].clone();
    let key = "new-bot-provider";
    let open = super::select_open(s, key);
    let disabled = s.busy || s.local_chats.locked();
    if let Some(layer) = layer {
        if open && !disabled {
            layer.extend(super::select_menu(
                s,
                k,
                key,
                &tr("引擎"),
                &labels,
                Some(current),
                HALF,
                move |s, index, _| {
                    if let Some((id, _)) = choices.get(index) {
                        s.edits.insert("new-bot-provider".into(), TextEdit::new(id));
                    }
                },
            ));
        }
        return el();
    }
    new_bot_select(k, &icons::BOXES, key, "引擎", Some(&shown), open, disabled)
}

const APPROVALS: [&str; 3] = ["ask", "auto", "never"];

pub(super) fn picked_approval(s: &State) -> Option<String> {
    let mode = value(s, "new-bot-approval", "ask");
    (mode != "ask").then_some(mode)
}

fn new_bot_approval(s: &State, k: &Kit, layer: Option<&mut Vec<El>>) -> El {
    let mode = value(s, "new-bot-approval", "ask");
    let labels = vec![tr("每次都问"), tr("自动"), tr("不问")];
    let shown = labels[APPROVALS.iter().position(|m| *m == mode).unwrap_or(0)].clone();
    half_select(
        s,
        k,
        &icons::SHIELD_CHECK,
        "new-bot-approval-select",
        "批准方式",
        labels,
        shown,
        |s, index| {
            s.edits
                .insert("new-bot-approval".into(), TextEdit::new(APPROVALS[index]));
        },
        layer,
    )
}

/// Minimum menu width for New Bot selects so menus size naturally and fit phone viewports.
const HALF: f32 = 183.0;

/// One of the dialog's selects; with `layer` only its open list, mounted there.
#[allow(clippy::too_many_arguments)]
fn half_select(
    s: &State,
    k: &Kit,
    icon: &'static rune::Icon,
    key: &str,
    label: &str,
    labels: Vec<String>,
    shown: String,
    choose: impl Fn(&mut State, usize) + Clone + 'static,
    layer: Option<&mut Vec<El>>,
) -> El {
    let open = super::select_open(s, key);
    let disabled = s.busy || s.local_chats.locked();
    if let Some(layer) = layer {
        if open && !disabled {
            let current = labels.iter().position(|item| item == &shown);
            layer.extend(super::select_menu(
                s,
                k,
                key,
                &tr(label),
                &labels,
                current,
                HALF,
                move |s, index, _| choose(s, index),
            ));
        }
        return el();
    }
    new_bot_select(k, icon, key, label, Some(&shown), open, disabled)
}

fn new_bot_group(s: &State, k: &Kit, layer: Option<&mut Vec<El>>) -> El {
    let mut choices = vec![(String::new(), tr("未分组"))];
    for group in &s.groups {
        let (Some(id), Some(name)) = (group["id"].as_str(), group["name"].as_str()) else {
            continue;
        };
        let label = if choices.iter().any(|(_, label)| label == name) {
            format!("{name}\u{2003}{id}")
        } else {
            name.to_owned()
        };
        choices.push((id.to_owned(), label));
    }
    choices.push((NEW_GROUP.to_owned(), tr("新建分组")));
    let labels: Vec<_> = choices.iter().map(|(_, label)| label.clone()).collect();
    let selected = value(s, "new-bot-group-id", "");
    let shown = choices
        .iter()
        .find(|(id, _)| id == &selected)
        .map_or_else(|| labels[0].clone(), |(_, label)| label.clone());
    half_select(
        s,
        k,
        &icons::FOLDER,
        "new-bot-group",
        "分组",
        labels,
        shown,
        move |s, index| {
            let id = &choices[index].0;
            s.edits.insert("new-bot-group-id".into(), TextEdit::new(id));
            if id == NEW_GROUP {
                let mut name = TextEdit::new("");
                name.focused = true;
                s.edits.insert("new-bot-group-name".into(), name);
            }
        },
        layer,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn mobile(s: &State, _: &mut Cx<State>) -> El {
        panel(s, &crate::theme::for_state(s), 390.0)
            .w_full()
            .h_full()
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn a_background_save_keeps_the_new_bot_draft_editable_without_allowing_submit() {
        let mut state = State {
            ready: true,
            panel: Some("new-bot".into()),
            ..State::default()
        };
        state
            .edits
            .insert("new-bot-group-id".into(), TextEdit::new(NEW_GROUP));
        let mut rt = Runtime::new(state, mobile, (390.0, 820.0), Env::new(false, 1.0));
        rt.frame(0.0);
        for (key, edit) in [
            ("field-new-bot-name", "new-bot-name"),
            ("field-new-bot-purpose", PURPOSE),
            ("new-bot-group-name", "new-bot-group-name"),
        ] {
            tap(&mut rt, key);
            rt.key(rune::Key::Text("A".into()).into());
            rt.frame(0.);
            rt.update(|s, _| s.busy = true);
            rt.frame(0.);
            rt.ime(rune::Ime::Commit("字".into()));
            rt.frame(0.);
            assert_eq!(value(&rt.state, edit, ""), "A字", "{edit}");
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("create-bot") && e.disabled)
            );
            rt.update(|s, _| s.busy = false);
            rt.frame(0.);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("create-bot") && !e.disabled)
        );
    }

    #[test]
    fn empty_mail_settings_keep_add_available_without_an_empty_notice_on_failure() {
        let mut state = State {
            panel: Some("settings".into()),
            ready: true,
            ..State::default()
        };
        state.mail.session = Some(7);
        let mut rt = Runtime::new(state, mobile, (360.0, 700.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "settings-mail");
        assert!(rt.find("mail-settings-empty").is_some());
        rt.update(|s, _| s.mail.error = Some("Mailbox unavailable".into()));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("mail-settings-empty").is_none());
        tap(&mut rt, "mail-settings-add");
        assert!(rt.state.mail.actions.iter().any(|action| matches!(
            action,
            crate::mail_operations::MailAction::CreateMailbox { settings: true }
        )));
    }

    #[test]
    fn opening_mail_from_settings_selects_a_mailbox_and_closing_clears_the_password() {
        let mut state = State {
            panel: Some("settings".into()),
            ready: true,
            islands: vec![
                serde_json::json!({"kind": "widget", "id": "other"}),
                serde_json::json!({"kind": "mail", "id": "mail-1", "name": "合成邮箱"}),
            ],
            ..State::default()
        };
        state.mail.session = Some(7);
        let mut rt = Runtime::new(state, mobile, (390.0, 700.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "settings-mail");
        assert!(rt.find("mail-settings-page").is_some());
        assert!(rt.find("mail-workbench").is_none());
        assert_eq!(rt.state.mail.current.as_deref(), Some("mail-1"));
        assert!(matches!(
            rt.state.mail.actions.front(),
            Some(crate::mail_operations::MailAction::ReadStatus(scope))
                if scope.session == 7 && scope.island == "mail-1"
        ));
        rt.state.mail.login.password = TextEdit::new("synthetic-login-only").secure();
        tap(&mut rt, "panel-close");
        assert!(rt.state.panel.is_none());
        assert!(rt.state.mail.login.password.text.is_empty());
    }

    #[test]
    fn new_bot_presets_prefill_name_and_purpose_and_provider_picker_passes_engine() {
        let mut state = State {
            fixture: true,
            ready: true,
            panel: Some("new-bot".into()),
            boot: serde_json::json!({
                "providers": [
                    {"id": "codex", "name": "Codex", "installed": true, "enabled": true, "signed_in": true},
                    {"id": "claude", "name": "Claude Code", "installed": true, "enabled": true, "signed_in": true},
                    {"id": "cursor", "name": "Cursor", "installed": true, "enabled": true, "signed_in": false},
                    {"id": "gemini", "name": "Gemini", "installed": true, "enabled": true, "signed_in": true}
                ]
            }),
            ..State::default()
        };
        state.edits.insert("new-bot-name".into(), TextEdit::new(""));
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::for_state(s);
                el().w_full()
                    .h_full()
                    .child(new_bot(s, &k).w_full().h_full())
                    .children(overlays(s, &k, [400.0, 560.0]))
            },
            (400.0, 560.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("new-bot-template-trigger").is_some());
        assert_eq!(new_bot_templates(&rt.state).len(), 10);
        assert!(rt.find("new-bot-provider-trigger").is_some());
        assert!(
            new_bot_provider_choices(&rt.state)
                .iter()
                .all(|(id, _)| id != "gemini")
        );

        let (name, emoji, purpose) = new_bot_templates(&rt.state)[4].clone();
        tap(&mut rt, "new-bot-template-trigger");
        tap(&mut rt, "option4");
        assert_eq!(value(&rt.state, "new-bot-name", ""), name);
        assert_eq!(value(&rt.state, PRESET_EMOJI, ""), emoji);
        assert_eq!(value(&rt.state, PURPOSE, ""), purpose);

        // Clicking a preset fills both purpose and empty name.
        tap(&mut rt, "new-bot-template-trigger");
        tap(&mut rt, "option1");
        assert_eq!(value(&rt.state, "new-bot-name", ""), "代码开发");
        assert!(!value(&rt.state, PURPOSE, "").is_empty());

        // Switching to another preset replaces an untouched preset name.
        tap(&mut rt, "new-bot-template-trigger");
        tap(&mut rt, "option0");
        assert_eq!(
            value(&rt.state, "new-bot-name", ""),
            tr(NEW_BOT_PRESETS[0].0)
        );

        // Clicking another preset updates purpose without clobbering a custom name.
        rt.state
            .edits
            .insert("new-bot-name".into(), TextEdit::new("我的研究员"));
        rt.frame(0.0);
        tap(&mut rt, "new-bot-template-trigger");
        tap(&mut rt, "option2");
        assert_eq!(value(&rt.state, "new-bot-name", ""), "我的研究员");
        assert!(value(&rt.state, PURPOSE, "").contains("文档"));

        // Selecting Claude Code passes provider: Some("claude") in CreateBot.
        tap(&mut rt, "new-bot-provider-trigger");
        tap(&mut rt, "option2");
        assert_eq!(picked_provider(&rt.state).as_deref(), Some("claude"));
        tap(&mut rt, "create-bot");
        assert!(
            matches!(
                rt.state.actions.last(),
                Some(Action::CreateBot { name, provider: Some(p), .. })
                    if name == "我的研究员" && p == "claude"
            ),
            "len={} name={:?} provider={:?} rect={:?}",
            rt.state.actions.len(),
            value(&rt.state, "new-bot-name", ""),
            picked_provider(&rt.state),
            rt.find("create-bot"),
        );
    }

    #[test]
    fn new_bot_dropdowns_use_select_menu_glass_without_rune_kit_select() {
        let source = include_str!("panels.rs");
        let code = source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .expect("panels.rs test boundary");
        assert!(
            !code.contains("Select::new"),
            "panels.rs should not construct rune_kit::Select directly"
        );

        let mut state = State {
            panel: Some("new-bot".into()),
            ready: true,
            groups: vec![serde_json::json!({"id": "g1", "name": "研发"})],
            boot: serde_json::json!({
                "providers": [
                    {"id": "codex", "name": "Codex", "installed": true, "enabled": true, "signed_in": true},
                    {"id": "claude", "name": "Claude Code", "installed": true, "enabled": true, "signed_in": true}
                ]
            }),
            ..State::default()
        };
        state.panel_cache.insert(
            "/team/org".into(),
            serde_json::json!({"departments": [{"id": "eng", "name": "工程"}]}),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::for_state(s);
                el().w_full()
                    .h_full()
                    .child(new_bot(s, &k).w_full().h_full())
                    .children(overlays(s, &k, [400.0, 560.0]))
            },
            (400.0, 560.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        for key in [
            "new-bot-group",
            "new-bot-approval-select",
            "new-bot-provider",
        ] {
            tap(&mut rt, &format!("{key}-trigger"));
            assert!(
                crate::view::select_open(&rt.state, key),
                "{key} should open via select_open"
            );
            assert!(
                rt.find(&format!("{key}-content")).is_some(),
                "{key} should render select_menu content"
            );
            assert!(
                rt.find(&format!("{key}-scrim")).is_some(),
                "{key} should render select_menu scrim"
            );
            tap(&mut rt, "option0");
            assert!(!crate::view::select_open(&rt.state, key));
        }
    }

    #[test]
    fn unavailable_department_is_never_the_company_scope() {
        let mut s = State::default();
        assert_eq!(selected_team_scope(&s).unwrap().0, "");
        s.edits.insert(SCOPE.into(), TextEdit::new("removed"));
        assert!(selected_team_scope(&s).is_none());
        s.edits.insert(SCOPE.into(), TextEdit::new(NOBODY));
        assert_eq!(selected_team_scope(&s).unwrap().0, NOBODY);
    }

    #[test]
    fn closing_or_stepping_back_from_new_bot_clears_open_select_menu() {
        let mut state = State {
            panel: Some("new-bot".into()),
            ready: true,
            ..State::default()
        };
        crate::view::toggle_select(&mut state, "new-bot-provider");
        assert!(crate::view::select_open(&state, "new-bot-provider"));
        assert!(step_back(&mut state));
        assert!(!crate::view::select_open(&state, "new-bot-provider"));
        assert_eq!(state.panel.as_deref(), Some("new-bot"));

        crate::view::toggle_select(&mut state, "new-bot-team-scope");
        assert!(crate::view::select_open(&state, "new-bot-team-scope"));
        close(&mut state);
        assert!(state.panel.is_none());
        assert!(!crate::view::select_open(&state, "new-bot-team-scope"));
        assert!(!state.edits.contains_key(crate::view::SELECT_OPEN));
    }

    #[test]
    fn settings_navigation_has_no_duplicate_icons() {
        let mut state = State {
            ready: true,
            boot: serde_json::json!({
                "account": {"email": "owner@example.com"},
                "team_accounts": [{"id": "t1", "name": "研发"}],
                "billing": {"available": true},
                "vault": {"available": true},
                "capabilities": {"remote_screen": true}
            }),
            ..State::default()
        };
        state.panel_cache.insert(
            "/providers".into(),
            serde_json::json!({
                "cli_updates": {"available": true, "updates": [{"id": "codex"}]}
            }),
        );
        for mobile in [false, true] {
            let mut seen = std::collections::HashMap::<&'static str, String>::new();
            for (page, name, _, glyph) in settings_entries(&state, mobile) {
                if let Some(prev) = seen.insert(glyph.name, format!("{page}({name})")) {
                    panic!(
                        "duplicate settings icon {} in mobile={mobile}: {prev} and {page}({name})",
                        glyph.name
                    );
                }
            }
            if mobile {
                for &(id, name, _) in crate::view::sidebar::ENTRIES.iter().filter(|entry| {
                    crate::view::sidebar::has_entry(&state, entry.0)
                        && !matches!(entry.0, "account" | "settings")
                }) {
                    let glyph = crate::view::sidebar::entry_icon(id);
                    if let Some(prev) = seen.insert(glyph.name, format!("{id}({name})")) {
                        panic!(
                            "duplicate mobile settings icon {}: {prev} and {id}({name})",
                            glyph.name
                        );
                    }
                    if id == "usage"
                        && let Some(prev) =
                            seen.insert(icons::CALENDAR_CLOCK.name, "routines(定时任务)".into())
                    {
                        panic!(
                            "duplicate mobile settings icon {}: {prev} and routines",
                            icons::CALENDAR_CLOCK.name
                        );
                    }
                }
                if let Some(prev) =
                    seen.insert(crate::view::icons::DOWNLOAD.name, "cli-upgrade".into())
                {
                    panic!(
                        "duplicate mobile settings icon {}: {prev} and cli-upgrade",
                        crate::view::icons::DOWNLOAD.name
                    );
                }
                if let Some(prev) = seen.insert(crate::view::icons::LOG_OUT.name, "signout".into())
                {
                    panic!(
                        "duplicate mobile settings icon {}: {prev} and signout",
                        crate::view::icons::LOG_OUT.name
                    );
                }
            }
        }
    }

    #[test]
    fn close_delegates_content_panel_and_team_new_bot_height_clamps_small_font() {
        let mut s = State {
            panel: Some("content".into()),
            content_status: Some("loading".into()),
            content_link: Some("https://example.com".into()),
            ..State::default()
        };
        close(&mut s);
        assert!(s.panel.is_none());
        assert!(s.content_status.is_none());
        assert!(s.content_link.is_none());

        let mut below_min_font = State {
            font_size: 8.0,
            ..State::default()
        };
        below_min_font
            .edits
            .insert(TEAM_BOT.into(), TextEdit::new("on"));
        let mut min_font = State {
            font_size: 12.0,
            ..State::default()
        };
        min_font.edits.insert(TEAM_BOT.into(), TextEdit::new("on"));
        let width = crate::view::bot_avatar::SHEET_W;
        assert_eq!(
            new_bot_height(
                &below_min_font,
                &crate::theme::for_state(&below_min_font),
                width
            ),
            new_bot_height(&min_font, &crate::theme::for_state(&min_font), width)
        );
    }

    #[test]
    fn new_bot_templates_preserve_the_full_starter_and_use_one_control_at_any_width() {
        let s = State::default();
        let k = crate::theme::for_state(&s);
        let templates = new_bot_templates(&s);
        assert_eq!(templates[4].0, tr("每日简报助手"));
        assert_eq!(templates[4].1, "📰");
        assert!(!templates[4].2.is_empty());
        assert!(new_bot_height(&s, &k, 200.) >= new_bot_height(&s, &k, 400.));
    }

    #[test]
    fn settings_step_back_and_leave_page_clear_overlays_and_guard_busy_states() {
        let mut s = State {
            ready: true,
            panel: Some("appearance".into()),
            ..State::default()
        };
        s.edits
            .insert("general-avatar-open".into(), TextEdit::new("on"));
        s.edits.insert("general-avatar".into(), TextEdit::new("😀"));
        s.busy = true;
        // While busy, Escape is consumed without dismissing the avatar editor.
        assert!(step_back(&mut s));
        assert!(general::avatar_editor_open(&s));
        s.busy = false;
        assert!(step_back(&mut s));
        assert!(!general::avatar_editor_open(&s));

        // Providers: Escape dismisses confirmation first, then providers-open.
        s.panel = Some("providers".into());
        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));
        s.edits
            .insert("provider-confirm-logout-claude".into(), TextEdit::new("on"));
        assert!(step_back(&mut s));
        assert!(!s.edits.contains_key("provider-confirm-logout-claude"));
        assert!(s.edits.contains_key("providers-open"));
        assert!(step_back(&mut s));
        assert!(!s.edits.contains_key("providers-open"));

        // Backup busy blocks Escape from clearing backup confirmation dialogs.
        s.panel = Some(storage::PAGE.into());
        s.backup_import_confirm = Some("/tmp/a.age".into());
        s.backup_busy = true;
        assert!(step_back(&mut s));
        assert!(s.backup_import_confirm.is_some());
        s.backup_busy = false;
        assert!(step_back(&mut s));
        assert!(s.backup_import_confirm.is_none());

        // Opening storage keeps cached storage::PATH instead of evicting it.
        s.panel_cache
            .insert(storage::PATH.into(), serde_json::json!({"path": "/keep"}));
        open(&mut s, storage::PAGE, None);
        assert_eq!(s.panel_cache[storage::PATH]["path"], "/keep");

        // Opening providers fetches /computers and clears prior storage state.
        s.actions.clear();
        s.edits
            .insert(storage::PICKED.into(), TextEdit::new("/tmp/next"));
        open(&mut s, "providers", Some("/providers"));
        assert!(!s.edits.contains_key(storage::PICKED));
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == "/computers"))
        );
    }

    #[test]
    fn closing_another_card_keeps_a_half_typed_provider_form() {
        let mut s = State {
            ready: true,
            panel: Some("search".into()),
            ..State::default()
        };
        s.edits
            .insert("vendor-key-acme".into(), TextEdit::new("half a key"));
        close(&mut s);
        assert!(s.panel.is_none());
        assert_eq!(s.edits["vendor-key-acme"].text, "half a key");
        s.panel = Some("providers".into());
        close(&mut s);
        assert!(!s.edits.contains_key("vendor-key-acme"));
    }

    #[test]
    fn mobile_settings_index_suppresses_page_overlays() {
        let mut s = State {
            ready: true,
            panel: Some("appearance".into()),
            ..State::default()
        };
        s.edits
            .insert("custom-theme".into(), TextEdit::new("#3a4fd1"));
        let k = crate::theme::for_state(&s);
        // Without settings-mobile-reading on mobile width, overlays must not float over the index.
        assert!(overlays(&s, &k, [390.0, 844.0]).is_empty());
        // With settings-mobile-reading on, the colour card overlay renders.
        s.edits
            .insert("settings-mobile-reading".into(), TextEdit::new("on"));
        assert!(!overlays(&s, &k, [390.0, 844.0]).is_empty());
    }

    #[test]
    fn team_scope_choices_avoids_slash_separator() {
        let mut s = State::default();
        s.panel_cache.insert(
            "/team/org".into(),
            serde_json::json!({"departments": [{"id": "d1", "name": "全公司"}]}),
        );
        for (_, label) in team_scope_choices(&s) {
            assert!(
                !label.contains(" / "),
                "unexpected slash separator: {label}"
            );
        }
    }

    #[test]
    fn usage_shows_offline_notice_instead_of_spinner_and_disables_budget_when_offline() {
        let s = State {
            ready: false,
            panel: Some("usage".into()),
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| usage::panel(s, &crate::theme::for_state(s), 520.0),
            (560.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("usage-offline").is_some());
        assert!(rt.find("usage-loading").is_none());

        rt.update(|s, _| s.usage.storage = true);
        rt.frame(0.0);
        assert!(rt.find("usage-storage-offline").is_some());
        assert!(rt.find("usage-storage-loading").is_none());

        // With a cached report while offline, budget edit button is disabled.
        rt.update(|s, _| {
            s.usage.storage = false;
            s.usage.report = serde_json::json!({
                "days": 30,
                "priced": true,
                "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 1.0}
            });
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("usage-budget-edit") && e.disabled)
        );
    }
}
