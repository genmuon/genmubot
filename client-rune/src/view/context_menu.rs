//! Right-click menus for links, pictures, files, code, selected text and text fields:
//! a `Menu` at the pointer, an action sheet on a phone. Whatever has
//! no menu of its own shows none.
use crate::{
    model::{Action, State},
    theme::tr,
};
#[cfg(target_os = "android")]
use rune::TextEdit;
use rune::{El, PointerPress, PopupEntry, PopupItem, PopupMenuRequest, Tx, el};
use rune_kit::Kit;

use super::menu::Menu;

pub const PANEL: &str = "context-menu";

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The address, and the Bot whose words hold it (for a link to one of its files).
    Link(String, Option<String>),
    Picture {
        bot: String,
        id: String,
        name: String,
    },
    File {
        bot: String,
        id: String,
        name: String,
        open: bool,
    },
    /// The composer's text.
    #[cfg(target_os = "android")]
    Composer,
    #[cfg(target_os = "android")]
    Field(String),
    /// A code block's (or a run's output's) source.
    Code(String),
    /// Selected text inside a surface with its own menu.
    Text(String),
    /// A letter in a mailbox's list.
    Mail {
        island: String,
        id: String,
        scope: Option<crate::mail_operations::Scope>,
    },
    /// A folder pinned among a mailbox's tabs.
    MailFolder { island: String, name: String },
    /// An open card: what was selected in it, and its page elsewhere with the words that open it.
    Card {
        selected: Option<String>,
        link: Option<(String, &'static str)>,
    },
}

/// Whether `panel` is the card on screen, also while a right-click menu stands over it: the
/// preview under the menu keeps its page, and a document keeps its live link.
pub(crate) fn shows(s: &State, panel: &str) -> bool {
    let over = s.panel.as_deref() == Some(PANEL) && s.menu_over.as_deref() == Some(panel);
    over || s.panel.as_deref() == Some(panel)
}

/// Right-click anywhere on an open card that has no menu of its own.
pub(super) fn on_card(sheet: rune::El, panel: &str) -> rune::El {
    let external = super::card_window::get(panel).and_then(|card| card.link);
    sheet.on_secondary_press(move |s: &mut State, at, tx| {
        let link = external.and_then(|(label, url)| url(s).map(|url| (url, label)));
        let selected = selection(tx);
        if selected.is_some() || link.is_some() {
            open(s, Target::Card { selected, link }, at);
        }
    })
}

pub fn open(s: &mut State, target: Target, at: PointerPress) {
    s.text_menu = None;
    if s.panel.as_deref() != Some(PANEL) {
        s.menu_over = s.panel.take().filter(|panel| {
            super::card_window::get(panel).is_some_and(|card| card.reader.is_some())
        });
    }
    s.context_menu = Some(target);
    s.menu_at = Some([at.x, at.y]);
    s.panel = Some(PANEL.into());
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn open_popup(s: &mut State, request: PopupMenuRequest, tx: &mut Tx) {
    let mut menu = TextMenu::new(request);
    menu.source = tx
        .window_key()
        .filter(|key| *key != "main")
        .map(str::to_owned);
    s.text_menu = Some(menu);
}

pub(crate) fn is_standard_open(s: &State) -> bool {
    s.text_menu.as_ref().is_some_and(TextMenu::is_open)
}

pub(super) fn standard_open_in(s: &State, source: Option<&str>) -> bool {
    s.text_menu
        .as_ref()
        .is_some_and(|m| m.source.as_deref() == source && m.is_open())
}

pub(crate) fn dismiss_standard(s: &mut State) -> bool {
    s.text_menu.take().is_some_and(|menu| menu.is_open())
}

/// Use a workbench menu on all desktops, including Windows and Linux.
pub(super) fn text_layer(
    s: &State,
    k: &Kit,
    view: [f32; 2],
    zoom: f32,
    origin: [f32; 2],
    source: Option<&str>,
) -> Option<El> {
    let menu = s
        .text_menu
        .as_ref()
        .filter(|menu| menu.source.as_deref() == source && menu.is_open())?;
    let [x, y] = menu.at();
    menu.layer(
        s,
        k,
        view,
        [(x - origin[0]) / zoom, (y - origin[1]) / zoom],
        |s: &mut State| s.text_menu = None,
    )
}

fn popup_item_label(item: &PopupItem) -> String {
    match item.id() {
        "cut" => tr("剪切"),
        "copy" => tr("复制"),
        "paste" => tr("粘贴"),
        "select-all" => tr("全选"),
        "open-link" => tr("打开链接"),
        "copy-link" => tr("复制链接"),
        "copy-image" => tr("复制图片"),
        "copy-image-address" => tr("复制图片链接"),
        "save-image-as" => tr("图片另存为"),
        "learn-spelling" => tr("添加到词典"),
        "spellcheck" => tr("拼写检查"),
        _ => item.title().to_owned(),
    }
}

/// The in-window pop-up menu for a live Rune editor or read-only selection in either window.
pub(crate) struct TextMenu {
    request: PopupMenuRequest,
    source: Option<String>,
}

impl TextMenu {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(crate) fn new(request: PopupMenuRequest) -> Self {
        Self {
            request,
            source: None,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.request.is_open()
    }

    pub(crate) fn at(&self) -> [f32; 2] {
        let point = self.request.point();
        [point.x, point.y]
    }

    pub(crate) fn layer<S: 'static>(
        &self,
        look: &State,
        k: &Kit,
        view: [f32; 2],
        at: [f32; 2],
        dismiss: fn(&mut S),
    ) -> Option<El> {
        if !self.request.is_open() {
            return None;
        }
        let mut menu = Menu::<S>::for_state(200.0);
        let mut index = 0usize;
        for entry in self.request.menu().entries() {
            let PopupEntry::Item(item) = entry else {
                continue;
            };
            let id = item.id().to_owned();
            let label = popup_item_label(item);
            let enabled = item.is_enabled();
            menu = menu
                .item_tx(format!("context-item-{index}"), label, move |s, tx| {
                    dismiss(s);
                    tx.resolve_popup_menu(Some(&id));
                })
                .disabled(!enabled);
            index += 1;
        }
        if index == 0 {
            return None;
        }
        let [left, top, width, height] = super::menu::pointer_frame(at, menu.size(k), view);
        let list = super::parts::bare_scrollbar(
            k,
            rune::col()
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(menu.rows(k)),
        );
        let radius = [crate::theme::corner(look, 10); 4];
        let cancel = move |s: &mut S, tx: &mut Tx| {
            dismiss(s);
            tx.resolve_popup_menu(None);
        };
        Some(
            el().key("standard-text-menu-layer")
                .absolute(0.0, 0.0)
                .size(view[0], view[1])
                .on_press(cancel)
                .role("presentation")
                .modal_tx(true, cancel)
                .child(
                    crate::theme::surface(super::clip_inside(list, radius), look, k, 10)
                        .key("standard-text-menu")
                        .role("menu")
                        .focus_group()
                        .label(tr("菜单"))
                        .absolute(left, top)
                        .size(width, height),
                ),
        )
    }
}

/// What was selected as this right-click arrived, if anything.
pub fn selection(tx: &Tx) -> Option<String> {
    tx.text_selection()
        .map(|selection| selection.text().to_owned())
        .filter(|text| !text.is_empty())
}

pub(super) fn close(s: &mut State) {
    s.context_menu = None;
    s.menu_at = None;
    s.panel = s.menu_over.take();
}

pub(super) type Pick = Box<dyn Fn(&mut State, &mut Tx)>;

/// The text a field target edits.
#[cfg(target_os = "android")]
fn edit<'a>(s: &'a mut State, field: &Option<String>) -> Option<&'a mut TextEdit> {
    match field {
        None => Some(&mut s.composer),
        Some(key) => s.edits.get_mut(key),
    }
}

#[cfg(target_os = "android")]
fn edited(s: &mut State, field: &Option<String>) {
    if field.is_none() {
        s.composer_edited();
        super::conversation::mentions::sync(s);
    }
}

#[cfg(target_os = "android")]
fn field_items(s: &State, field: Option<String>) -> Vec<(&'static str, bool, Pick)> {
    let some = match &field {
        None => !s.composer.selected().is_empty(),
        Some(key) => s.edits.get(key).is_some_and(|e| !e.selected().is_empty()),
    };
    let (cut, copy, paste, all) = (field.clone(), field.clone(), field.clone(), field);
    vec![
        (
            "剪切",
            some,
            Box::new(move |s: &mut State, tx: &mut Tx| {
                if let Some(e) = edit(s, &cut) {
                    tx.copy(e.selected().to_owned());
                    e.insert("");
                }
                edited(s, &cut);
            }),
        ),
        (
            "复制",
            some,
            Box::new(move |s: &mut State, tx: &mut Tx| {
                if let Some(e) = edit(s, &copy) {
                    tx.copy(e.selected().to_owned())
                }
            }),
        ),
        (
            "粘贴",
            true,
            Box::new(move |_: &mut State, tx: &mut Tx| {
                let paste = paste.clone();
                // An Android phone's clipboard is its shell's: Rune's own holds only what it copied.
                let _ = tx;
                crate::hooks::default_hooks().mobile().ask_state(
                    "paste",
                    serde_json::json!({}),
                    Box::new(move |s, answer| {
                        if let Some(text) = answer["text"].as_str().filter(|text| !text.is_empty())
                            && let Some(e) = edit(s, &paste)
                        {
                            e.insert(text);
                            edited(s, &paste);
                        }
                    }),
                );
            }),
        ),
        (
            "全选",
            true,
            Box::new(move |s: &mut State, _: &mut Tx| {
                if let Some(e) = edit(s, &all) {
                    let end = e.text.len();
                    e.set_selection(0, end);
                }
            }),
        ),
    ]
}

fn items(s: &State, target: &Target) -> Vec<(&'static str, bool, Pick)> {
    match target.clone() {
        Target::Link(url, from) => {
            let copied = url.clone();
            vec![
                (
                    "打开链接",
                    true,
                    Box::new(move |s: &mut State, _: &mut Tx| {
                        super::open_link_from(s, &url, from.as_deref())
                    }),
                ),
                (
                    "复制链接",
                    true,
                    Box::new(move |_: &mut State, tx: &mut Tx| tx.copy(copied.clone())),
                ),
            ]
        }
        Target::Picture { bot, id, name } => {
            let (b, i, n) = (bot.clone(), id.clone(), name.clone());
            let (cb, ci) = (bot.clone(), id.clone());
            let can_copy = crate::desktop::downloads::can_copy_thumbnail(&bot, &id);
            vec![
                (
                    "打开",
                    true,
                    Box::new(move |s: &mut State, _: &mut Tx| {
                        super::content::open_file(s, b.clone(), i.clone(), n.clone())
                    }),
                ),
                (
                    "复制图片",
                    can_copy,
                    Box::new(move |_: &mut State, tx: &mut Tx| {
                        crate::desktop::downloads::copy_thumbnail(&cb, &ci, tx);
                    }),
                ),
                (
                    "下载",
                    s.ready,
                    Box::new(move |s: &mut State, _: &mut Tx| {
                        s.dispatch(Action::Download(crate::model::DownloadTarget::File {
                            bot: bot.clone(),
                            id: id.clone(),
                            name: name.clone(),
                        }))
                    }),
                ),
            ]
        }
        Target::File {
            bot,
            id,
            name,
            open,
        } => {
            let (b, i, n) = (bot.clone(), id.clone(), name.clone());
            let mut list: Vec<(&'static str, bool, Pick)> = Vec::new();
            if open {
                list.push((
                    "打开",
                    true,
                    Box::new(move |s: &mut State, _: &mut Tx| {
                        super::content::open_file(s, b.clone(), i.clone(), n.clone())
                    }),
                ));
            }
            list.push((
                "下载",
                s.ready,
                Box::new(move |s: &mut State, _: &mut Tx| {
                    s.dispatch(Action::Download(crate::model::DownloadTarget::File {
                        bot: bot.clone(),
                        id: id.clone(),
                        name: name.clone(),
                    }))
                }),
            ));
            list
        }
        #[cfg(target_os = "android")]
        Target::Composer => field_items(s, None),
        #[cfg(target_os = "android")]
        Target::Field(key) => field_items(s, Some(key)),
        Target::Code(source) => vec![(
            "复制代码",
            true,
            Box::new(move |_: &mut State, tx: &mut Tx| tx.copy(source.clone())),
        )],
        Target::Mail { island, id, .. } => super::mail::menu_items(s, &island, &id),
        Target::MailFolder { island, name } => super::mail::folder_menu_items(s, &island, &name),
        Target::Text(text) => vec![(
            "复制",
            true,
            Box::new(move |_: &mut State, tx: &mut Tx| tx.copy(text.clone())),
        )],
        Target::Card { selected, link } => {
            let mut list: Vec<(&'static str, bool, Pick)> = Vec::new();
            if let Some(text) = selected {
                list.push((
                    "复制",
                    true,
                    Box::new(move |_: &mut State, tx: &mut Tx| tx.copy(text.clone())),
                ));
            }
            if let Some((url, label)) = link {
                let copied = url.clone();
                list.push((
                    label,
                    true,
                    Box::new(move |s: &mut State, _: &mut Tx| {
                        s.dispatch(Action::OpenUrl(url.clone()))
                    }),
                ));
                list.push((
                    "复制链接",
                    true,
                    Box::new(move |_: &mut State, tx: &mut Tx| tx.copy(copied.clone())),
                ));
            }
            list
        }
    }
}

// A message number can name a different letter after a folder or account change.
fn stale_mail(s: &State) -> bool {
    let Some(Target::Mail { island, id, scope }) = &s.context_menu else {
        return false;
    };
    s.mail.scope_for(island) != *scope
        || !s
            .mail
            .boxes
            .get(island)
            .and_then(|b| b.page())
            .is_some_and(|page| page.list.iter().any(|item| &item.id == id))
}

/// The open context menu, for the window's menu layer.
pub fn menu(s: &State, _: &Kit) -> Option<Menu> {
    let target = s.context_menu.as_ref()?;
    if stale_mail(s) {
        return Some(
            Menu::new(480.0)
                .item(
                    "context-item-0",
                    tr("邮件列表已变化，请刷新后重新选择。"),
                    |_| {},
                )
                .disabled(true),
        );
    }
    let mut menu = Menu::new(200.0);
    for (index, (label, enabled, pick)) in items(s, target).into_iter().enumerate() {
        menu = menu
            .item_tx(format!("context-item-{index}"), tr(label), move |s, tx| {
                if stale_mail(s) {
                    return close(s);
                }
                close(s);
                pick(s, tx);
            })
            .disabled(!enabled);
        if matches!(label, "删除" | "彻底删除") {
            menu = menu.danger();
        }
    }
    Some(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn short_text_menu_reaches_paste() {
        for height in [160.0, 92.0] {
            let clipboard = rune::clipboard::memory();
            clipboard.set_text("sample");
            let mut rt = rune::Runtime::new(
                State::default(),
                |s, cx| {
                    let k = crate::theme::kit(false);
                    let (w, h) = cx.window_size();
                    let field = rune::text_input(&s.composer, crate::theme::font(&k, 13., 400.))
                        .key("input")
                        .label("Message")
                        .size(160., 32.)
                        .on_edit(|s: &mut State| &mut s.composer);
                    el().child(field)
                        .children(text_layer(s, &k, [w, h], 1., [0., 0.], None))
                },
                (240., height),
                rune::Env::new(false, 1.0),
            );
            rt.set_in_window_popup_menus(true);
            rt.set_on_popup_menu(Some(open_popup));
            rt.use_clipboard(&clipboard);
            rt.frame(0.);
            let (x, y) = rt.find("input").unwrap();
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(0.);
            let nodes = rt.accessibility_tree().nodes;
            let mut menus = nodes
                .iter()
                .filter(|(_, n)| n.role() == rune::rune_a11y::Role::Menu);
            let (_, menu) = menus.next().expect("text menu");
            assert_eq!(menu.label(), Some(tr("菜单").as_str()));
            assert!(menus.next().is_none());
            assert!(!nodes.iter().any(|(_, n)| {
                n.author_id() == Some("standard-text-menu-layer")
                    && n.role() == rune::rune_a11y::Role::Button
            }));
            let (x, y) = rt.find("standard-text-menu").unwrap();
            rt.wheel(x, y, -400.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let paste = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("context-item-2"))
                .expect("Paste");
            assert!((paste.visible[3] - paste.rect[3]).abs() < 0.5, "{height}");
            let (x, y) = rt.find("context-item-2").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..4 {
                rt.frame(0.);
            }
            assert_eq!(rt.state.composer.text, "sample");
            assert!(!is_standard_open(&rt.state));
        }
    }

    #[test]
    fn a_card_under_its_menu_is_still_the_card_on_screen() {
        let mut s = State {
            panel: Some(PANEL.into()),
            menu_over: Some("content".into()),
            ..State::default()
        };
        assert!(shows(&s, "content"));
        assert!(!shows(&s, super::super::space::CARD));
        close(&mut s);
        assert!(shows(&s, "content"));
        assert_eq!(s.panel.as_deref(), Some("content"));
        s.panel = Some("usage".into());
        assert!(!shows(&s, "content"));
    }
}
