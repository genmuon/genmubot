//! Changing the shape and the look of an open sheet: rows and columns in and out, fills, number
//! formats, widths, undo, find, and the row of keys at the foot.
use std::rc::Rc;

use genmubot_client_core::collab::sheet::{self, Align, Book, Change, Kind, Look, NO_COLOR, Op};
use rune::{Color, El, Key, ScrollSpec, Side, TextEdit, Tx, el, row, text};
use rune_kit::TextInput;
use serde_json::Value;

use super::super::super::{icon_key, icons, menu::Menu, tabs};
use super::{
    Data, Doc, KEY, PREVIEW, Reply, book_of, cell_key, commit, extent, flush, range, set_as,
};
use crate::model::State;
use crate::theme::{font, tr};

/// The server's words for a change made with another file on screen, and for an undo of one.
pub(super) const CHANGED: &str = "文件刚被改过，看一下再试一次";
const NO_UNDO: &str = "文件后来又改过，不能撤销";
/// How far back undo goes.
const UNDO: usize = 100;
/// The fills and the inks the colour menu offers, pale enough and dark enough to read.
const FILLS: [u32; 7] = [
    0xFFF2CC, 0xFCE4D6, 0xFFC7CE, 0xE4DFEC, 0xDDEBF7, 0xE2EFDA, 0xD9D9D9,
];
const INKS: [u32; 7] = [
    0x9C6500, 0xC55A11, 0xC00000, 0x7030A0, 0x1F5FBF, 0x2E7D32, 0x7F7F7F,
];
const FORMATS: [(&str, &str, &str); 6] = [
    ("常规", "General", "1234.5"),
    ("千分位", "#,##0.00", "1,234.50"),
    ("百分比", "0.00%", "12.50%"),
    ("货币", "\"¥\"#,##0.00", "¥1,234.50"),
    ("日期", "yyyy/m/d", "2026/1/1"),
    ("文本", "@", "001"),
];

/// Something done to the file, or what takes it back.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Step {
    /// Cells of a sheet set to these.
    Cells(String, Vec<((u32, u32), String)>),
    Op(Op),
    /// Rows or columns taken out, put back by the version kept before, over only the state of the
    /// file it `left`.
    Back {
        version: String,
        left: String,
        again: Op,
    },
}

impl Step {
    /// Whether it moves cells, so nothing is typed until the file is read again.
    pub(super) fn moves(&self) -> bool {
        matches!(
            self,
            Step::Op(Op::Insert { .. } | Op::Remove { .. }) | Step::Back { .. }
        )
    }
}

/// Which list takes a step's opposite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum To {
    Undo,
    Redo,
}

/// A step on its way: itself, its opposite where that is known, and where that goes.
pub(super) type Asking = (Step, Option<Step>, To);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Open {
    Cell,
    Row,
    Col,
    Color,
    Align,
    Format,
}

pub(super) fn keep_step(doc: &mut Doc, to: To, step: Step) {
    let list = match to {
        To::Undo => &mut doc.undo,
        To::Redo => &mut doc.redo,
    };
    if list.len() == UNDO {
        list.remove(0);
    }
    list.push(step);
}

/// A change to the open sheet, by the person.
fn act(s: &mut State, key: &str, op: impl FnOnce(String) -> Op) {
    commit(s, key);
    let Some(name) = book_of(s, key)
        .and_then(|book| Some(book.sheets.get(s.space.sheets.get(key)?.at)?.name.clone()))
    else {
        return;
    };
    if let Some(doc) = s.space.sheets.get_mut(key).filter(|doc| !doc.moving) {
        doc.redo.clear();
        ask(s, key, Step::Op(op(name)), To::Undo);
    }
}

fn ask(s: &mut State, key: &str, step: Step, to: To) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    // A save that failed is settled first: what was typed belongs where the cells are now.
    if doc.moving || (doc.error.is_some() && !doc.waiting.is_empty()) {
        return;
    }
    doc.error = None;
    doc.moving = step.moves();
    doc.asks.push_back((step, to));
    run(s, key);
}

/// Sends the next change once everything before it is in the file and on screen.
pub(super) fn run(s: &mut State, key: &str) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let idle = doc.asking.is_none()
        && doc.sending.is_empty()
        && doc.waiting.is_empty()
        && !doc.reading
        && !doc.stale;
    let Some(Ok(book)) = doc.book.as_mut().filter(|_| idle) else {
        return;
    };
    let Some((step, to)) = doc.asks.pop_front() else {
        return;
    };
    // Rows put in go again only as empty as they came: others may have typed there since.
    if to == To::Redo && matches!(&step, Step::Op(op) if takes_words(book, op)) {
        doc.moving = false;
        doc.forget();
        doc.error = Some(NO_UNDO.into());
        return;
    }
    let base = match &step {
        Step::Back { left, .. } => Some(left.clone()),
        // Rows and columns move on exactly what is on screen.
        _ if step.moves() => {
            if doc.seen != doc.base {
                doc.undo.clear();
                doc.redo.clear();
                doc.kept.clear();
            }
            doc.seen.clone()
        }
        _ => doc.base.clone(),
    };
    let (op, opposite) = match &step {
        Step::Cells(..) => return,
        Step::Back { version, again, .. } => (
            Op::Back {
                version: version.clone(),
            },
            Some(Step::Op(again.clone())),
        ),
        Step::Op(op) => (op.clone(), draw(Rc::make_mut(book), op).map(Step::Op)),
    };
    doc.asking = Some((step, opposite, to));
    match s.space.queue(super::Op::SheetSave {
        path: key.to_owned(),
        edits: vec![Change::Op(op)],
        base,
        undo: None,
    }) {
        Some(action) => s.dispatch(action),
        None => landed(s, key, Err(tr("没能保存"))),
    }
}

/// Whether a change takes out rows or columns that hold anything.
fn takes_words(book: &Book, op: &Op) -> bool {
    let Op::Remove {
        sheet,
        rows,
        at,
        count,
    } = op
    else {
        return false;
    };
    let gone = *at..at.saturating_add(*count);
    let sheet = book.sheets.iter().find(|each| each.name == *sheet);
    sheet.is_some_and(|sheet| {
        sheet.cells.iter().any(|((r, c), cell)| {
            gone.contains(if *rows { r } else { c }) && !cell.input.is_empty()
        })
    })
}

/// The change on screen before the file has it, and what takes it back. Rows and columns that
/// move wait for the file.
fn draw(book: &mut Book, op: &Op) -> Option<Op> {
    let at = |name: &str| book.sheets.iter().position(|sheet| sheet.name == name);
    match op {
        Op::Look { sheet, block, look } => {
            let cells = book.restyle(at(sheet)?, *block, look);
            Some(Op::Styles {
                sheet: sheet.clone(),
                cells,
            })
        }
        Op::Styles { sheet, cells } => {
            let i = at(sheet)?;
            let held = &book.sheets[i];
            let before = cells
                .iter()
                .map(|&(r, c, _)| (r, c, held.style_at(r, c)))
                .collect();
            book.set_styles(i, cells);
            Some(Op::Styles {
                sheet: sheet.clone(),
                cells: before,
            })
        }
        Op::Width {
            sheet,
            from,
            to,
            width,
        } => {
            let i = at(sheet)?;
            let before = book.sheets[i].width_of(*from);
            for col in *from..=*to {
                book.sheets[i].widths.insert(col, *width);
            }
            Some(Op::Width {
                sheet: sheet.clone(),
                from: *from,
                to: *to,
                width: before,
            })
        }
        Op::Insert {
            sheet,
            rows,
            at,
            count,
        } => Some(Op::Remove {
            sheet: sheet.clone(),
            rows: *rows,
            at: *at,
            count: *count,
        }),
        // Its opposite is the version the save answers with.
        Op::Remove { .. } | Op::Back { .. } => None,
    }
}

/// A change answered. The file is read again either way: it says what the change came to.
pub(super) fn landed(s: &mut State, key: &str, reply: Result<Reply, String>) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let Some((step, opposite, to)) = doc.asking.take() else {
        return;
    };
    doc.stale = true;
    match reply {
        Ok(Reply::Changed(said)) => {
            doc.asks.clear();
            doc.forget();
            doc.error = Some(if to == To::Redo { NO_UNDO.into() } else { said });
        }
        Ok(reply) => {
            let item = match reply {
                Reply::Json(item) => item,
                _ => Value::Null,
            };
            doc.answered(&item);
            let opposite = match step {
                Step::Op(again @ Op::Remove { .. }) => {
                    item["before"].as_str().map(|version| Step::Back {
                        version: version.to_owned(),
                        left: doc.base.clone().unwrap_or_default(),
                        again,
                    })
                }
                _ => opposite,
            };
            if let Some(step) = opposite {
                keep_step(doc, to, step);
            }
        }
        Err(error) => {
            doc.asks.clear();
            // What comes after it on the same list is for the file it would have left.
            if step.moves() {
                match to {
                    To::Undo => doc.redo.clear(),
                    To::Redo => doc.undo.clear(),
                }
            }
            doc.error = Some(error);
        }
    }
}

/// The last change taken back, or done again.
pub(super) fn undo(s: &mut State, key: &str, again: bool) {
    commit(s, key);
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    // One still on its way is not on the list yet.
    if doc.moving || doc.asking.is_some() || !doc.asks.is_empty() {
        return;
    }
    let (list, to) = if again {
        (&mut doc.redo, To::Undo)
    } else {
        (&mut doc.undo, To::Redo)
    };
    let step = list.pop();
    // Others changed the file since the last save here, and may have moved what is on the list.
    if step.as_ref().is_some_and(Step::moves) && doc.seen != doc.base {
        doc.forget();
        doc.error = Some(NO_UNDO.into());
        return;
    }
    match step {
        Some(Step::Cells(sheet, cells)) => {
            let Some(book) = book_of(s, key) else { return };
            let (Some(at), Some(doc)) = (
                book.sheets.iter().position(|each| each.name == sheet),
                s.space.sheets.get_mut(key),
            ) else {
                return;
            };
            doc.at = at;
            if let (Some(first), Some(last)) = (cells.first(), cells.last()) {
                (doc.cursor, doc.anchor) = (first.0, last.0);
            }
            set_as(s, key, cells, to);
        }
        Some(step) => ask(s, key, step, to),
        None => {}
    }
}

/// The selection, cut to what the sheet holds when all of it is more than one change takes.
fn block(doc: &Doc, book: &Book) -> (u32, u32, u32, u32) {
    let (r0, c0, r1, c1) = range(doc);
    let Some(sheet) = book.sheets.get(doc.at) else {
        return (r0, c0, r1, c1);
    };
    if u64::from(r1 - r0 + 1) * u64::from(c1 - c0 + 1) <= sheet::CHANGE_LIMIT as u64 {
        return (r0, c0, r1, c1);
    }
    let last = |used: u32, from: u32, to: u32| to.min(used.saturating_sub(1).max(from));
    (r0, c0, last(sheet.rows, r0, r1), last(sheet.cols, c0, c1))
}

pub(super) fn look(s: &mut State, key: &str, look: Look) {
    commit(s, key);
    let Some(book) = book_of(s, key).filter(|book| book.kind == Kind::Excel) else {
        return;
    };
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let block = block(doc, &book);
    if (block.2 - block.0 + 1) as usize * (block.3 - block.1 + 1) as usize > sheet::CHANGE_LIMIT {
        doc.error = Some(tr("一次最多改两万格"));
        return;
    }
    act(s, key, |sheet| Op::Look { sheet, block, look });
}

/// Bold or italic over the selection, as the chosen cell does not have it.
pub(super) fn toggle(s: &mut State, key: &str, italic: bool) {
    let Some(on) = book_of(s, key).and_then(|book| {
        let style = chosen(&book, s.space.sheets.get(key)?)?;
        Some(if italic { style.italic } else { style.bold })
    }) else {
        return;
    };
    let mut change = Look::default();
    *(if italic {
        &mut change.italic
    } else {
        &mut change.bold
    }) = Some(!on);
    look(s, key, change);
}

fn chosen(book: &Book, doc: &Doc) -> Option<sheet::Style> {
    let (row, col) = doc.cursor;
    let style = book.sheets.get(doc.at)?.style_at(row, col);
    Some(book.styles.get(style).cloned().unwrap_or_default())
}

/// Rows or columns as many as are selected, put in before or after them, or taken out.
fn shift(s: &mut State, key: &str, rows: bool, insert: Option<bool>) {
    let Some(doc) = s.space.sheets.get(key) else {
        return;
    };
    let (r0, c0, r1, c1) = range(doc);
    let (from, to) = if rows { (r0, r1) } else { (c0, c1) };
    let count = to - from + 1;
    act(s, key, |sheet| match insert {
        Some(after) => Op::Insert {
            sheet,
            rows,
            at: if after { to + 1 } else { from },
            count,
        },
        None => Op::Remove {
            sheet,
            rows,
            at: from,
            count,
        },
    });
}

/// A column dragged to a width: kept in an Excel file that can be written, else only seen.
pub(super) fn widen(s: &mut State, key: &str, writable: bool, col: u32, width: f32) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let at = doc.at;
    let Some(Ok(book)) = &mut doc.book else {
        return;
    };
    if writable && book.kind == Kind::Excel {
        act(s, key, |sheet| Op::Width {
            sheet,
            from: col,
            to: col,
            width,
        });
    } else if let Some(sheet) = Rc::make_mut(book).sheets.get_mut(at) {
        sheet.widths.insert(col, width);
    }
}

pub(super) fn open(s: &mut State, key: &str, what: Open, anchor: String) {
    commit(s, key);
    if let Some(doc) = s.space.sheets.get_mut(key) {
        doc.menu = Some((what, anchor));
    }
}

/// The menu open over the sheet.
pub(super) fn overlay(s: &State, d: &Data, doc: &Doc) -> Option<El> {
    let k = &d.kit;
    let (what, anchor) = doc.menu.clone()?;
    let item = |menu: Menu, name: &str, label: &str, action: fn(&mut State, &str)| {
        let key = d.key.clone();
        menu.item(format!("sheet-{name}"), tr(label), move |s: &mut State| {
            if let Some(doc) = s.space.sheets.get_mut(&key) {
                doc.menu = None;
            }
            action(s, &key)
        })
    };
    let mut menu = Menu::new(260.0);
    match what {
        Open::Cell | Open::Row | Open::Col => {
            let key = d.key.clone();
            menu = menu.item_tx("sheet-copy", tr("复制"), move |s: &mut State, tx| {
                close(s, &key);
                super::copy(s, &key, tx);
            });
            if d.writable {
                let key = d.key.clone();
                menu = menu.item_tx("sheet-paste", tr("粘贴"), move |s: &mut State, tx| {
                    close(s, &key);
                    super::paste_from(&key, tx);
                });
                menu = item(menu, "clear", "清空", super::clear);
                if what != Open::Col {
                    menu = menu.sep();
                    menu = item(menu, "row-above", "上方插入行", |s, key| {
                        shift(s, key, true, Some(false))
                    });
                    menu = item(menu, "row-below", "下方插入行", |s, key| {
                        shift(s, key, true, Some(true))
                    });
                }
                if what != Open::Row {
                    menu = menu.sep();
                    menu = item(menu, "col-left", "左侧插入列", |s, key| {
                        shift(s, key, false, Some(false))
                    });
                    menu = item(menu, "col-right", "右侧插入列", |s, key| {
                        shift(s, key, false, Some(true))
                    });
                }
                menu = menu.sep();
                if what != Open::Col {
                    menu = item(menu, "row-delete", "删除行", |s, key| {
                        shift(s, key, true, None)
                    })
                    .danger();
                }
                if what != Open::Row {
                    menu = item(menu, "col-delete", "删除列", |s, key| {
                        shift(s, key, false, None)
                    })
                    .danger();
                }
            }
        }
        Open::Align => {
            let style = chosen(&d.book, doc)?;
            for (name, label, glyph, align) in [
                ("left", "左对齐", &icons::ALIGN_LEFT, Align::Left),
                ("center", "居中", &icons::ALIGN_CENTER, Align::Center),
                ("right", "右对齐", &icons::ALIGN_RIGHT, Align::Right),
            ] {
                let (key, on) = (d.key.clone(), style.align == align);
                menu = menu
                    .item(format!("sheet-align-{name}"), tr(label), move |s| {
                        close(s, &key);
                        // Chosen again, it is as the cell's kind says.
                        let align = Some(if on { Align::General } else { align });
                        look(
                            s,
                            &key,
                            Look {
                                align,
                                ..Look::default()
                            },
                        );
                    })
                    .icon(glyph)
                    .checked(on);
            }
            let (key, on) = (d.key.clone(), style.wrap);
            menu = menu
                .sep()
                .item("sheet-wrap", tr("自动换行"), move |s| {
                    close(s, &key);
                    look(
                        s,
                        &key,
                        Look {
                            wrap: Some(!on),
                            ..Look::default()
                        },
                    );
                })
                .checked(on);
        }
        Open::Format => {
            let style = chosen(&d.book, doc)?;
            for (i, (label, code, sample)) in FORMATS.into_iter().enumerate() {
                let key = d.key.clone();
                menu = menu
                    .item(format!("sheet-format-{i}"), tr(label), move |s| {
                        close(s, &key);
                        look(
                            s,
                            &key,
                            Look {
                                format: Some(code.into()),
                                ..Look::default()
                            },
                        );
                    })
                    .detail(sample)
                    .checked(style.format == code);
            }
        }
        Open::Color => {
            let style = chosen(&d.book, doc)?;
            menu = menu
                .raw(swatches(d, "底色", false, style.fill), 236.0, 32.0)
                .raw(swatches(d, "颜色", true, style.color), 236.0, 32.0);
        }
    }
    let size = menu.size(k);
    let align = match (rune::memo::layout(&anchor), rune::memo::layout(KEY)) {
        (Some(at), Some(card)) if at[0] + size[0] > card[0] + card[2] => rune::Align::End,
        _ => rune::Align::Start,
    };
    let (side, label) = match what {
        Open::Cell | Open::Row | Open::Col => (Side::Bottom, "表格"),
        Open::Color => (Side::Top, "颜色"),
        Open::Align => (Side::Top, "对齐"),
        Open::Format => (Side::Top, "数字格式"),
    };
    let key = d.key.clone();
    Some(
        crate::theme::surface(
            crate::view::clip_inside(menu.rows(k), [crate::theme::corner(s, 17); 4]),
            s,
            k,
            17,
        )
        .key("sheet-menu")
        .role("menu")
        .focus_group()
        .label(tr(label))
        .w(size[0])
        .h(size[1])
        .anchored_fit(anchor, side, align, 6.0)
        .focus_return(KEY)
        .modal(true, move |s: &mut State| close(s, &key)),
    )
}

fn close(s: &mut State, key: &str) {
    if let Some(doc) = s.space.sheets.get_mut(key) {
        doc.menu = None;
    }
}

/// A line of colours, the first of them none.
fn swatches(d: &Data, label: &str, ink: bool, now: Option<u32>) -> El {
    let k = &d.kit;
    let mut line = row()
        .role("group")
        .label(tr(label))
        .w_full()
        .h(32.0)
        .gap(4.0)
        .center();
    let colors = if ink { INKS } else { FILLS };
    for (i, color) in std::iter::once(NO_COLOR).chain(colors).enumerate() {
        let shade = crate::theme::parse(&format!("#{color:06x}")).filter(|_| color != NO_COLOR);
        let on = now.unwrap_or(NO_COLOR) == color;
        let mut one = row()
            .key(format!("sheet-{}-{i}", if ink { "ink" } else { "fill" }))
            .role("menuitemradio")
            .label(if color == NO_COLOR {
                tr("默认")
            } else {
                format!("#{color:06X}")
            })
            .w(24.0)
            .h(24.0)
            .radius(crate::theme::radius::XS)
            .center()
            .fill(if ink {
                d.paper
            } else {
                shade.unwrap_or(d.paper)
            })
            .border(1.0, d.edge);
        if ink {
            one = one.child(
                text("A")
                    .font(font(k, 14.0, 600.0))
                    .color(shade.unwrap_or(k.c.text_base)),
            );
        }
        if on {
            one = one.outline(1.5, 1.0, crate::theme::accent_line(k, k.c.bg_accent));
        }
        let key = d.key.clone();
        line = line.child(one.on_press(move |s: &mut State| {
            close(s, &key);
            let mut change = Look::default();
            *(if ink {
                &mut change.color
            } else {
                &mut change.fill
            }) = Some(color);
            look(s, &key, change);
        }));
    }
    line
}

/// The foot: the workbook's sheets, what the selection adds up to, and the keys.
pub(super) fn foot(d: &Data, doc: &Doc) -> El {
    let k = &d.kit;
    let mut sheets = row()
        .key("sheet-tabs-scroll")
        .grow(1.0)
        // A phone's width gives the names a line of their own.
        .min_w(if d.book.sheets.len() > 1 { 160.0 } else { 0.0 })
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_x();
    if d.book.sheets.len() > 1 {
        let mut strip = tabs::choices(k, "sheet-tabs", "工作表");
        for (i, each) in d.book.sheets.iter().enumerate() {
            let key = d.key.clone();
            strip = strip.child(tabs::choice_on(
                k,
                "sheet-tabs",
                &format!("sheet-tab-{i}"),
                &each.name,
                i == doc.at,
                false,
                move |s: &mut State| {
                    commit(s, &key);
                    if let Some(doc) = s.space.sheets.get_mut(&key) {
                        doc.at = i;
                        (doc.cursor, doc.anchor) = ((0, 0), (0, 0));
                    }
                },
            ));
        }
        sheets = sheets.child(strip);
    }
    let mut foot = row()
        .key("sheet-foot")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .center_y()
        .child(sheets);
    if let Some(edit) = &doc.find {
        return foot.child(finder(d, doc, edit));
    }
    if let Some([count, sum, mean]) = d.book.summary(d.at, d.range) {
        let t = genmubot_client_core::i18n::t;
        foot = foot.child(
            text(
                [
                    t("合计 {0}", &[&sum]),
                    t("平均 {0}", &[&mean]),
                    t("计数 {0}", &[&count]),
                ]
                .join("  "),
            )
            .key("sheet-sum")
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_weak)
            .max_lines(1)
            .min_w(0.0),
        );
    }
    let key =
        |name: &str, label: &str, glyph, on: bool, off: bool, action: fn(&mut State, &str)| {
            let id = d.key.clone();
            let shape = if on {
                icon_key::Look::secondary()
            } else {
                icon_key::Look::default()
            };
            let button = icon_key::icon_key(
                format!("sheet-key-{name}"),
                tr(label),
                glyph,
                28.0,
                k,
                shape.disabled(off),
                move |s| action(s, &id),
            )
            .shrink();
            if on {
                button
            } else {
                button.fill(Color::TRANSPARENT)
            }
        };
    let mut keys = row().gap(1.0).center_y().shrink();
    if d.writable {
        keys = keys
            .child(key(
                "undo",
                "撤销编辑",
                &icons::UNDO,
                false,
                doc.undo.is_empty(),
                |s, key| undo(s, key, false),
            ))
            .child(key(
                "redo",
                "重做",
                &icons::REDO,
                false,
                doc.redo.is_empty(),
                |s, key| undo(s, key, true),
            ));
        if d.book.kind == Kind::Excel {
            let style = chosen(&d.book, doc).unwrap_or_default();
            let line = || el().w(1.0).h(15.0).mx(4.0).fill(crate::theme::separator(k));
            keys = keys
                .child(line())
                .child(key(
                    "bold",
                    "粗体",
                    &icons::BOLD_TEXT,
                    style.bold,
                    false,
                    |s, key| toggle(s, key, false),
                ))
                .child(key(
                    "italic",
                    "斜体",
                    &icons::ITALIC_TEXT,
                    style.italic,
                    false,
                    |s, key| toggle(s, key, true),
                ))
                .child(key(
                    "color",
                    "颜色",
                    &icons::FILL_COLOR,
                    false,
                    false,
                    |s, key| open(s, key, Open::Color, "sheet-key-color".into()),
                ))
                .child(key(
                    "align",
                    "对齐",
                    match style.align {
                        Align::Center => &icons::ALIGN_CENTER,
                        Align::Right => &icons::ALIGN_RIGHT,
                        _ => &icons::ALIGN_LEFT,
                    },
                    false,
                    false,
                    |s, key| open(s, key, Open::Align, "sheet-key-align".into()),
                ))
                .child(key(
                    "format",
                    "数字格式",
                    &icons::NUMBER_FORMAT,
                    false,
                    false,
                    |s, key| open(s, key, Open::Format, "sheet-key-format".into()),
                ))
                .child(line());
        }
    }
    foot.child(keys.child(key("find", "查找", &icons::SEARCH, false, false, seek)))
}

/// Opens the field to find in the sheet.
pub(super) fn seek(s: &mut State, key: &str) {
    commit(s, key);
    if let Some(doc) = s.space.sheets.get_mut(key) {
        let edit = doc.find.get_or_insert_with(TextEdit::default);
        edit.set_selection(0, edit.text.len());
        edit.focused = true;
    }
}

/// The cells that show these words, in reading order.
fn found(book: &Book, at: usize, words: &str) -> Vec<(u32, u32)> {
    let words = words.trim().to_lowercase();
    let Some(sheet) = book.sheets.get(at).filter(|_| !words.is_empty()) else {
        return vec![];
    };
    sheet
        .cells
        .iter()
        .filter(|((r, c), cell)| {
            !sheet.hidden_rows.contains(r)
                && !sheet.hidden_cols.contains(c)
                && cell.text.to_lowercase().contains(&words)
        })
        .map(|(at, _)| *at)
        .collect()
}

/// On to the next cell that shows the words, or back to the one before.
fn next(s: &mut State, key: &str, back: bool, tx: &mut Tx) {
    let (Some(book), Some(doc)) = (book_of(s, key), s.space.sheets.get_mut(key)) else {
        return;
    };
    let hits = found(
        &book,
        doc.at,
        doc.find.as_ref().map_or("", |edit| &edit.text),
    );
    let i = hits.partition_point(|at| *at < doc.cursor);
    let here = hits.get(i) == Some(&doc.cursor);
    let to = if back {
        i.checked_sub(1).or(hits.len().checked_sub(1))
    } else {
        Some(i + usize::from(here)).map(|i| if i < hits.len() { i } else { 0 })
    };
    if let Some(&to) = to.and_then(|i| hits.get(i)) {
        super::go(s, key, to, false, tx);
    }
}

fn finder(d: &Data, doc: &Doc, edit: &TextEdit) -> El {
    let k = &d.kit;
    let hits = found(&d.book, d.at, &edit.text);
    let at = hits.binary_search(&doc.cursor).map_or(0, |i| i + 1);
    let (keep, on_key, close_key) = (d.key.clone(), d.key.clone(), d.key.clone());
    let done = |s: &mut State, key: &str| {
        if let Some(doc) = s.space.sheets.get_mut(key) {
            doc.find = None;
        }
    };
    let step = |name: &str, label: &str, glyph, back: bool| {
        let key = d.key.clone();
        icon_key::icon_key_tx(
            format!("sheet-find-{name}"),
            tr(label),
            glyph,
            28.0,
            k,
            icon_key::Look::default().disabled(hits.is_empty()),
            move |s, tx| next(s, &key, back, tx),
        )
        .fill(Color::TRANSPARENT)
        .shrink()
    };
    row()
        .key("sheet-finder")
        .gap(1.0)
        .center_y()
        .shrink()
        .child(
            TextInput::new(edit)
                .label(tr("查找"))
                .placeholder(tr("查找"))
                .width(Some(180.0))
                .height(28.0)
                .on_edit(move |s: &mut State| {
                    s.space
                        .sheets
                        .entry(keep.clone())
                        .or_default()
                        .find
                        .get_or_insert_with(TextEdit::default)
                })
                .on_key(move |s: &mut State, event, tx| {
                    if s.space
                        .sheets
                        .get(&on_key)
                        .and_then(|doc| doc.find.as_ref())
                        .is_some_and(|edit| edit.preedit().is_some())
                    {
                        return false;
                    }
                    match event.key {
                        Key::Enter => next(s, &on_key, event.mods.shift, tx),
                        Key::Escape => done(s, &on_key),
                        _ => return false,
                    }
                    true
                })
                .build(k)
                .key("sheet-find")
                .focus_return(KEY),
        )
        .child(
            text(if edit.text.trim().is_empty() {
                String::new()
            } else {
                format!("{at}/{}", hits.len())
            })
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_weak)
            .max_lines(1)
            .px(6.0),
        )
        .child(step("back", "上一个", &icons::CHEVRON_UP, true))
        .child(step("next", "下一个", &icons::CHEVRON_DOWN, false))
        .child(
            icon_key::icon_key(
                "sheet-find-close",
                tr("关闭"),
                &icons::X,
                28.0,
                k,
                icon_key::Look::default(),
                move |s| done(s, &close_key),
            )
            .fill(Color::TRANSPARENT)
            .shrink(),
        )
}

/// Which row (or column) is `p` points on from the start of `at`.
pub(super) fn walk(len: impl Fn(u32) -> f32, at: u32, mut p: f32, end: u32) -> u32 {
    let mut i = at;
    while p < 0.0 && i > 0 {
        i -= 1;
        p += len(i);
    }
    while p >= len(i) && i + 1 < end {
        p -= len(i);
        i += 1;
    }
    i
}

/// The pointer held and dragged from `from`: the selection's other corner follows it.
pub(super) fn drag_select(
    s: &mut State,
    key: &str,
    writable: bool,
    from: (u32, u32),
    whole: Whole,
    drag: &rune::Drag,
    tx: &mut Tx,
) {
    if drag.phase != rune::Phase::Move || drag.dx.abs().max(drag.dy.abs()) < 4.0 {
        return;
    }
    let Some(book) = book_of(s, key) else { return };
    let Some(doc) = s.space.sheets.get(key) else {
        return;
    };
    let Some(sheet) = book.sheets.get(doc.at) else {
        return;
    };
    let (rows, cols) = extent(sheet, writable);
    let end = |list: &[u32]| list.last().map_or(1, |last| last + 1);
    let row = walk(|r| sheet.height_of(r), from.0, drag.y, end(&rows));
    let col = walk(|c| sheet.width_of(c), from.1, drag.x, end(&cols));
    let (to, seen) = match whole {
        Whole::Cell => ((row, col), (row, col)),
        Whole::Row => ((row, end(&cols) - 1), (row, 0)),
        Whole::Col => ((end(&rows) - 1, col), (0, col)),
    };
    if doc.cursor == from && doc.anchor == to {
        return;
    }
    commit(s, key);
    if let Some(doc) = s.space.sheets.get_mut(key) {
        (doc.cursor, doc.anchor) = (from, to);
    }
    // At an edge the sheet follows. The letters stay put, and need no scroll down.
    if whole != Whole::Col {
        tx.scroll_into_view(format!("{}/{}", super::row_key(seen.0), cell_key(seen)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Whole {
    Cell,
    Row,
    Col,
}

/// Sends what waits behind a change that landed.
pub(super) fn settle(s: &mut State, key: &str) {
    flush(s, key);
    if key != PREVIEW {
        run(s, key);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{loaded, saved, scene};
    use super::*;
    use crate::view::space::Reply;
    use rune::Runtime;

    /// The scene's workbook, open and connected; its path.
    fn workbook() -> (State, String) {
        let mut s = State::default();
        s.space.begin(Some(1));
        scene(&mut s);
        let (path, doc) = s.space.sheets.iter_mut().next().unwrap();
        let path = path.clone();
        if let Some(Ok(book)) = &mut doc.book {
            Rc::make_mut(book).kind = Kind::Excel;
        }
        (s, path)
    }

    /// The change on its way lands, and the file is read again as it is on screen.
    fn land(s: &mut State, path: &str, reply: Value) {
        let book = book_of(s, path).unwrap();
        saved(s, path, Ok(Reply::Json(reply)));
        let doc = s.space.sheets.get_mut(path).unwrap();
        assert!(doc.stale, "a changed file is read again");
        (doc.stale, doc.reading) = (false, true);
        let url = doc.url.clone();
        loaded(
            &mut s.space,
            path,
            &url,
            Ok(Reply::Sheet(Box::new((*book).clone()), "read".into())),
        );
        settle(s, path);
    }

    #[test]
    fn a_look_shows_at_once_and_is_taken_back_and_done_again() {
        let (mut s, path) = workbook();
        let bold = |s: &State| {
            let doc = &s.space.sheets[&path];
            chosen(&book_of(s, &path).unwrap(), doc).unwrap().bold
        };
        toggle(&mut s, &path, false);
        assert!(bold(&s) && s.space.sheets[&path].asking.is_some());
        land(&mut s, &path, Value::Null);
        undo(&mut s, &path, false);
        assert!(!bold(&s));
        land(&mut s, &path, Value::Null);
        let doc = &s.space.sheets[&path];
        assert_eq!((doc.undo.len(), doc.redo.len()), (0, 1));
        undo(&mut s, &path, true);
        assert!(bold(&s));
        land(&mut s, &path, Value::Null);
        assert_eq!(s.space.sheets[&path].undo.len(), 1);
    }

    #[test]
    fn typed_cells_go_first_and_nothing_is_typed_while_rows_move() {
        let (mut s, path) = workbook();
        super::super::set(&mut s, &path, vec![((2, 1), "new".into())]);
        shift(&mut s, &path, true, None);
        let doc = &s.space.sheets[&path];
        assert_eq!((doc.sending.len(), doc.asks.len()), (1, 1));
        super::super::start(&mut s, &path, Some("x"));
        assert!(s.space.sheets[&path].typing.is_none());
        saved(&mut s, &path, Ok(Reply::Json(Value::Null)));
        assert!(s.space.sheets[&path].asking.is_some());
        land(&mut s, &path, serde_json::json!({"before": "v1"}));
        let doc = &s.space.sheets[&path];
        assert!(!doc.moving);
        assert!(
            matches!(&doc.undo[..], [Step::Cells(..), Step::Back { version, .. }] if version == "v1")
        );
        // Put back, it can be taken out again.
        undo(&mut s, &path, false);
        land(&mut s, &path, Value::Null);
        assert!(matches!(
            &s.space.sheets[&path].redo[..],
            [Step::Op(Op::Remove {
                rows: true,
                at: 2,
                count: 2,
                ..
            })]
        ));
        // Then the words typed before it.
        undo(&mut s, &path, false);
        let doc = &s.space.sheets[&path];
        assert_eq!(doc.redo.len(), 2);
        assert_ne!(doc.sending[0].value, "new");
    }

    /// The file read again, in the state `state` and as `change` leaves the copy on screen.
    fn reread(s: &mut State, path: &str, state: &str, change: impl FnOnce(&mut Book)) {
        let mut book = (*book_of(s, path).unwrap()).clone();
        change(&mut book);
        let doc = s.space.sheets.get_mut(path).unwrap();
        (doc.stale, doc.reading) = (false, true);
        let url = doc.url.clone();
        let read = Reply::Sheet(Box::new(book), state.into());
        loaded(&mut s.space, path, &url, Ok(read));
        settle(s, path);
    }

    /// The save on its way: the state it was made on, and the one whose cells it gives back.
    fn sent(s: &State) -> (Option<&str>, Option<&str>) {
        let saves: Vec<_> = s
            .space
            .pending
            .iter()
            .filter_map(|request| match &request.op {
                crate::view::space::Op::SheetSave { base, undo, .. } => {
                    Some((base.as_deref(), undo.as_deref()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(saves.len(), 1, "one save at a time");
        saves[0]
    }

    fn answer(s: &mut State, path: &str, reply: Reply) {
        s.space.pending.clear();
        saved(s, path, Ok(reply));
    }

    fn ok(version: &str) -> Reply {
        Reply::Json(serde_json::json!({"version": version}))
    }

    fn type_in(s: &mut State, path: &str, at: (u32, u32), words: &str) {
        super::super::set(s, path, vec![(at, words.into())]);
    }

    #[test]
    fn each_save_is_made_on_what_the_one_before_left() {
        let (mut s, path) = workbook();
        reread(&mut s, &path, "v1", |_| {});
        type_in(&mut s, &path, (2, 1), "a");
        type_in(&mut s, &path, (3, 1), "b");
        assert_eq!(sent(&s), (Some("v1"), None));
        answer(&mut s, &path, ok("v2"));
        assert_eq!(sent(&s), (Some("v2"), None));
        // Rows go only from the file as it is on screen, and come back only over what that left.
        shift(&mut s, &path, true, None);
        answer(&mut s, &path, ok("v3"));
        assert_eq!(sent(&s), (Some("v3"), None));
        let gone = serde_json::json!({"version": "v4", "before": "id"});
        answer(&mut s, &path, Reply::Json(gone));
        reread(&mut s, &path, "v4", |_| {});
        undo(&mut s, &path, false);
        assert_eq!(sent(&s), (Some("v4"), None));
        // A server that does not say what a save left is not told either.
        answer(&mut s, &path, Reply::Json(Value::Null));
        reread(&mut s, &path, "v5", |_| {});
        type_in(&mut s, &path, (2, 1), "c");
        answer(&mut s, &path, Reply::Json(Value::Null));
        type_in(&mut s, &path, (2, 1), "d");
        assert_eq!(sent(&s), (None, None));
    }

    #[test]
    fn a_cell_refused_waits_on_screen_until_it_is_sent_again() {
        let (mut s, path) = workbook();
        reread(&mut s, &path, "v1", |_| {});
        type_in(&mut s, &path, (2, 1), "mine");
        answer(&mut s, &path, Reply::Changed("moved".into()));
        let doc = &s.space.sheets[&path];
        assert!(doc.stale && doc.undo.is_empty());
        assert_eq!(doc.error.as_deref(), Some("moved"));
        reread(&mut s, &path, "v2", |_| {});
        // Neither the next cell nor a connection that comes back sends it to where it is not
        // meant.
        type_in(&mut s, &path, (3, 1), "more");
        s.space.begin(None);
        s.space.begin(Some(1));
        super::super::keep(&mut s);
        let doc = &s.space.sheets[&path];
        assert_eq!((doc.waiting.len(), doc.sending.len()), (2, 0));
        assert_eq!(doc.error.as_deref(), Some("moved"));
        assert!(doc.waiting.values().any(|words| words == "mine"));
        let mut again = State::default();
        scene(&mut again);
        let book = again.space.sheets.values_mut().next().unwrap().book.take();
        s.space.sheets.get_mut(&path).unwrap().book = book;
        reread(&mut s, &path, "v3", |_| {});
        let mut rt = Runtime::new(
            s,
            crate::fixtures::window,
            (1180., 800.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        rt.state.space.pending.clear();
        rt.click("sheet-retry");
        assert_eq!(sent(&rt.state), (Some("v3"), None));
        let doc = &rt.state.space.sheets[&path];
        assert_eq!((doc.waiting.len(), doc.sending.len()), (0, 2));
    }

    #[test]
    fn rows_are_not_taken_out_of_a_file_others_changed_meanwhile() {
        let (mut s, path) = workbook();
        reread(&mut s, &path, "v1", |_| {});
        // Asked for before the save says that others typed too.
        type_in(&mut s, &path, (2, 1), "a");
        shift(&mut s, &path, true, None);
        let behind = serde_json::json!({"version": "v3", "behind": true});
        answer(&mut s, &path, Reply::Json(behind));
        let doc = &s.space.sheets[&path];
        assert!(
            doc.stale && doc.asking.is_none(),
            "read before anything moves"
        );
        reread(&mut s, &path, "v3", |_| {});
        let doc = &s.space.sheets[&path];
        assert!(doc.asking.is_none() && doc.asks.is_empty() && !doc.moving);
        assert_eq!(doc.error.as_deref(), Some(CHANGED));
        // Seen now, it goes, and what was typed before can still be undone.
        assert_eq!(doc.undo.len(), 1);
        shift(&mut s, &path, true, None);
        assert_eq!(sent(&s), (Some("v3"), None));
    }

    #[test]
    fn undoing_an_insertion_keeps_what_others_typed_into_it() {
        let insert = |version: &str| {
            let (mut s, path) = workbook();
            reread(&mut s, &path, "v1", |_| {});
            shift(&mut s, &path, true, Some(false));
            answer(&mut s, &path, ok("v2"));
            // Two rows are selected, and two empty ones are there now.
            reread(&mut s, &path, version, |book| {
                book.sheets[0].cells.retain(|(r, _), _| !(2..4).contains(r));
            });
            (s, path)
        };
        let (mut s, path) = insert("v2");
        undo(&mut s, &path, false);
        assert_eq!(sent(&s), (Some("v2"), None));
        // Changed before it was read again: where the rows are now is not known.
        let (mut s, path) = insert("v3");
        undo(&mut s, &path, false);
        let doc = &s.space.sheets[&path];
        assert!(doc.asking.is_none() && !doc.moving && doc.undo.is_empty());
        assert_eq!(doc.error.as_deref(), Some(NO_UNDO));
        // Typed into by someone else, and seen since.
        let (mut s, path) = insert("v2");
        type_in(&mut s, &path, (9, 0), "a");
        let behind = serde_json::json!({"version": "v4", "behind": true});
        answer(&mut s, &path, Reply::Json(behind));
        reread(&mut s, &path, "v4", |book| {
            book.sheets[0].cells.entry((3, 1)).or_default().input = "theirs".into();
        });
        undo(&mut s, &path, false);
        answer(&mut s, &path, ok("v5"));
        undo(&mut s, &path, false);
        let doc = &s.space.sheets[&path];
        assert!(doc.asking.is_none() && !doc.moving);
        assert_eq!(doc.error.as_deref(), Some(NO_UNDO));
    }

    #[test]
    fn a_cell_that_held_more_than_its_words_is_undone_from_what_the_server_kept() {
        let kept =
            |version: &str| Reply::Json(serde_json::json!({"version": version, "kept": true}));
        let (mut s, path) = workbook();
        reread(&mut s, &path, "v1", |_| {});
        type_in(&mut s, &path, (2, 1), "x");
        answer(&mut s, &path, kept("v2"));
        type_in(&mut s, &path, (3, 1), "y");
        answer(&mut s, &path, ok("v3"));
        undo(&mut s, &path, false);
        assert_eq!(sent(&s), (Some("v3"), None));
        // Not in one save with a cell given back.
        undo(&mut s, &path, false);
        answer(&mut s, &path, ok("v4"));
        assert_eq!(sent(&s), (Some("v4"), Some("v2")));
        answer(&mut s, &path, ok("v5"));
        let doc = &s.space.sheets[&path];
        assert!(doc.stale && doc.back.is_empty(), "read for what it holds");
        // Done again it is only typed, and undone while that is on its way it is still whole.
        undo(&mut s, &path, true);
        assert_eq!(sent(&s), (Some("v5"), None));
        undo(&mut s, &path, false);
        answer(&mut s, &path, kept("v6"));
        assert_eq!(sent(&s), (Some("v6"), Some("v6")));
    }

    #[test]
    fn a_change_refused_says_why_and_the_file_is_read_again() {
        let (mut s, path) = workbook();
        shift(&mut s, &path, false, Some(true));
        saved(&mut s, &path, Err("no".into()));
        let doc = &s.space.sheets[&path];
        assert!(doc.stale && doc.undo.is_empty() && doc.asks.is_empty());
        assert_eq!(doc.error.as_deref(), Some("no"));
    }

    #[test]
    fn the_pointer_selects_opens_the_menu_and_drags_a_width() {
        let (s, path) = workbook();
        let mut rt = Runtime::new(
            s,
            crate::fixtures::window,
            (1180., 800.),
            rune::Env::new(false, 1.),
        );
        let settle = |rt: &mut Runtime<State>| {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
        };
        settle(&mut rt);
        let mid =
            |rt: &Runtime<State>, key: &str| rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        let press = |rt: &mut Runtime<State>, (x, y): (f32, f32)| {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(rt);
        };
        let (from, to) = (mid(&rt, &cell_key((2, 1))), mid(&rt, &cell_key((4, 3))));
        press(&mut rt, to);
        assert_eq!(range(&rt.state.space.sheets[&path]), (4, 3, 4, 3));
        rt.pointer_down(from.0, from.1);
        rt.pointer_move((from.0 + to.0) / 2., (from.1 + to.1) / 2.);
        rt.pointer_move(to.0, to.1);
        rt.pointer_up(to.0, to.1);
        settle(&mut rt);
        assert_eq!(range(&rt.state.space.sheets[&path]), (2, 1, 4, 3));
        // A press picks one cell again, and a letter its whole column.
        press(&mut rt, from);
        assert_eq!(range(&rt.state.space.sheets[&path]), (2, 1, 2, 1));
        let letter = mid(&rt, "sheet-letter-2");
        press(&mut rt, letter);
        let picked = range(&rt.state.space.sheets[&path]);
        assert_eq!((picked.0, picked.1, picked.3), (0, 2, 2));
        rt.secondary_down(from.0, from.1);
        rt.secondary_up(from.0, from.1);
        settle(&mut rt);
        assert!(rt.find("sheet-row-delete").is_some());
        assert_eq!(
            range(&rt.state.space.sheets[&path]).2,
            2,
            "the cell under the pointer"
        );
        rt.click("sheet-clear");
        settle(&mut rt);
        assert!(rt.state.space.sheets[&path].menu.is_none());
        saved(&mut rt.state, &path, Ok(Reply::Json(Value::Null)));
        settle(&mut rt);
        let grip = mid(&rt, "sheet-grip-2");
        rt.pointer_down(grip.0, grip.1);
        rt.pointer_move(grip.0 + 40., grip.1);
        rt.pointer_up(grip.0 + 40., grip.1);
        settle(&mut rt);
        let doc = &rt.state.space.sheets[&path];
        assert_eq!(
            doc.book.as_ref().unwrap().as_ref().unwrap().sheets[0].width_of(2),
            300.0
        );
        assert!(matches!(
            &doc.asking,
            Some((Step::Op(Op::Width { from: 2, .. }), ..))
        ));
    }

    #[test]
    fn found_cells_are_walked_in_reading_order_and_round() {
        let (s, path) = workbook();
        let book = book_of(&s, &path).unwrap();
        let hits = found(&book, 0, " 1 ");
        assert!(hits.len() > 1 && hits.is_sorted());
        assert!(found(&book, 0, " ").is_empty());
        assert_eq!(walk(|_| 10.0, 5, 25.0, 100), 7);
        assert_eq!(walk(|_| 10.0, 5, -25.0, 100), 2);
        assert_eq!(walk(|_| 10.0, 5, -900.0, 100), 0);
        assert_eq!(walk(|_| 10.0, 5, 900.0, 8), 7);
    }
}
