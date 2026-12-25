//! CSV text: its fields, and changes that leave every other field as the file wrote it, quotes,
//! line ends and all.
use std::borrow::Cow;
use std::collections::BTreeMap;

use super::change::{Change, Op};
use super::formula::Move;
use super::{MAX_COL, MAX_ROW};

/// The largest file a space holds; edits far out to the right or bottom would make more.
const LARGEST: usize = 25 * 1024 * 1024;

pub(crate) struct Field<'a> {
    /// As the file writes it.
    pub raw: &'a str,
    pub value: String,
    /// What comes after it: the separator, a line end, or nothing at the end of the file.
    after: &'a str,
    /// The last of its line.
    pub last: bool,
    /// Its closing quote is missing, so all to the end of the file is in it.
    open: bool,
}

pub(crate) fn fields(text: &str, comma: char) -> impl Iterator<Item = Field<'_>> {
    let mut from = 0;
    // A separator at the very end has an empty field after it, a line end nothing.
    let mut more = !text.is_empty();
    std::iter::from_fn(move || {
        if !std::mem::take(&mut more) {
            return None;
        }
        let rest = &text[from..];
        let mut value = String::new();
        let mut quoted = false;
        let mut chars = rest.char_indices().peekable();
        let (mut end, mut after) = (rest.len(), "");
        while let Some((at, c)) = chars.next() {
            if quoted {
                if c != '"' {
                    value.push(c);
                } else if chars.next_if(|(_, c)| *c == '"').is_some() {
                    value.push('"');
                } else {
                    quoted = false;
                }
            } else if c == '"' && value.is_empty() {
                quoted = true;
            } else if c == comma || c == '\n' || c == '\r' {
                let long = if rest[at..].starts_with("\r\n") {
                    2
                } else {
                    c.len_utf8()
                };
                (end, after) = (at, &rest[at..at + long]);
                break;
            } else {
                value.push(c);
            }
        }
        from += end + after.len();
        let last = !after.starts_with(comma);
        more = !last || from < text.len();
        Some(Field {
            raw: &rest[..end],
            value,
            after,
            last,
            open: quoted,
        })
    })
}

struct Line<'a> {
    text: Cow<'a, str>,
    end: &'a str,
}

fn split(line: &str, comma: char) -> Vec<&str> {
    if line.is_empty() {
        return vec![""];
    }
    fields(line, comma).map(|field| field.raw).collect()
}

/// The same text with these changes made to it, one after another.
pub(super) fn change(text: &str, comma: char, changes: &[Change]) -> Result<String, String> {
    let mut lines: Vec<Line> = Vec::new();
    let (mut from, mut at) = (0, 0);
    for field in fields(text, comma) {
        at += field.raw.len();
        if field.last {
            let line = &text[from..at];
            lines.push(Line {
                // Left open, it would take in whatever is written after it.
                text: if field.open {
                    Cow::Owned(format!("{line}\""))
                } else {
                    Cow::Borrowed(line)
                },
                end: field.after,
            });
            from = at + field.after.len();
        }
        at += field.after.len();
        if lines.len() > MAX_ROW as usize {
            return Err("表格太大，不能在这里改".into());
        }
    }
    let new_line = if text.contains("\r\n") {
        "\r\n"
    } else if text.contains('\r') && !text.contains('\n') {
        "\r"
    } else {
        "\n"
    };
    let mut size = text.len();
    let mut grow = |by: usize| {
        size = size.saturating_add(by);
        if size > LARGEST {
            Err("文件最大 25 MB")
        } else {
            Ok(())
        }
    };
    let mut rest = changes;
    while let Some(first) = rest.first() {
        let Change::Op(op) = first else {
            // Every edit up to the next operation, a line at a time.
            let mut by_line: BTreeMap<usize, BTreeMap<usize, &str>> = BTreeMap::new();
            while let Some((Change::Cell(edit), after)) = rest.split_first() {
                if edit.row >= MAX_ROW || edit.col >= MAX_COL {
                    return Err("超出了表格的范围".into());
                }
                let line = by_line.entry(edit.row as usize).or_default();
                line.insert(edit.col as usize, &edit.value);
                rest = after;
            }
            for (row, edits) in by_line {
                if row >= lines.len() && edits.values().all(|value| value.is_empty()) {
                    continue;
                }
                while row >= lines.len() {
                    grow(new_line.len())?;
                    // A file without a last line end stays one.
                    let end = match lines.last_mut() {
                        Some(last) => std::mem::replace(&mut last.end, new_line),
                        None => new_line,
                    };
                    lines.push(Line {
                        text: Cow::Borrowed(""),
                        end,
                    });
                }
                let line = lines[row].text.to_string();
                let mut parts: Vec<Cow<str>> =
                    split(&line, comma).into_iter().map(Cow::Borrowed).collect();
                for (col, value) in edits {
                    if col >= parts.len() && value.is_empty() {
                        continue;
                    }
                    grow(value.len() + (col + 1).saturating_sub(parts.len()))?;
                    if col >= parts.len() {
                        parts.resize(col + 1, Cow::Borrowed(""));
                    }
                    parts[col] = if value.contains([comma, '"', '\n', '\r']) {
                        Cow::Owned(format!("\"{}\"", value.replace('"', "\"\"")))
                    } else {
                        Cow::Borrowed(value)
                    };
                }
                lines[row].text = Cow::Owned(parts.join(comma.encode_utf8(&mut [0; 4])));
            }
            continue;
        };
        rest = &rest[1..];
        moved(&mut lines, comma, new_line, op, &mut grow)?;
    }
    let out: String = lines
        .iter()
        .flat_map(|line| [line.text.as_ref(), line.end])
        .collect();
    if out.len() > LARGEST {
        return Err("文件最大 25 MB".into());
    }
    Ok(out)
}

/// Rows or columns put in or taken out: all a CSV, which has no looks, can have done to it.
fn moved<'a>(
    lines: &mut Vec<Line<'a>>,
    comma: char,
    new_line: &'a str,
    op: &Op,
    grow: &mut dyn FnMut(usize) -> Result<(), &'static str>,
) -> Result<(), String> {
    let Some(to) = Move::of(op) else {
        return Err("CSV 不能存格式".into());
    };
    let (at, count) = (to.at as usize, to.count as usize);
    let (end, used) = if to.rows {
        (MAX_ROW, lines.len())
    } else {
        let wide = lines.iter().map(|line| split(&line.text, comma).len());
        (MAX_COL, wide.max().unwrap_or(0))
    };
    if !to.fits() || (to.insert && used + count > end as usize) {
        return Err("超出了表格的范围".into());
    }
    if !to.rows {
        for line in lines {
            let mut parts = split(&line.text, comma);
            if at >= parts.len() {
                continue;
            }
            if to.insert {
                grow(count)?;
                parts.splice(at..at, vec![""; count]);
            } else {
                parts.drain(at..(at + count).min(parts.len()));
            }
            let text = parts.join(comma.encode_utf8(&mut [0; 4]));
            line.text = Cow::Owned(text);
        }
    } else if at < lines.len() {
        if to.insert {
            // As wide as the rows around it, or a program reading the file trips over it.
            let wide = split(&lines[at.saturating_sub(1)].text, comma).len() - 1;
            grow(count.saturating_mul(wide + new_line.len()))?;
            let text = comma.to_string().repeat(wide);
            let new = (0..count).map(|_| Line {
                text: Cow::Owned(text.clone()),
                end: new_line,
            });
            lines.splice(at..at, new);
        } else {
            lines.drain(at..(at + count).min(lines.len()));
        }
    }
    Ok(())
}
