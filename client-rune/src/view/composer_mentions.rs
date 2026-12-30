use super::*;
use crate::composition::{
    self, Choice, ChoiceKind, MentionContext, PickEffect, Scope, Selection, Trigger,
};
use rune::{Key, KeyEvent, Tx};
use std::collections::HashSet;
use std::rc::Rc;

fn selection(s: &State) -> Selection {
    Selection {
        start: s.composer.anchor,
        end: s.composer.focus,
    }
}

fn enabled(s: &State) -> bool {
    s.ready && !s.busy && s.panel.is_none() && s.composer.preedit().is_none()
}

fn current(s: &State) -> Option<Trigger> {
    if !enabled(s) {
        return None;
    }
    s.mention_picker
        .current(&s.composer.text, selection(s), &s.composition_scope()?)
}

fn bot<'a>(s: &'a State, scope: &Scope) -> Option<&'a Value> {
    s.bots
        .iter()
        .find(|bot| bot["id"] == scope.conversation.bot)
}

fn values(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn connector_values<'a>(s: &'a State, bot: Option<&Value>) -> &'a [Value] {
    let catalogue = match bot.and_then(crate::model::team_connectors_for) {
        Some(path) => s.panel_cache.get(&path),
        None => Some(s.panel_cache.get("/connectors").unwrap_or(&s.boot)),
    };
    catalogue.map_or(&[], |value| {
        values(value.get("connectors").unwrap_or(value))
    })
}

fn workspace_search_available(s: &State, bot: &Value) -> bool {
    files_enabled(s) && composition::has_files(bot)
}

fn fuzzy_parent_dir(path: &str) -> String {
    path.rsplit_once(['/', '\\'])
        .map(|(dir, _)| dir.replace('\\', "/"))
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| tr("工作目录"))
}

fn matching_fuzzy_listing<'a>(
    s: &'a State,
    called: &Trigger,
) -> Option<&'a composition::WorkspaceListing> {
    s.mention_listing.as_ref().filter(|listing| {
        listing.scope == called.scope
            && listing.path.strip_prefix(composition::SEARCH_PREFIX) == Some(called.query.as_str())
    })
}

fn clear_mention_loading(s: &mut State) {
    s.mention_listing = None;
    if s.mention_loading {
        s.mention_loading = false;
        s.mention_read = s.mention_read.wrapping_add(1);
    }
    s.mention_picker.clear_requested();
}

fn fuzzy_file_choices(s: &State, bot: &Value, called: &Trigger) -> Vec<Choice> {
    if !workspace_search_available(s, bot)
        || s.mention_picker.folder.is_some()
        || called.query.is_empty()
    {
        return Vec::new();
    }
    let Some(listing) = matching_fuzzy_listing(s, called) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for file in &listing.entries {
        if file["directory"] == true {
            continue;
        }
        let (Some(name), Some(path)) = (file["name"].as_str(), file["path"].as_str()) else {
            continue;
        };
        let size = file["size_bytes"].as_u64().unwrap_or(0);
        if !composition::workspace_path(path, false) || size > composition::MAX_FILE_BYTES {
            continue;
        }
        let id = format!("file:{path}");
        if !seen.insert(id.clone()) {
            continue;
        }
        hits.push(Choice {
            id,
            title: name.into(),
            source: fuzzy_parent_dir(path),
            kind: ChoiceKind::File {
                path: path.into(),
                size,
            },
        });
    }
    hits
}

pub(in crate::view) fn choices(s: &State, called: &Trigger) -> Vec<Choice> {
    let Some(bot) = bot(s, &called.scope) else {
        return Vec::new();
    };
    if let Some(folder) = space_folder(s) {
        return space_choices(s, &called.query, folder);
    }
    let bot_id = &called.scope.conversation.bot;
    let providers = s.catalogue(Some(bot_id));
    let providers =
        if s.stale_chat_models(bot_id) || (!s.moves_bots() && providers["company"] != true) {
            &Value::Null
        } else {
            providers
        };
    let connectors = connector_values(s, Some(bot));
    let refs = s.selected_references();
    let mut rows = composition::choices(
        called,
        &MentionContext {
            scope: &called.scope,
            bot,
            people: bot["members"].is_array().then_some(s.bots.as_slice()),
            providers: values(&providers["providers"]),
            vendors: values(&providers["vendors"]),
            company_models: providers["company"] == true,
            connectors,
            islands: &s.islands,
            mentions: refs.mentions.as_ref(),
            files_enabled: files_enabled(s),
        },
        s.mention_picker.folder.as_deref(),
        s.mention_listing.as_ref(),
    );
    let space = tr("资料空间");
    if files_enabled(s)
        && s.mention_picker.folder.is_none()
        && [space.as_str(), "space"]
            .iter()
            .any(|label| label.to_lowercase().contains(&called.query))
    {
        let at = usize::from(
            rows.first()
                .is_some_and(|row| row.kind == ChoiceKind::WorkspaceRoot),
        );
        rows.insert(
            at,
            Choice {
                id: "space".into(),
                title: space,
                source: tr("文件"),
                kind: ChoiceKind::SpaceFolder {
                    path: String::new(),
                },
            },
        );
    }
    let fuzzy = fuzzy_file_choices(s, bot, called);
    if !fuzzy.is_empty() {
        let fuzzy_ids: HashSet<&str> = fuzzy.iter().map(|row| row.id.as_str()).collect();
        rows.retain(|row| !fuzzy_ids.contains(row.id.as_str()));
        let mut merged = Vec::with_capacity(fuzzy.len() + rows.len());
        merged.extend(fuzzy);
        merged.extend(rows);
        return merged;
    }
    rows
}

fn space_folder(s: &State) -> Option<&str> {
    s.mention_picker
        .space
        .as_deref()
        .filter(|_| files_enabled(s))
}

fn space_choices(s: &State, query: &str, folder: &str) -> Vec<Choice> {
    let mut rows = Vec::new();
    let trail = super::space::trail_of(s, folder);
    if let Some((_, name)) = trail.last() {
        rows.push(Choice {
            id: "space-parent".into(),
            title: tr("上一级"),
            source: trail
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(" › "),
            kind: ChoiceKind::SpaceFolder {
                path: folder.rsplit_once('/').map_or("", |(up, _)| up).into(),
            },
        });
        if !super::space::fixed_folder(s, folder) {
            rows.push(Choice {
                id: "space-whole".into(),
                title: tr("整个文件夹"),
                source: name.clone(),
                kind: ChoiceKind::SpaceItem {
                    path: folder.into(),
                    name: name.clone(),
                    folder: true,
                },
            });
        }
    }
    let items = super::space::mention_items(s, folder).and_then(Result::ok);
    for item in items.into_iter().flatten() {
        let (Some(path), Some(name)) = (item["path"].as_str(), item["name"].as_str()) else {
            continue;
        };
        let title = super::space::title(&item);
        let folder = item["kind"] == "folder";
        if !folder
            && (item["fixed"] == true
                || item["size"].as_u64().unwrap_or(0) as usize > crate::attachments::MAX_FILE_BYTES)
            || ![title.as_str(), name]
                .iter()
                .any(|label| label.to_lowercase().contains(query))
        {
            continue;
        }
        rows.push(Choice {
            id: format!("space:{path}"),
            source: tr(if folder { "文件夹" } else { "文件" }),
            kind: if folder {
                ChoiceKind::SpaceFolder { path: path.into() }
            } else {
                ChoiceKind::SpaceItem {
                    path: path.into(),
                    name: name.into(),
                    folder: false,
                }
            },
            title,
        });
    }
    rows
}

fn files_enabled(s: &State) -> bool {
    s.attachments_ready()
        && !s.attachment_busy()
        && s.selected_attachments().len() < crate::attachments::MAX_DRAFT_FILES
}

pub(crate) fn sync(s: &mut State) {
    super::sync_dev_context(s);
    let Some(scope) = s.composition_scope() else {
        clear_mention_loading(s);
        return;
    };
    let selection = selection(s);
    let enabled = enabled(s);
    sync_slash(s, &scope, selection, enabled);
    let called = s
        .mention_picker
        .observe(&s.composer.text, Some(selection), &scope, enabled);
    let Some(called) = called else {
        clear_mention_loading(s);
        return;
    };
    if let Some(folder) = space_folder(s).map(str::to_owned) {
        clear_mention_loading(s);
        super::space::for_mention(s, &folder, false);
        return;
    }
    let Some(bot) = bot(s, &scope) else {
        clear_mention_loading(s);
        return;
    };
    if !workspace_search_available(s, bot) {
        clear_mention_loading(s);
        return;
    }
    if s.mention_picker.folder.is_none() && !called.query.is_empty() {
        let search_path = format!("{}{}", composition::SEARCH_PREFIX, called.query);
        let loaded = s
            .mention_listing
            .as_ref()
            .is_some_and(|listing| listing.scope == scope && listing.path == search_path);
        let loading = s.mention_loading && s.mention_picker.is_requested(&scope, &search_path);
        if !loaded && !loading {
            s.mention_picker.set_requested(scope, search_path);
            s.queue_mention_search(&called.query);
        }
        return;
    }
    let path = s.mention_picker.folder.clone().unwrap_or_default();
    let loaded = s
        .mention_listing
        .as_ref()
        .is_some_and(|listing| listing.scope == scope && listing.path == path);
    let loading = s.mention_loading && s.mention_picker.is_requested(&scope, &path);
    if !loaded && !loading {
        s.mention_picker.set_requested(scope, path.clone());
        s.queue_mention_files(path);
    }
}

fn choose(s: &mut State, called: &Trigger, choice: &Choice) {
    if current(s).as_ref() != Some(called) {
        return;
    }
    let refs = s.selected_references();
    let picked = match composition::pick(
        &called.scope,
        called,
        choice,
        &s.composer.text,
        refs.mentions.as_ref(),
    ) {
        Ok(picked) => picked,
        Err(error) => {
            s.error = Some(error);
            return;
        }
    };
    s.composer.set_selection(called.start, called.end);
    s.composer.insert(&picked.draft[called.start..picked.caret]);
    s.composer_edited();
    match picked.effect {
        PickEffect::Browse(path) => {
            s.mention_picker.open_folder(path.clone());
            s.mention_picker
                .set_requested(called.scope.clone(), path.clone());
            s.queue_mention_files(path);
        }
        PickEffect::AttachWorkspace { path, size, .. } => s.queue_workspace_file(path, size),
        PickEffect::BrowseSpace(path) => {
            s.mention_picker.open_space(path.clone());
            super::space::for_mention(s, &path, true);
        }
        PickEffect::AttachSpace { path, name, folder } => {
            super::space::to_chat(s, &path, &name, folder);
        }
        PickEffect::Mentions(mentions) => s.set_mentions(Some(mentions)),
        PickEffect::Text => {}
    }
    let enabled = enabled(s);
    let selection = selection(s);
    s.mention_picker
        .observe(&s.composer.text, Some(selection), &called.scope, enabled);
}

fn popup_nav_key(event: &KeyEvent, accept_tab: bool) -> Option<&Key> {
    let plain = !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.shift;
    let nav = matches!(event.key, Key::Up | Key::Down | Key::Enter | Key::Escape)
        || (accept_tab && event.key == Key::Tab);
    (plain && nav).then_some(&event.key)
}

pub(in crate::view) fn key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(nav) = popup_nav_key(event, true) else {
        return false;
    };
    let Some(called) = current(s) else {
        return false;
    };
    if *nav == Key::Escape {
        s.mention_picker.dismiss(&called);
        clear_mention_loading(s);
        return true;
    }
    let rows = choices(s, &called);
    if rows.is_empty() {
        return *nav == Key::Enter;
    }
    if matches!(nav, Key::Enter | Key::Tab) {
        choose(
            s,
            &called,
            &rows[s.mention_picker.active.min(rows.len() - 1)],
        );
    } else {
        s.mention_picker.move_active(*nav == Key::Down, rows.len());
        tx.scroll_into_view(format!(
            "mention-option-{}",
            rows[s.mention_picker.active].id
        ));
    }
    true
}

/// As wide as a menu, not the composer: the names are short and the kind sits beside them.
const MENU_WIDTH: f32 = 280.0;
const ROW: f32 = 28.0;
const PAD: f32 = 4.0;
const GAP: f32 = 2.0;
const MAX_HEIGHT: f32 = 228.0;

fn popup_option(
    k: &Kit,
    key: String,
    label: &str,
    active: bool,
    py: f32,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let line = row()
        .key(key)
        .role("option")
        .label(label)
        .checked(active)
        .preserve_focus_on_press(true)
        .w_full()
        .min_h(ROW)
        .px(8.0)
        .py(py)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .press(super::menu::sunken(k))
        .on_press(press);
    if active {
        line.fill(crate::theme::hover_fill(k))
    } else {
        line
    }
}

fn popup_menu(
    s: &State,
    k: &Kit,
    key: &'static str,
    max_w: f32,
    status: Option<El>,
    rows: Vec<El>,
) -> El {
    let mut list = col()
        .w_full()
        .padding(PAD)
        .gap(GAP)
        .max_h(MAX_HEIGHT)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(status);
    for item in rows {
        list = list.child(item);
    }
    let viewport = super::parts::bare_scrollbar(k, list).clip_rounded(crate::theme::corner(s, 10));
    crate::theme::surface(col().w_full().child(viewport), s, k, 10)
        .key(key)
        .role("listbox")
        .w_full()
        .max_w(max_w)
        .self_start()
        .mb(6.0)
}

pub(super) fn menu(s: &State, k: &Kit) -> Option<El> {
    if !s.composer.focused {
        return None;
    }
    let called = current(s)?;
    let fuzzy = s.mention_picker.folder.is_none()
        && !called.query.is_empty()
        && matching_fuzzy_listing(s, &called).is_some();
    let choices = choices(s, &called);
    let active = s.mention_picker.active.min(choices.len().saturating_sub(1));
    let browsing = s.mention_picker.folder.is_some() && files_enabled(s);
    let space = space_folder(s).map(|folder| super::space::mention_items(s, folder));
    let (loading, error) = match &space {
        Some(None) => (true, None),
        Some(Some(listing)) => (false, listing.clone().err()),
        None => (
            s.mention_loading,
            s.mention_listing
                .as_ref()
                .and_then(|listing| listing.error.clone())
                .filter(|_| browsing),
        ),
    };
    let status =
        (choices.is_empty() || error.is_some() || (loading && space.is_some())).then(|| {
            if loading {
                super::loading(k)
            } else if let Some(error) = error {
                super::notice::danger(k, error)
            } else {
                super::empty_note(k, "没有找到")
            }
        });
    let option_key = |choice: &Choice| format!("mention-option-{}", choice.id);
    let kit = k.clone();
    let option = move |index, choice: Choice| {
        let k = &kit;
        let called = called.clone();
        let label = format!("{}, {}", choice.title, choice.source);
        let title = text(&choice.title).help_when_truncated(&choice.title);
        let title = match &choice.kind {
            ChoiceKind::File { .. } | ChoiceKind::SpaceItem { folder: false, .. } => {
                title.truncate_middle()
            }
            _ => title.max_lines(1),
        };
        let source = text(&choice.source).help_when_truncated(&choice.source);
        popup_option(
            k,
            option_key(&choice),
            &label,
            index == active,
            0.0,
            move |s| choose(s, &called, &choice),
        )
        .child(
            title
                .grow(1.0)
                .min_w(0.0)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base),
        )
        .child(
            source
                .max_lines(1)
                .min_w(0.0)
                .shrink()
                .truncate()
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        )
    };
    let rows = if choices.len() as f32 * (ROW + GAP) > MAX_HEIGHT {
        let choices = Rc::new(choices);
        let keys = Rc::clone(&choices);
        vec![super::virtual_column().w_full().gap(GAP).virtual_rows(
            choices.len(),
            ROW,
            move |_, i| Cow::Owned(option_key(&keys[i])),
            move |_: &State, i| option(i, choices[i].clone()),
        )]
    } else {
        choices
            .into_iter()
            .enumerate()
            .map(|(i, choice)| option(i, choice))
            .collect()
    };
    Some(popup_menu(
        s,
        k,
        "mention-menu",
        if fuzzy { 360.0 } else { MENU_WIDTH },
        status,
        rows,
    ))
}

/// A plugin by the name its connector shows.
pub(super) fn plugin_name_for(s: &State, bot_id: Option<&str>, id: &str) -> String {
    let bot = s.bots.iter().find(|bot| bot["id"].as_str() == bot_id);
    connector_values(s, bot)
        .iter()
        .find(|connector| connector["id"] == id)
        .and_then(|connector| connector["name"].as_str())
        .unwrap_or(id)
        .to_owned()
}

pub(super) fn plugin_name(s: &State, id: &str) -> String {
    plugin_name_for(s, s.selected.as_deref(), id)
}

/// What one message asked for besides its words: shown on the message, for that message only.
pub(in crate::view) fn sent_chips(s: &State, mentions: &Value, k: &Kit) -> Option<El> {
    let mut chips: Vec<(String, Option<String>)> = Vec::new();
    if let Some(model) = mentions["model"]["model"].as_str() {
        chips.push((model.to_owned(), Some(tr("仅本条"))));
    }
    for id in mentions.list("plugins") {
        if let Some(id) = id.as_str() {
            chips.push((plugin_name(s, id), Some(tr("仅本条"))));
        }
    }
    for widget in mentions.list("widgets") {
        if let Some(name) = widget["name"].as_str() {
            chips.push((name.to_owned(), None));
        }
    }
    if chips.is_empty() {
        return None;
    }
    let mut line = row().key("message-mentions").gap(4.0).flex_wrap();
    for (name, note) in chips {
        let mut chip = row()
            .px(8.0)
            .gap(6.0)
            .h(24.0)
            .center_y()
            .radius(crate::theme::radius::MD)
            .fill(k.c.layer_02)
            .child(
                text(name)
                    .max_lines(1)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base),
            );
        if let Some(note) = note {
            chip = chip.child(
                text(note)
                    .max_lines(1)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        }
        line = line.child(chip);
    }
    Some(line)
}

pub(in crate::view) fn chips_for(s: &State, conv: crate::composition::Conversation, k: &Kit) -> El {
    let Some(mentions) = s.composition.references(&conv).mentions else {
        return el();
    };
    let mut line = row()
        .key("composer-mentions")
        .gap(4.0)
        .px(8.0)
        .pt(8.0)
        .flex_wrap();
    if let Some(model) = &mentions.model {
        let target = conv.clone();
        line = line.child(chip(
            "mention-clear-model",
            &format!("{}\u{2003}{}", model.model, tr("仅本条")),
            k,
            move |s| {
                if let Some(mut refs) = s.composition.references(&target).mentions {
                    refs.model = None;
                    let next = (!refs.is_empty()).then_some(refs);
                    if let Err(error) = s.composition.set_mentions(target.clone(), next) {
                        s.error = Some(error);
                    }
                }
            },
        ));
    }
    for plugin in mentions.plugins.into_iter().flatten() {
        let target = conv.clone();
        line = line.child(chip(
            format!("mention-clear-plugin-{plugin}"),
            &format!(
                "{}\u{2003}{}",
                plugin_name_for(s, Some(conv.bot.as_str()), &plugin),
                tr("仅本条")
            ),
            k,
            {
                let id = plugin.clone();
                move |s| {
                    if let Some(mut refs) = s.composition.references(&target).mentions {
                        refs.plugins
                            .get_or_insert_default()
                            .retain(|plugin| plugin != &id);
                        let next = (!refs.is_empty()).then_some(refs);
                        if let Err(error) = s.composition.set_mentions(target.clone(), next) {
                            s.error = Some(error);
                        }
                    }
                }
            },
        ));
    }
    for widget in mentions.widgets.into_iter().flatten() {
        let title = s
            .islands
            .iter()
            .find(|item| item["id"] == widget.id && item["name"] == widget.name)
            .and_then(super::connector_widget::name);
        let target = conv.clone();
        line = line.child(chip(
            format!("mention-clear-widget-{}", widget.id),
            title.as_deref().unwrap_or(&widget.name),
            k,
            move |s| {
                if let Some(mut refs) = s.composition.references(&target).mentions {
                    refs.widgets
                        .get_or_insert_default()
                        .retain(|item| item.id != widget.id);
                    let next = (!refs.is_empty()).then_some(refs);
                    if let Err(error) = s.composition.set_mentions(target.clone(), next) {
                        s.error = Some(error);
                    }
                }
            },
        ));
    }
    line
}

pub(in crate::view) fn chips(s: &State, k: &Kit) -> El {
    let Some(scope) = s.composition_scope() else {
        return el();
    };
    chips_for(s, scope.conversation, k)
}

fn chip(
    key: impl rune::memo::IntoMemoKey,
    caption: &str,
    k: &Kit,
    remove: impl Fn(&mut State) + 'static,
) -> El {
    super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(key)
        .role("button")
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .label(format!("{} {caption}", tr("移除")))
        .px(8.0)
        .gap(4.0)
        .h(24.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .fill(k.c.layer_02)
        .hover(crate::theme::hover_fill(k))
        .child(
            text(caption)
                .max_lines(1)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted),
        )
        .child(rune::icon(&icons::X, 14.0).color(k.c.icon_base))
        .on_press(remove)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) enum SlashKind {
    Plan,
    Review,
    Compact,
    Clear,
    Skill { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view) struct SlashCommand {
    pub id: String,
    pub name: String,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub kind: SlashKind,
}

pub(super) fn skills_path(bot_id: &str) -> String {
    format!("/bots/{}/skills", composition::encode(bot_id))
}

fn slash_current(s: &State) -> Option<Trigger> {
    if !crate::capabilities::slash_general(s) || !enabled(s) {
        return None;
    }
    let scope = s.composition_scope()?;
    let trigger = composition::slash_trigger(&s.composer.text, Some(selection(s)), &scope)?;
    (s.slash_dismissed.as_deref() != Some(trigger.identity().as_str())).then_some(trigger)
}

fn sync_slash(s: &mut State, scope: &Scope, sel: Selection, active: bool) {
    if !crate::capabilities::slash_general(s) {
        s.slash_dismissed = None;
        s.slash_active = 0;
        return;
    }
    let Some(trigger) = composition::slash_trigger(&s.composer.text, Some(sel), scope) else {
        s.slash_dismissed = None;
        s.slash_active = 0;
        return;
    };
    if !active || s.slash_dismissed.as_deref() == Some(trigger.identity().as_str()) {
        return;
    }
    if s.fixture || !s.ready {
        return;
    }
    let Some(bot) = bot(s, scope) else {
        return;
    };
    if bot["members"].is_array() || !bot["special"].is_null() {
        return;
    }
    // Skills change on other pages and through the Bot, so each new slash asks again.
    let path = skills_path(&scope.conversation.bot);
    let first = !s.panel_cache.contains_key(&path);
    if first {
        s.panel_cache.insert(path.clone(), Value::Null);
    }
    if first || trigger.query.is_empty() {
        s.dispatch(Action::ReadPanel(path));
    }
}

pub(in crate::view) fn slash_choices(s: &State, called: &Trigger) -> Vec<SlashCommand> {
    if !crate::capabilities::slash_general(s) {
        return Vec::new();
    }
    let Some(bot) = bot(s, &called.scope) else {
        return Vec::new();
    };
    let room = bot["members"].is_array();
    let mut all = Vec::new();
    if crate::capabilities::plan_mode_for_bot(s, bot) {
        all.push(SlashCommand {
            id: "cmd:plan".into(),
            name: "plan".into(),
            title: tr("方案模式"),
            summary: tr(if s.developer {
                "切换只读规划模式（只分析出方案，不改文件）"
            } else {
                "先讨论和规划方案，暂不执行修改"
            }),
            source: tr("命令"),
            kind: SlashKind::Plan,
        });
        if crate::capabilities::slash_dev(s) {
            all.push(SlashCommand {
                id: "cmd:review".into(),
                name: "review".into(),
                title: tr("代码审查"),
                summary: tr("以只读方案模式审查当前改动"),
                source: tr("命令"),
                kind: SlashKind::Review,
            });
        }
    }
    if !room && bot["special"].is_null() && s.can_compact_thread(&called.scope.conversation.bot) {
        let summary = if !s.ready {
            tr("后台尚未连接")
        } else if s.compact_running() || s.handoff_in_flight.is_some() {
            tr("正在压缩上下文…")
        } else if s.running || s.busy {
            tr("回复完成后可压缩")
        } else {
            tr("压缩当前对话上下文并在原对话继续")
        };
        all.push(SlashCommand {
            id: "cmd:compact".into(),
            name: "compact".into(),
            title: tr("压缩上下文"),
            summary,
            source: tr("命令"),
            kind: SlashKind::Compact,
        });
    }
    if super::conversation::can_start_thread(s, Some(bot)) {
        all.push(SlashCommand {
            id: "cmd:clear".into(),
            name: "clear".into(),
            title: tr("新对话"),
            summary: tr("开启一段全新对话"),
            source: tr("命令"),
            kind: SlashKind::Clear,
        });
    }
    if !room && bot["special"].is_null() {
        let path = skills_path(&called.scope.conversation.bot);
        if let Some(skills) = s
            .panel_cache
            .get(&path)
            .and_then(|value| value["skills"].as_array())
        {
            for skill in skills {
                let Some(name) = skill.str_nonempty("name") else {
                    continue;
                };
                let title = skill.str_nonempty("title").unwrap_or(name);
                let summary = skill["summary"].as_str().unwrap_or("");
                all.push(SlashCommand {
                    id: format!("skill:{name}"),
                    name: name.to_owned(),
                    title: title.to_owned(),
                    summary: summary.to_owned(),
                    source: tr("技能文档"),
                    kind: SlashKind::Skill {
                        name: name.to_owned(),
                    },
                });
            }
        }
    }
    let query = &called.query;
    if query.is_empty() {
        return all;
    }
    all.into_iter()
        .filter(|item| {
            [
                item.name.as_str(),
                item.title.as_str(),
                item.summary.as_str(),
            ]
            .iter()
            .any(|label| label.to_lowercase().contains(query))
        })
        .collect()
}

fn pick_slash(s: &mut State, called: &Trigger, item: &SlashCommand) {
    if slash_current(s).as_ref() != Some(called) {
        return;
    }
    s.slash_active = 0;
    s.slash_dismissed = None;
    let replace = |s: &mut State, replacement: &str| {
        s.composer.set_selection(called.start, called.end);
        s.composer.insert(replacement);
        s.composer.focused = true;
        s.composer_edited();
    };
    match &item.kind {
        SlashKind::Plan => {
            s.set_plan_mode(!s.is_plan_mode());
            replace(s, "");
        }
        SlashKind::Review => {
            s.set_plan_mode(true);
            replace(
                s,
                &tr(
                    "请以只读模式全面审查当前仓库/分支的改动，重点指出潜在 bug、安全隐患和简化建议。",
                ),
            );
        }
        SlashKind::Compact => {
            if s.queue_handoff_thread() {
                replace(s, "");
            } else {
                let reason = if !s.ready {
                    tr("后台尚未连接")
                } else if s.compact_running() || s.handoff_in_flight.is_some() {
                    tr("正在压缩上下文…")
                } else if s.running || s.busy {
                    tr("回复完成后可压缩")
                } else {
                    tr("当前对话暂不支持压缩")
                };
                s.error = Some(reason);
            }
        }
        SlashKind::Clear => {
            if !s.ready || s.busy {
                s.error = Some(tr(if !s.ready {
                    "后台尚未连接"
                } else {
                    "当前操作完成后可开启新对话"
                }));
            } else {
                s.composer = rune::TextEdit::new("");
                s.composer.focused = true;
                s.composer_edited();
                s.dispatch(Action::NewThread);
            }
        }
        SlashKind::Skill { name } => {
            let prompt = if s.developer {
                genmubot_client_core::i18n::t(
                    "请按照工作区技能 skills/{0}.md 的步骤执行：",
                    &[name],
                )
            } else {
                genmubot_client_core::i18n::t("使用技能「{0}」：", &[name])
            };
            replace(s, &prompt);
        }
    }
    sync(s);
}

pub(super) fn slash_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(nav) = popup_nav_key(event, true) else {
        return false;
    };
    let Some(called) = slash_current(s) else {
        return false;
    };
    if *nav == Key::Escape {
        s.slash_dismissed = Some(called.identity());
        return true;
    }
    let items = slash_choices(s, &called);
    if items.is_empty() {
        return false;
    }
    if matches!(nav, Key::Enter | Key::Tab) {
        let index = s.slash_active.min(items.len() - 1);
        pick_slash(s, &called, &items[index]);
    } else {
        let len = items.len();
        s.slash_active =
            (s.slash_active.min(len - 1) + if *nav == Key::Down { 1 } else { len - 1 }) % len;
        tx.scroll_into_view(format!("slash-option-{}", items[s.slash_active].id));
    }
    true
}

pub(super) fn slash_menu(s: &State, k: &Kit) -> Option<El> {
    if !s.composer.focused {
        return None;
    }
    let called = slash_current(s)?;
    let items = slash_choices(s, &called);
    let active = s.slash_active.min(items.len().saturating_sub(1));
    let skills_loading = s
        .panel_cache
        .get(&skills_path(&called.scope.conversation.bot))
        .is_some_and(Value::is_null);
    let status = items.is_empty().then(|| {
        if skills_loading {
            super::loading(k)
        } else {
            super::empty_note(k, "没有找到")
        }
    });
    let rows = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let called = called.clone();
            let command_label = format!("/{}", item.name);
            let mut head = row().grow(1.0).min_w(0.0).gap(6.0).center_y().child(
                text(&command_label)
                    .max_lines(1)
                    .shrink()
                    .min_w(0.0)
                    .truncate()
                    .font(font(k, 13.0, 600.0))
                    .color(k.c.text_base),
            );
            if !item.title.is_empty() && item.title != item.name {
                head = head.child(
                    text(&item.title)
                        .max_lines(1)
                        .min_w(0.0)
                        .shrink()
                        .truncate()
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_weak),
                );
            }
            let source = text(item.source.clone())
                .max_lines(1)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted);
            let summary = item
                .summary
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let option = popup_option(
                k,
                format!("slash-option-{}", item.id),
                &command_label,
                index == active,
                if summary.is_empty() { 4.0 } else { 6.0 },
                move |s| pick_slash(s, &called, &item),
            );
            if summary.is_empty() {
                option.child(head).child(source)
            } else {
                option.child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .gap(8.0)
                                .center_y()
                                .child(head)
                                .child(source),
                        )
                        .child(
                            text(summary)
                                .max_lines(1)
                                .min_w(0.0)
                                .truncate()
                                .font(font(k, 12.0, 400.0))
                                .color(k.c.text_muted),
                        ),
                )
            }
        })
        .collect();
    Some(popup_menu(s, k, "slash-menu", 360.0, status, rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::WorkspaceListing;
    use serde_json::json;

    fn test_state() -> State {
        let mut s = State {
            ready: true,
            developer: true,
            backend_session: Some(1),
            bots: vec![json!({
                "id": "bot-dev",
                "name": "DevBot",
                "provider": "codex",
                "project": "/workspace/app"
            })],
            selected: Some("bot-dev".into()),
            ..State::default()
        };
        s.attachment_ready.insert("bot-dev".into());
        s
    }

    #[test]
    fn slash_trigger_and_builtin_skill_filtering() {
        let mut s = test_state();
        let scope = s.composition_scope().unwrap();
        s.panel_cache.insert(
            skills_path("bot-dev"),
            json!({
                "skills": [
                    {
                        "name": "deploy-check",
                        "file": "skills/deploy-check.md",
                        "title": "部署前检查",
                        "summary": "核对迁移脚本与健康检查"
                    },
                    {
                        "name": "perf",
                        "file": "skills/perf.md",
                        "title": "性能分析",
                        "summary": "定位热点函数"
                    }
                ]
            }),
        );

        let all_trigger = composition::slash_trigger("/", None, &scope).expect("leading slash");
        let all = slash_choices(&s, &all_trigger);
        let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["plan", "review", "compact", "clear", "deploy-check", "perf"]
        );

        // Case-insensitive query matching built-in name and skill title/name.
        let rev_trigger =
            composition::slash_trigger("/REV", None, &scope).expect("case-insensitive trigger");
        let rev = slash_choices(&s, &rev_trigger);
        assert_eq!(rev.len(), 1);
        assert_eq!(rev[0].kind, SlashKind::Review);

        let skill_trigger =
            composition::slash_trigger("/deploy", None, &scope).expect("skill trigger");
        let skills = slash_choices(&s, &skill_trigger);
        assert_eq!(skills.len(), 1);
        assert_eq!(
            skills[0].kind,
            SlashKind::Skill {
                name: "deploy-check".into()
            }
        );

        // Whitespace or second slash closes the trigger.
        assert!(composition::slash_trigger("/plan now", None, &scope).is_none());
        assert!(composition::slash_trigger("/a/b", None, &scope).is_none());
        assert!(composition::slash_trigger("hello /plan", None, &scope).is_none());
    }

    #[test]
    fn member_model_mentions_require_a_current_company_catalogue() {
        let mut s = test_state();
        s.boot = json!({
            "team":{"admin":false},
            "providers":[{"id":"codex","models":[{"id":"local"}]}]
        });
        let scope = s.composition_scope().unwrap();
        let trigger = composition::trigger("@models", None, &scope).unwrap();
        let models = |s: &State| {
            choices(s, &trigger)
                .into_iter()
                .filter(|row| matches!(row.kind, ChoiceKind::Model(_)))
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert!(models(&s).is_empty());
        s.panel_cache.insert("/providers".into(), json!({
            "company":true,"vendors":[{"id":"openai","engine":"codex","models":[{"id":"published"}]}]
        }));
        assert_eq!(models(&s), ["model:openai:published"]);
        s.chat_model_reads.insert(
            "/providers".into(),
            crate::model::CatalogueRead::Failed("offline".into()),
        );
        assert!(models(&s).is_empty());
    }

    #[test]
    fn fuzzy_search_merges_hits_at_top_and_deduplicates() {
        let mut s = test_state();
        s.boot = json!({
            "providers": [{
                "id": "codex",
                "models": [{"id": "conv-model", "name": "conv-model"}]
            }]
        });
        let scope = s.composition_scope().unwrap();
        let called =
            composition::trigger("@conv", None, &scope).expect("mention trigger for @conv");
        s.mention_listing = Some(WorkspaceListing {
            scope: scope.clone(),
            path: format!("{}conv", composition::SEARCH_PREFIX),
            entries: vec![
                json!({
                    "name": "conversation.rs",
                    "path": "client-rune/src/view/conversation.rs",
                    "directory": false,
                    "size_bytes": 1234
                }),
                // Duplicate path entry should be deduplicated.
                json!({
                    "name": "conversation.rs",
                    "path": "client-rune/src/view/conversation.rs",
                    "directory": false,
                    "size_bytes": 1234
                }),
                json!({
                    "name": "conv.md",
                    "path": "conv.md",
                    "directory": false,
                    "size_bytes": 64
                }),
            ],
            error: None,
        });

        let merged = choices(&s, &called);
        assert!(merged.len() >= 3);
        assert_eq!(merged[0].id, "file:client-rune/src/view/conversation.rs");
        assert_eq!(merged[0].title, "conversation.rs");
        assert_eq!(merged[0].source, "client-rune/src/view");
        assert_eq!(
            merged[0].kind,
            ChoiceKind::File {
                path: "client-rune/src/view/conversation.rs".into(),
                size: 1234
            }
        );
        assert_eq!(merged[1].id, "file:conv.md");
        assert_eq!(merged[1].source, tr("工作目录"));
        assert_eq!(merged[2].id, "model:conv-model");
        // No duplicate file entries.
        assert_eq!(
            merged
                .iter()
                .filter(|c| c.id == "file:client-rune/src/view/conversation.rs")
                .count(),
            1
        );
    }

    #[test]
    fn file_mention_sources() {
        let mut s = test_state();
        s.composer = rune::TextEdit::new("@report");
        s.composer.set_caret(7);
        s.composer.focused = true;
        s.mention_listing = Some(WorkspaceListing {
            scope: s.composition_scope().unwrap(),
            path: format!("{}report", composition::SEARCH_PREFIX),
            entries: vec![
                json!({"name":"report.md","path":"drafts/report.md"}),
                json!({"name":"report.md","path":"final/report.md"}),
            ],
            error: None,
        });
        let mut rt = rune::Runtime::new(
            s,
            |s, _| menu(s, &crate::theme::kit(false)).unwrap(),
            (320., 240.),
            rune::Env::default(),
        );
        rt.frame(0.);
        let all = rt.elements();
        for dir in ["drafts", "final"] {
            let key = format!("mention-option-file:{dir}/report.md");
            let row = all.iter().find(|e| e.key.as_deref() == Some(&key)).unwrap();
            assert_eq!(
                row.label.as_deref(),
                Some(format!("report.md, {dir}").as_str())
            );
        }
    }

    #[test]
    fn ordinary_mode_allows_general_slash_and_plan_while_hiding_review() {
        let mut s = test_state();
        s.developer = false;
        s.composer = rune::TextEdit::new("");
        s.composer.insert("/plan");
        s.composer.focused = true;
        let scope = s.composition_scope().unwrap();
        let raw_trigger = composition::slash_trigger("/plan", None, &scope).unwrap();

        // Ordinary mode supports /plan, /compact, /clear, and Bot skills, while hiding /review.
        assert!(slash_current(&s).is_some());
        let choices = slash_choices(&s, &raw_trigger);
        assert!(choices.iter().any(|c| c.id == "cmd:plan"));
        assert!(!choices.iter().any(|c| c.id == "cmd:review"));
        assert!(slash_menu(&s, &crate::theme::kit(false)).is_some());
        sync(&mut s);
        assert!(s.panel_cache.contains_key(&skills_path("bot-dev")));

        // /review is hidden in Ordinary mode and visible in Developer mode.
        let review_trigger = composition::slash_trigger("/rev", None, &scope).unwrap();
        assert!(
            !slash_choices(&s, &review_trigger)
                .iter()
                .any(|c| c.id == "cmd:review")
        );
        s.developer = true;
        assert!(
            slash_choices(&s, &review_trigger)
                .iter()
                .any(|c| c.id == "cmd:review")
        );

        // Plan mode works in Ordinary mode as well.
        s.developer = false;
        s.set_plan_mode(true);
        assert!(s.is_plan_mode());
    }

    #[test]
    fn a_new_slash_asks_for_the_skills_again_and_shows_the_known_ones_meanwhile() {
        let mut s = test_state();
        let path = skills_path("bot-dev");
        let asks = |s: &mut State, text: &str| {
            s.composer = rune::TextEdit::new("");
            s.composer.insert(text);
            s.actions.clear();
            sync(s);
            s.actions.iter().any(|action| {
                matches!(action, Action::Scoped { action, .. }
                    if matches!(action.as_ref(), Action::ReadPanel(p) if p == &path))
            })
        };
        assert!(asks(&mut s, "/"));
        let known = json!({"skills": [{"name": "perf", "file": "skills/perf.md"}]});
        s.panel_cache.insert(path.clone(), known.clone());
        assert!(!asks(&mut s, "/p"), "every further letter");
        assert!(asks(&mut s, "/"));
        assert_eq!(s.panel_cache.get(&path), Some(&known));
    }

    #[test]
    fn compact_slash_command_and_direct_submit_dispatch_handoff_thread() {
        // Picking /compact from the slash menu clears the composer and dispatches HandoffThread.
        let mut s = test_state();
        s.thread = Some("t-old".into());
        s.composer = rune::TextEdit::new("/compact");
        s.composer.focused = true;
        let called = slash_current(&s).expect("/compact trigger");
        let items = slash_choices(&s, &called);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, SlashKind::Compact);
        pick_slash(&mut s, &called, &items[0]);
        assert!(s.composer.text.is_empty());
        assert!(s.handoff_in_flight.is_some());
        fn unwrap_action(a: &Action) -> &Action {
            match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        assert!(s.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::HandoffThread { bot, source_thread, .. }
                if bot == "bot-dev" && source_thread.as_deref() == Some("t-old")
        )));

        // Typing /compact directly and hitting send also dispatches HandoffThread without sending text.
        let mut s2 = test_state();
        s2.composer = rune::TextEdit::new("  /compact  ");
        s2.queue_send();
        assert!(s2.composer.text.is_empty());
        assert!(s2.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::HandoffThread { bot, source_thread, .. }
                if bot == "bot-dev" && source_thread.is_none()
        )));
        assert!(
            !s2.actions
                .iter()
                .any(|a| matches!(unwrap_action(a), Action::Send { .. }))
        );
        let mut s3 = test_state();
        s3.developer = false;
        s3.composer = rune::TextEdit::new("/compact");
        s3.queue_send();
        assert!(s3.composer.text.is_empty());
        assert!(s3.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::HandoffThread { bot, .. } if bot == "bot-dev"
        )));
    }

    #[test]
    fn slash_menu_stacks_summary_below_title_and_keeps_long_hyphenated_skill_readable() {
        use rune::{Env, Runtime};

        let mut s = test_state();
        s.panel_cache.insert(
            skills_path("bot-dev"),
            json!({
                "skills": [{
                    "name": "create-formal-verification-skill-for-distributed-consensus",
                    "file": "skills/create-formal-verification-skill-for-distributed-consensus.md",
                    "title": "形式化验证",
                    "summary": "证明并发状态机不变量并生成模型检查脚本"
                }]
            }),
        );
        s.composer = rune::TextEdit::new("/create-formal");
        s.composer.focused = true;

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                slash_menu(s, &k).unwrap_or_else(col)
            },
            (380.0, 260.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let all = rt.elements();
        let cmd = all
            .iter()
            .find(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|t| t.starts_with("/create-formal"))
            })
            .expect("command text")
            .rect;
        let title = all
            .iter()
            .find(|e| e.text.as_deref() == Some("形式化验证"))
            .expect("title text")
            .rect;
        let summary = all
            .iter()
            .find(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|t| t.starts_with("证明并发状态机"))
            })
            .expect("summary text")
            .rect;
        let source = all
            .iter()
            .find(|e| {
                e.text.as_deref().is_some_and(|t| {
                    t != "形式化验证"
                        && !t.starts_with("/create-formal")
                        && !t.starts_with("证明并发状态机")
                })
            })
            .expect("source label")
            .rect;

        assert!(
            title[2] > 20.0,
            "title must not be crushed to 0pt: {title:?}"
        );
        assert!(
            (source[1] - cmd[1]).abs() < 4.0 && source[0] >= title[0] + title[2] - 0.5,
            "source must sit right-aligned on row 1: cmd={cmd:?} title={title:?} source={source:?}"
        );
        assert!(
            summary[1] >= cmd[1] + cmd[3] - 1.0,
            "summary must stack on row 2 below command/title/source: cmd={cmd:?} summary={summary:?}"
        );
    }

    mod team_mention_connector_properties {
        use super::*;
        use proptest::prelude::*;
        use std::collections::BTreeSet;

        fn connector_id_strategy() -> impl Strategy<Value = String> {
            prop_oneof![
                Just("github".to_owned()),
                Just("gmail".to_owned()),
                Just("notion".to_owned()),
                Just("linear".to_owned()),
                "[a-z]{3,10}".prop_map(|s| format!("app-{s}")),
            ]
        }

        fn connector_json(id: &str) -> Value {
            json!({
                "id": id,
                "name": id.to_uppercase(),
                "status": "connected"
            })
        }

        proptest! {
            #[test]
            fn team_bot_mentions_never_include_personal_connectors_or_personal_github(
                personal_ids in prop::collection::btree_set(connector_id_strategy(), 1..=5),
                team_ids in prop::collection::btree_set(connector_id_strategy(), 0..=4),
                developer in any::<bool>(),
                team_cache_loaded in any::<bool>(),
            ) {
                let personal_only: BTreeSet<String> =
                    personal_ids.difference(&team_ids).cloned().collect();
                let mut personal_with_gh = personal_ids.clone();
                personal_with_gh.insert("github".to_owned());
                let personal_list: Vec<Value> =
                    personal_with_gh.iter().map(|id| connector_json(id)).collect();
                let team_list: Vec<Value> = team_ids.iter().map(|id| connector_json(id)).collect();

                let mut s = test_state();
                s.developer = developer;
                s.private_thread = Some("priv-1".into());
                s.bots[0]["team"] = json!({"role": "admin"});
                s.boot["connectors"] = json!(personal_list.clone());
                s.panel_cache
                    .insert("/connectors".into(), json!({"connectors": personal_list}));
                if team_cache_loaded {
                    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
                    s.panel_cache
                        .insert(path, json!({"connectors": team_list}));
                }

                // 1. Direct connector_values lookup never returns personal-only connectors.
                let vals = connector_values(&s, Some(&s.bots[0]));
                let val_ids: BTreeSet<String> = vals
                    .iter()
                    .filter_map(|v| v["id"].as_str().map(str::to_owned))
                    .collect();
                for pid in &personal_only {
                    prop_assert!(
                        !val_ids.contains(pid),
                        "team Bot connector_values leaked personal-only connector {pid}"
                    );
                }
                if !team_ids.contains("github") {
                    prop_assert!(!val_ids.contains("github"));
                }
                if team_cache_loaded {
                    prop_assert_eq!(&val_ids, &team_ids);
                } else {
                    prop_assert!(val_ids.is_empty());
                }

                // 2. `@` mention picker choices never expose personal-only connectors or personal-github.
                s.composer = rune::TextEdit::new("@");
                s.composer.focused = true;
                let trigger = current(&s).expect("@ trigger");
                let rows = choices(&s, &trigger);
                for row in &rows {
                    prop_assert_ne!(
                        row.id.as_str(),
                        "plugin:personal-github",
                        "team Bot exposed personal-github mention"
                    );
                    if let ChoiceKind::Plugin { id } = &row.kind {
                        prop_assert_ne!(id.as_str(), "personal-github");
                        prop_assert!(
                            !personal_only.contains(id),
                            "team Bot mention choices leaked personal-only connector {id}"
                        );
                        if !team_ids.contains("github") {
                            prop_assert_ne!(id.as_str(), "github");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn plan_toggles_at_tab_completes_empty_at_does_not_trap_tab_and_clear_checks_guards() {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "b1", "name": "助手", "provider": "codex"}),
                json!({"id": "room1", "name": "协作", "members": ["b1", "b2"]}),
                json!({"id": "cat", "name": "小猫", "special": "cat"}),
            ],
            selected: Some("b1".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/connectors".into(),
            json!({"connectors": [{"id": "github", "name": "GitHub", "status": "connected"}]}),
        );

        let set_input = |s: &mut State, text: &str| {
            s.composer = rune::TextEdit::new(text);
            s.composer.set_caret(text.len());
            s.composer.focused = true;
        };

        // 1. `/plan` toggles plan mode on and off.
        set_input(&mut s, "/plan");
        let trig = slash_current(&s).expect("/plan trigger");
        let cmd = slash_choices(&s, &trig)
            .into_iter()
            .find(|c| c.name == "plan")
            .expect("plan command");
        assert!(!s.is_plan_mode());
        pick_slash(&mut s, &trig, &cmd);
        assert!(s.is_plan_mode());
        set_input(&mut s, "/plan");
        let trig2 = slash_current(&s).expect("/plan trigger 2");
        pick_slash(&mut s, &trig2, &cmd);
        assert!(!s.is_plan_mode());

        // 2. `/clear` appears for normal bot, hidden for room and special bot.
        set_input(&mut s, "/clear");
        let trig = slash_current(&s).expect("/clear trigger");
        assert!(slash_choices(&s, &trig).iter().any(|c| c.name == "clear"));
        s.selected = Some("room1".into());
        let trig_room = slash_current(&s).expect("/clear room trigger");
        assert!(
            !slash_choices(&s, &trig_room)
                .iter()
                .any(|c| c.name == "clear")
        );
        s.selected = Some("cat".into());
        let trig_cat = slash_current(&s).expect("/clear cat trigger");
        assert!(
            !slash_choices(&s, &trig_cat)
                .iter()
                .any(|c| c.name == "clear")
        );

        // 3. `@` Tab selects matching mention, while empty `@zzzz` does NOT swallow Tab.
        s.selected = Some("b1".into());
        set_input(&mut s, "@git");
        let tab = KeyEvent {
            key: Key::Tab,
            mods: rune::Mods::default(),
        };
        let tab2 = tab.clone();
        let mut rt = rune::Runtime::new(s, |_, _| rune::el(), (640.0, 480.0), rune::Env::default());
        let handled_match = std::rc::Rc::new(std::cell::Cell::new(false));
        let hm = handled_match.clone();
        rt.update(move |s, tx| {
            hm.set(key(s, &tab, tx));
        });
        rt.frame(0.0);
        assert!(handled_match.get(), "Tab must accept a matching @ mention");

        set_input(&mut rt.state, "@zzzz_no_match_xyz");
        let handled_empty = std::rc::Rc::new(std::cell::Cell::new(true));
        let he = handled_empty.clone();
        rt.update(move |s, tx| {
            he.set(key(s, &tab2, tx));
        });
        rt.frame(0.0);
        assert!(
            !handled_empty.get(),
            "Tab must not be swallowed when @ mention list is empty"
        );
    }

    #[test]
    fn long_room_mentions_keep_order_mount_visible_rows_and_wrap() {
        let mut s = test_state();
        let mut ids: Vec<_> = (0..500).map(|i| format!("b{i}")).collect();
        s.bots.extend(
            ids.iter()
                .enumerate()
                .map(|(i, id)| json!({"id": id, "name": format!("Member {i}")})),
        );
        ids.reverse();
        ids.push("b0".into());
        s.bots
            .push(json!({"id":"outside", "name":"Member outside"}));
        s.bots.push(json!({"id":"room", "members": ids}));
        s.selected = Some("room".into());
        s.composer = rune::TextEdit::new("@member");
        s.composer.set_caret(7);
        s.composer.focused = true;

        let rows = choices(&s, &current(&s).unwrap());
        assert_eq!(rows.len(), 500);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.id, format!("bot:b{i}"));
        }
        let mut rt = rune::Runtime::new(
            s,
            |s, _| menu(s, &crate::theme::kit(false)).unwrap_or_else(rune::el),
            (640., 480.),
            rune::Env::default(),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let mounted = rt
            .elements()
            .iter()
            .filter_map(|e| e.key.as_deref())
            .filter(|k| k.starts_with("mention-option-bot:"))
            .count();
        eprintln!("Mounted {mounted}/500 room mention options");
        assert!((1..50).contains(&mounted));
        assert!(rt.find("mention-option-bot:b0").is_some());
        let press = |rt: &mut rune::Runtime<State>, nav| {
            let event = KeyEvent {
                key: nav,
                mods: rune::Mods::default(),
            };
            rt.update(|s, tx| assert!(key(s, &event, tx)));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
        };
        for (nav, id) in [(Key::Up, 499), (Key::Down, 0), (Key::Up, 499)] {
            press(&mut rt, nav);
            assert_eq!(rt.state.mention_picker.active, id);
            assert!(rt.find(&format!("mention-option-bot:b{id}")).is_some());
        }
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.composer.text, "@Member 499 ");
    }
}
