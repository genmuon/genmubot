//! Formulas: how their references follow rows and columns that move, and what the common ones
//! come to, so a changed number shows in its totals without Excel.
// Known limit: no array formulas, defined names, structured references or functions beyond
// `call`'s; a cell holding one keeps the result the file stored.
use std::collections::{BTreeSet, HashMap};

use super::{column_name, format, Book, Kind, MAX_COL, MAX_ROW};

/// The most cells one working-out reads. Past it the rest keep the results they have.
const READ_LIMIT: usize = 2_000_000;
const LOST: &str = "#REF!";

/// One corner of a reference, each part with whether `$` holds it. `A:C` has no row, `1:3` no
/// column.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Corner {
    row: Option<(u32, bool)>,
    col: Option<(u32, bool)>,
}

impl Corner {
    fn read(word: &str) -> Option<Corner> {
        let held = word.starts_with('$');
        let rest = word.strip_prefix('$').unwrap_or(word);
        let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        if letters == 0 {
            let row: u32 = rest
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| rest.parse().ok())??;
            return (1..=MAX_ROW).contains(&row).then(|| Corner {
                row: Some((row - 1, held)),
                col: None,
            });
        }
        if letters > 3 {
            return None;
        }
        let col = rest[..letters].bytes().fold(0u32, |sum, b| {
            sum * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1)
        }) - 1;
        if col >= MAX_COL {
            return None;
        }
        let col = Some((col, held));
        let rest = &rest[letters..];
        if rest.is_empty() {
            return Some(Corner { row: None, col });
        }
        let held = rest.starts_with('$');
        let digits = rest.strip_prefix('$').unwrap_or(rest);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let row: u32 = digits.parse().ok()?;
        (1..=MAX_ROW).contains(&row).then(|| Corner {
            row: Some((row - 1, held)),
            col,
        })
    }

    fn write(&self) -> String {
        let hold = |held: bool| if held { "$" } else { "" };
        let mut out = String::new();
        if let Some((col, held)) = self.col {
            out += hold(held);
            out += &column_name(col);
        }
        if let Some((row, held)) = self.row {
            out += hold(held);
            out += &(row + 1).to_string();
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    from: Corner,
    to: Option<Corner>,
}

impl Area {
    fn write(&self) -> String {
        match self.to {
            Some(to) => format!("{}:{}", self.from.write(), to.write()),
            None => self.from.write(),
        }
    }

    /// First row, first column, last row, last column.
    fn bounds(&self) -> (u32, u32, u32, u32) {
        let to = self.to.unwrap_or(self.from);
        let row = |c: Corner, other: u32| c.row.map_or(other, |r| r.0);
        let col = |c: Corner, other: u32| c.col.map_or(other, |c| c.0);
        let (r0, r1) = (row(self.from, 0), row(to, MAX_ROW - 1));
        let (c0, c1) = (col(self.from, 0), col(to, MAX_COL - 1));
        (r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Text(String),
    Error(String),
    /// The sheet it names, if any, and the cells.
    Area(Option<String>, Area),
    Name(String),
    Function(String),
    Sign(&'static str),
    Open,
    Close,
    Comma,
    /// What this module does not read: another workbook, a table's column, an array.
    Other,
}

/// A formula's parts and where each is in it. An area's place leaves out its sheet's name.
fn tokens(formula: &str) -> Vec<(Token, usize, usize)> {
    let bytes = formula.as_bytes();
    let mut out = Vec::new();
    let mut sheet: Option<String> = None;
    let mut foreign = false;
    let mut at = 0;
    let word_end = |from: usize| {
        formula[from..]
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '\\')))
            .map_or(formula.len(), |n| from + n)
    };
    // A quoted run from its opening quote: what it says and where it ends.
    let quoted = |from: usize, quote: char| {
        let (mut said, mut i) = (String::new(), from + 1);
        while let Some(c) = formula[i..].chars().next() {
            i += c.len_utf8();
            if c == quote {
                if formula[i..].starts_with(quote) {
                    i += 1;
                } else {
                    break;
                }
            }
            said.push(c);
        }
        (said, i)
    };
    while at < formula.len() {
        let from = at;
        let c = formula[at..].chars().next().unwrap_or(' ');
        let sign = match c {
            '<' if bytes.get(at + 1) == Some(&b'>') => Some("<>"),
            '<' if bytes.get(at + 1) == Some(&b'=') => Some("<="),
            '>' if bytes.get(at + 1) == Some(&b'=') => Some(">="),
            '<' => Some("<"),
            '>' => Some(">"),
            '=' => Some("="),
            '+' => Some("+"),
            '-' => Some("-"),
            '*' => Some("*"),
            '/' => Some("/"),
            '^' => Some("^"),
            '&' => Some("&"),
            '%' => Some("%"),
            _ => None,
        };
        if let Some(sign) = sign {
            at += sign.len();
            out.push((Token::Sign(sign), from, at));
            continue;
        }
        match c {
            c if c.is_whitespace() => at += c.len_utf8(),
            '(' | ')' | ',' => {
                at += 1;
                let token = match c {
                    '(' => Token::Open,
                    ')' => Token::Close,
                    _ => Token::Comma,
                };
                out.push((token, from, at));
            }
            '"' => {
                let (said, end) = quoted(at, '"');
                at = end;
                out.push((Token::Text(said), from, at));
            }
            '\'' => {
                let (said, end) = quoted(at, '\'');
                at = end;
                if formula[at..].starts_with('!') {
                    at += 1;
                    foreign = said.contains('[');
                    sheet = Some(said);
                } else {
                    out.push((Token::Other, from, at));
                }
            }
            '[' => {
                // A table's column or another workbook, brackets inside brackets.
                let mut depth = 0;
                for (i, c) in formula[at..].char_indices() {
                    match c {
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        at = from + i + 1;
                        break;
                    }
                }
                if at == from {
                    at = formula.len();
                }
                foreign = true;
                out.push((Token::Other, from, at));
            }
            '#' => {
                at += 1;
                at = formula[at..]
                    .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '/' | '_')))
                    .map_or(formula.len(), |n| at + n);
                if formula[at..].starts_with(['!', '?']) {
                    at += 1;
                }
                out.push((Token::Error(formula[from..at].to_owned()), from, at));
            }
            c if c.is_alphanumeric() || matches!(c, '_' | '$' | '\\' | '.') => {
                let mut end = word_end(at);
                let word = &formula[at..end];
                if formula[end..].starts_with('!') {
                    // `[1]Sheet!A1`: the brackets just before make it another workbook's.
                    let beside = matches!(out.last(), Some((Token::Other, _, to)) if *to == at);
                    foreign = foreign && beside;
                    sheet = Some(word.to_owned());
                    at = end + 1;
                    continue;
                }
                let named = sheet.take();
                let away = std::mem::take(&mut foreign) && named.is_some();
                let first = Corner::read(word);
                let second = first.and_then(|first| {
                    let rest = formula[end..].strip_prefix(':')?;
                    let to = word_end(formula.len() - rest.len());
                    let second = Corner::read(&formula[end + 1..to])?;
                    ((first.row.is_some(), first.col.is_some())
                        == (second.row.is_some(), second.col.is_some())
                        && !formula[to..].starts_with(['(', '!']))
                    .then_some((second, to))
                });
                if let (Some(from_corner), Some((to_corner, to))) = (first, second) {
                    at = to;
                    let area = Area {
                        from: from_corner,
                        to: Some(to_corner),
                    };
                    let token = if away {
                        Token::Other
                    } else {
                        Token::Area(named, area)
                    };
                    out.push((token, from, at));
                    continue;
                }
                if formula[end..].starts_with('(') {
                    at = end;
                    let name = word.to_uppercase();
                    let name = name.strip_prefix("_XLFN.").unwrap_or(&name);
                    out.push((Token::Function(name.to_owned()), from, at));
                    continue;
                }
                if let Some(first) = first.filter(|c| c.row.is_some() && c.col.is_some()) {
                    at = end;
                    let area = Area {
                        from: first,
                        to: None,
                    };
                    let token = if away {
                        Token::Other
                    } else {
                        Token::Area(named, area)
                    };
                    out.push((token, from, at));
                    continue;
                }
                if word.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                    // `1E+5`: the sign is the number's.
                    if word.ends_with(['e', 'E'])
                        && formula[end..].starts_with(['+', '-'])
                        && formula[end + 1..].starts_with(|c: char| c.is_ascii_digit())
                    {
                        end = word_end(end + 1);
                    }
                    at = end;
                    let token = formula[from..at]
                        .parse()
                        .map_or(Token::Other, Token::Number);
                    out.push((token, from, at));
                    continue;
                }
                at = end;
                out.push((Token::Name(word.to_owned()), from, at));
            }
            c => {
                at += c.len_utf8();
                out.push((Token::Other, from, at));
            }
        }
    }
    out
}

/// `formula` with each area `f` answers for put in its place.
fn replaced(formula: &str, f: impl Fn(Option<&str>, &Area) -> Option<String>) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut at = 0;
    for (token, from, to) in tokens(formula) {
        if let Token::Area(sheet, area) = token {
            if let Some(new) = f(sheet.as_deref(), &area) {
                out.push_str(&formula[at..from]);
                out.push_str(&new);
                at = to;
            }
        }
    }
    out.push_str(&formula[at..]);
    out
}

/// The formula a cell `rows` down and `cols` across has when it shares this one, as filling
/// down in Excel makes it.
pub(super) fn filled(formula: &str, rows: i64, cols: i64) -> String {
    let step = |part: Option<(u32, bool)>, by: i64, end: u32| match part {
        Some((at, false)) => {
            let to = i64::from(at) + by;
            (0..i64::from(end))
                .contains(&to)
                .then_some(Some((to as u32, false)))
        }
        held => Some(held),
    };
    let corner = |c: Corner| {
        Some(Corner {
            row: step(c.row, rows, MAX_ROW)?,
            col: step(c.col, cols, MAX_COL)?,
        })
    };
    replaced(formula, |_, area| {
        let moved = corner(area.from).and_then(|from| {
            let to = match area.to {
                Some(to) => Some(corner(to)?),
                None => None,
            };
            Some(Area { from, to })
        });
        Some(moved.map_or_else(|| LOST.to_owned(), |area| area.write()))
    })
}

/// Rows or columns put in before `at`, or taken out from there on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Move {
    pub rows: bool,
    pub at: u32,
    pub count: u32,
    pub insert: bool,
}

impl Move {
    fn end(&self) -> u32 {
        if self.rows {
            MAX_ROW
        } else {
            MAX_COL
        }
    }

    /// Where a row or column goes; `None` when it is taken out or pushed off the sheet.
    pub fn place(&self, i: u32) -> Option<u32> {
        if i < self.at {
            Some(i)
        } else if self.insert {
            i.checked_add(self.count).filter(|&i| i < self.end())
        } else {
            i.checked_sub(self.count).filter(|&i| i >= self.at)
        }
    }

    /// What is left of a run of rows or columns.
    pub fn span(&self, from: u32, to: u32) -> Option<(u32, u32)> {
        if self.insert {
            return Some((self.place(from)?, self.place(to).unwrap_or(self.end() - 1)));
        }
        let from = self.place(from).unwrap_or(self.at);
        let to = match self.place(to) {
            Some(to) => to,
            None => self.at.checked_sub(1)?,
        };
        (from <= to).then_some((from, to))
    }

    /// A block of cells: first row, first column, last row, last column.
    pub fn block(&self, (r0, c0, r1, c1): (u32, u32, u32, u32)) -> Option<(u32, u32, u32, u32)> {
        if self.rows {
            self.span(r0, r1).map(|(r0, r1)| (r0, c0, r1, c1))
        } else {
            self.span(c0, c1).map(|(c0, c1)| (r0, c0, r1, c1))
        }
    }

    fn area(&self, area: &Area) -> Option<Area> {
        let part = |c: &Corner| if self.rows { c.row } else { c.col };
        let put = |c: Corner, to: u32| {
            let mut c = c;
            let slot = if self.rows { &mut c.row } else { &mut c.col };
            *slot = slot.map(|(_, held)| (to, held));
            c
        };
        let Some((from, _)) = part(&area.from) else {
            return Some(*area);
        };
        match area.to {
            None => Some(Area {
                from: put(area.from, self.place(from)?),
                to: None,
            }),
            Some(to) => {
                let (last, _) = part(&to)?;
                let (a, b) = self.span(from.min(last), from.max(last))?;
                Some(Area {
                    from: put(area.from, a),
                    to: Some(put(to, b)),
                })
            }
        }
    }

    /// `formula`, written on sheet `home`, after this happened on `sheet`.
    pub fn formula(&self, formula: &str, home: &str, sheet: &str) -> String {
        replaced(formula, |named, area| {
            named.unwrap_or(home).eq_ignore_ascii_case(sheet).then(|| {
                self.area(area)
                    .map_or_else(|| LOST.to_owned(), |area| area.write())
            })
        })
    }
}

// ---- Working out ----

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

/// Something this module does not work out: the cell keeps what it had.
#[derive(Debug)]
struct Unknown;

type Known<T> = Result<T, Unknown>;

fn error(what: &str) -> Value {
    Value::Error(what.to_owned())
}

#[derive(Clone, Copy, Debug)]
struct Cells {
    sheet: usize,
    bounds: (u32, u32, u32, u32),
}

#[derive(Debug)]
enum Node {
    Value(Value),
    Cells(Cells),
    Missing,
    Minus(Box<Node>),
    Percent(Box<Node>),
    Pair(&'static str, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

/// The formula as a tree, by precedence climbing. Excel's minus sign binds before `^`.
struct Parser<'a> {
    book: &'a Book,
    home: usize,
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn take(&mut self, wanted: &Token) -> bool {
        let here = self.tokens.get(self.at) == Some(wanted);
        self.at += usize::from(here);
        here
    }

    fn pair(&mut self, least: u8) -> Known<Node> {
        self.depth += 1;
        if self.depth > 64 {
            return Err(Unknown);
        }
        let mut left = self.one()?;
        while let Some(Token::Sign(sign)) = self.tokens.get(self.at) {
            let sign = *sign;
            let level = match sign {
                "=" | "<>" | "<" | ">" | "<=" | ">=" => 1,
                "&" => 2,
                "+" | "-" => 3,
                "*" | "/" => 4,
                "^" => 5,
                _ => break,
            };
            if level < least {
                break;
            }
            self.at += 1;
            let right = self.pair(level + 1)?;
            left = Node::Pair(sign, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn one(&mut self) -> Known<Node> {
        let token = self.tokens.get(self.at).cloned().ok_or(Unknown)?;
        self.at += 1;
        let mut node = match token {
            Token::Sign("-") => {
                self.depth += 1;
                if self.depth > 64 {
                    return Err(Unknown);
                }
                let node = Node::Minus(Box::new(self.one()?));
                self.depth -= 1;
                node
            }
            Token::Sign("+") => self.one()?,
            Token::Number(n) => Node::Value(Value::Number(n)),
            Token::Text(words) => Node::Value(Value::Text(words)),
            Token::Error(what) => Node::Value(Value::Error(what)),
            Token::Name(name) if name.eq_ignore_ascii_case("true") => {
                Node::Value(Value::Bool(true))
            }
            Token::Name(name) if name.eq_ignore_ascii_case("false") => {
                Node::Value(Value::Bool(false))
            }
            Token::Area(sheet, area) => {
                let sheet = match sheet {
                    Some(name) => self
                        .book
                        .sheets
                        .iter()
                        .position(|s| s.name.eq_ignore_ascii_case(&name))
                        .ok_or(Unknown)?,
                    None => self.home,
                };
                Node::Cells(Cells {
                    sheet,
                    bounds: area.bounds(),
                })
            }
            Token::Open => {
                let node = self.pair(1)?;
                if !self.take(&Token::Close) {
                    return Err(Unknown);
                }
                node
            }
            Token::Function(name) => {
                self.at += 1;
                let mut args = Vec::new();
                if !self.take(&Token::Close) {
                    loop {
                        match self.tokens.get(self.at) {
                            Some(Token::Comma | Token::Close) => args.push(Node::Missing),
                            _ => args.push(self.pair(1)?),
                        }
                        if self.take(&Token::Close) {
                            break;
                        }
                        if !self.take(&Token::Comma) {
                            return Err(Unknown);
                        }
                    }
                }
                Node::Call(name, args)
            }
            _ => return Err(Unknown),
        };
        while self.take(&Token::Sign("%")) {
            node = Node::Percent(Box::new(node));
        }
        Ok(node)
    }
}

type At = (usize, u32, u32);

struct Work<'a> {
    book: &'a Book,
    done: HashMap<At, Value>,
    read: std::cell::Cell<usize>,
}

fn number_in(text: &str) -> Option<f64> {
    let text = text.trim();
    let (text, scale) = match text.strip_suffix('%') {
        Some(text) => (text, 0.01),
        None => (text, 1.0),
    };
    let plain = text.replace(',', "");
    plain
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
        .then(|| plain.parse::<f64>().ok())
        .flatten()
        .map(|n| n * scale)
}

fn as_number(value: &Value) -> Result<f64, Value> {
    match value {
        Value::Empty => Ok(0.0),
        Value::Number(n) => Ok(*n),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Text(text) => number_in(text).ok_or_else(|| error("#VALUE!")),
        Value::Error(_) => Err(value.clone()),
    }
}

fn as_text(value: &Value) -> Result<String, Value> {
    match value {
        Value::Empty => Ok(String::new()),
        Value::Number(n) => Ok(format::general(*n)),
        Value::Bool(b) => Ok(if *b { "TRUE" } else { "FALSE" }.to_owned()),
        Value::Text(text) => Ok(text.clone()),
        Value::Error(_) => Err(value.clone()),
    }
}

fn as_bool(value: &Value) -> Result<bool, Value> {
    match value {
        Value::Text(text) if text.eq_ignore_ascii_case("true") => Ok(true),
        Value::Text(text) if text.eq_ignore_ascii_case("false") => Ok(false),
        Value::Text(_) => Err(error("#VALUE!")),
        other => as_number(other).map(|n| n != 0.0),
    }
}

/// Excel's order: numbers, then text without regard to case, then FALSE and TRUE.
fn compare(a: &Value, b: &Value) -> std::cmp::Ordering {
    let rank = |v: &Value| match v {
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        _ => 0,
    };
    match (a, b) {
        (Value::Empty, Value::Text(t)) => "".cmp(t.as_str()),
        (Value::Text(t), Value::Empty) => t.as_str().cmp(""),
        (Value::Empty, Value::Bool(b)) => false.cmp(b),
        (Value::Bool(a), Value::Empty) => a.cmp(&false),
        (Value::Text(a), Value::Text(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        _ if rank(a) != rank(b) => rank(a).cmp(&rank(b)),
        _ => as_number(a)
            .unwrap_or(0.0)
            .total_cmp(&as_number(b).unwrap_or(0.0)),
    }
}

fn close(value: f64) -> Value {
    if value.is_finite() {
        // The last bit of 0.1+0.2 is not something anyone typed: fifteen digits, as Excel keeps.
        let tidy: f64 = format!("{value:.14e}").parse().unwrap_or(value);
        Value::Number(if tidy == 0.0 { 0.0 } else { tidy })
    } else {
        error("#NUM!")
    }
}

/// `*` and `?` as Excel's criteria read them, `~` before one meaning itself.
fn like(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') => (0..=text.len()).any(|i| like(&pattern[1..], &text[i..])),
        Some('?') => !text.is_empty() && like(&pattern[1..], &text[1..]),
        Some('~') if matches!(pattern.get(1), Some('*' | '?' | '~')) => {
            text.first() == pattern.get(1) && like(&pattern[2..], &text[1..])
        }
        Some(c) => text.first() == Some(c) && like(&pattern[1..], &text[1..]),
    }
}

/// Whether a cell meets a criterion: `>=10`, `<>done`, `app*`, or a value it equals.
fn meets(value: &Value, wanted: &Value) -> bool {
    let words = match wanted {
        Value::Text(words) => words.as_str(),
        other => return compare(value, other).is_eq() && !matches!(value, Value::Empty),
    };
    let (sign, rest) = ["<>", "<=", ">=", "<", ">", "="]
        .iter()
        .find_map(|sign| Some((*sign, words.strip_prefix(sign)?)))
        .unwrap_or(("=", words));
    if let Some(n) = number_in(rest) {
        let here = match value {
            Value::Number(here) => *here,
            Value::Text(text) if matches!(sign, "=" | "<>") => match number_in(text) {
                Some(here) => here,
                None => return sign == "<>",
            },
            _ => return sign == "<>",
        };
        return match sign {
            "=" => here == n,
            "<>" => here != n,
            "<" => here < n,
            ">" => here > n,
            "<=" => here <= n,
            _ => here >= n,
        };
    }
    let text = match value {
        Value::Text(text) => text.to_lowercase(),
        Value::Empty => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        _ => return sign == "<>",
    };
    let rest = rest.to_lowercase();
    match sign {
        "=" | "<>" => {
            let (rest, text): (Vec<char>, Vec<char>) =
                (rest.chars().collect(), text.chars().collect());
            // A run of stars would be tried every way there is.
            let simple = rest.iter().filter(|c| **c == '*').count() <= 4;
            (simple && like(&rest, &text)) == (sign == "=")
        }
        "<" => text < rest,
        ">" => text > rest,
        "<=" => text <= rest,
        _ => text >= rest,
    }
}

/// An error in what a function was given is what the function comes to.
macro_rules! ok {
    ($value:expr) => {
        match $value {
            Ok(value) => value,
            Err(error) => return Ok(error),
        }
    };
}

impl Work<'_> {
    fn spend(&self, cells: usize) -> Known<()> {
        self.read.set(self.read.get() + cells);
        if self.read.get() > READ_LIMIT {
            Err(Unknown)
        } else {
            Ok(())
        }
    }

    /// What a cell says, a formula's once it is worked out.
    fn cell(&self, at: At) -> Value {
        if let Some(value) = self.done.get(&at) {
            return value.clone();
        }
        stored(self.book, at)
    }

    /// The cells of a block that hold something, in order.
    fn held(&self, cells: &Cells) -> Known<Vec<(u32, u32)>> {
        let sheet = &self.book.sheets[cells.sheet];
        let (r0, c0, r1, c1) = cells.bounds;
        let mut out = Vec::new();
        for r in r0..=r1.min(sheet.rows.saturating_sub(1)) {
            out.extend(sheet.cells.range((r, c0)..=(r, c1)).map(|(at, _)| *at));
        }
        self.spend(out.len() + 1)?;
        Ok(out)
    }

    fn eval(&self, node: &Node) -> Known<Value> {
        Ok(match node {
            Node::Value(value) => value.clone(),
            Node::Missing => Value::Empty,
            Node::Cells(cells) => {
                let (r0, c0, r1, c1) = cells.bounds;
                if (r0, c0) != (r1, c1) {
                    return Err(Unknown);
                }
                self.spend(1)?;
                self.cell((cells.sheet, r0, c0))
            }
            Node::Minus(one) => close(-ok!(as_number(&self.eval(one)?))),
            Node::Percent(one) => close(ok!(as_number(&self.eval(one)?)) / 100.0),
            Node::Pair(sign, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                match *sign {
                    "&" => Value::Text(ok!(as_text(&a)) + &ok!(as_text(&b))),
                    "+" | "-" | "*" | "/" | "^" => {
                        let (a, b) = (ok!(as_number(&a)), ok!(as_number(&b)));
                        match *sign {
                            "+" => close(a + b),
                            "-" => close(a - b),
                            "*" => close(a * b),
                            "/" if b == 0.0 => error("#DIV/0!"),
                            "/" => close(a / b),
                            _ => close(a.powf(b)),
                        }
                    }
                    _ => {
                        for side in [&a, &b] {
                            if matches!(side, Value::Error(_)) {
                                return Ok(side.clone());
                            }
                        }
                        let order = compare(&a, &b);
                        Value::Bool(match *sign {
                            "=" => order.is_eq(),
                            "<>" => order.is_ne(),
                            "<" => order.is_lt(),
                            ">" => order.is_gt(),
                            "<=" => order.is_le(),
                            _ => order.is_ge(),
                        })
                    }
                }
            }
            Node::Call(name, args) => self.call(name, args)?,
        })
    }

    /// The numbers a total counts: every number in a block, and what is written in place.
    fn numbers(&self, args: &[Node]) -> Known<Result<Vec<f64>, Value>> {
        let mut out = Vec::new();
        for arg in args {
            if let Node::Cells(cells) = arg {
                for (r, c) in self.held(cells)? {
                    match self.cell((cells.sheet, r, c)) {
                        Value::Number(n) => out.push(n),
                        error @ Value::Error(_) => return Ok(Err(error)),
                        _ => {}
                    }
                }
            } else {
                match as_number(&self.eval(arg)?) {
                    Ok(n) => out.push(n),
                    Err(error) => return Ok(Err(error)),
                }
            }
        }
        Ok(Ok(out))
    }

    /// What every argument holds, empty cells left out.
    fn values(&self, args: &[Node]) -> Known<Vec<Value>> {
        let mut out = Vec::new();
        for arg in args {
            if let Node::Cells(cells) = arg {
                for (r, c) in self.held(cells)? {
                    out.push(self.cell((cells.sheet, r, c)));
                }
            } else {
                out.push(self.eval(arg)?);
            }
        }
        out.retain(|value| *value != Value::Empty);
        Ok(out)
    }

    /// The cells, counted from their block's corner, that meet every range and criterion pair.
    fn picked(&self, pairs: &[Node]) -> Known<Vec<(u32, u32)>> {
        let mut out: Option<Vec<(u32, u32)>> = None;
        for pair in pairs.chunks(2) {
            let [Node::Cells(cells), wanted] = pair else {
                return Err(Unknown);
            };
            let wanted = self.eval(wanted)?;
            // A criterion an empty cell meets would have to count the cells that are not there.
            if meets(&Value::Empty, &wanted) {
                return Err(Unknown);
            }
            let (r0, c0, ..) = cells.bounds;
            let here: BTreeSet<(u32, u32)> = self
                .held(cells)?
                .into_iter()
                .filter(|&(r, c)| meets(&self.cell((cells.sheet, r, c)), &wanted))
                .map(|(r, c)| (r - r0, c - c0))
                .collect();
            out = Some(match out {
                None => here.into_iter().collect(),
                Some(mut out) => {
                    out.retain(|at| here.contains(at));
                    out
                }
            });
        }
        out.ok_or(Unknown)
    }

    /// The numbers of `from` at these places.
    fn at_places(&self, from: &Node, places: &[(u32, u32)]) -> Known<Vec<f64>> {
        let Node::Cells(cells) = from else {
            return Err(Unknown);
        };
        self.spend(places.len())?;
        Ok(places
            .iter()
            .filter_map(|(r, c)| {
                match self.cell((cells.sheet, cells.bounds.0 + r, cells.bounds.1 + c)) {
                    Value::Number(n) => Some(n),
                    _ => None,
                }
            })
            .collect())
    }

    /// Where `wanted` is along a single row or column, from 0: the same value, or with `near`
    /// the last one no greater in a sorted run.
    fn found(&self, wanted: &Value, cells: &Cells, near: bool) -> Known<Option<u32>> {
        let (r0, c0, r1, c1) = cells.bounds;
        if r0 != r1 && c0 != c1 {
            return Err(Unknown);
        }
        let pattern: Option<Vec<char>> = match wanted {
            Value::Text(words) if !near && words.contains(['*', '?', '~']) => {
                Some(words.to_lowercase().chars().collect())
            }
            _ => None,
        };
        let mut last = None;
        for (r, c) in self.held(cells)? {
            let value = self.cell((cells.sheet, r, c));
            let at = (r - r0) + (c - c0);
            let kind = |v: &Value| std::mem::discriminant(v);
            if kind(&value) != kind(wanted) {
                continue;
            }
            let order = compare(&value, wanted);
            let same = match (&pattern, &value) {
                (Some(pattern), Value::Text(text)) => {
                    let text: Vec<char> = text.to_lowercase().chars().collect();
                    like(pattern, &text)
                }
                _ => order.is_eq(),
            };
            if near {
                if order.is_gt() {
                    break;
                }
                last = Some(at);
            } else if same {
                return Ok(Some(at));
            }
        }
        Ok(last)
    }

    fn call(&self, name: &str, args: &[Node]) -> Known<Value> {
        let value = |i: usize| -> Known<Value> { self.eval(args.get(i).ok_or(Unknown)?) };
        let number = |i: usize| -> Known<Result<f64, Value>> { Ok(as_number(&value(i)?)) };
        let number_or = |i: usize, other: f64| -> Known<Result<f64, Value>> {
            match args.get(i) {
                None | Some(Node::Missing) => Ok(Ok(other)),
                Some(node) => Ok(as_number(&self.eval(node)?)),
            }
        };
        let words = |i: usize| -> Known<Result<String, Value>> { Ok(as_text(&value(i)?)) };
        let cells = |i: usize| match args.get(i) {
            Some(Node::Cells(cells)) => Ok(cells),
            _ => Err(Unknown),
        };
        let average = |numbers: Vec<f64>| {
            if numbers.is_empty() {
                error("#DIV/0!")
            } else {
                close(numbers.iter().sum::<f64>() / numbers.len() as f64)
            }
        };
        // Halves away from zero at `places` decimals, from the shortest writing of the number.
        let round = |n: f64, places: f64, way: fn(f64) -> f64| {
            let scale = 10f64.powi(places.clamp(-15.0, 15.0) as i32);
            let scaled: f64 = format!("{:.12e}", n.abs() * scale).parse().unwrap_or(n);
            close(way(scaled) / scale * n.signum())
        };
        Ok(match name {
            "SUM" => close(ok!(self.numbers(args)?).iter().sum()),
            "PRODUCT" => close(ok!(self.numbers(args)?).iter().product()),
            "AVERAGE" => average(ok!(self.numbers(args)?)),
            "MIN" => close(
                ok!(self.numbers(args)?)
                    .into_iter()
                    .reduce(f64::min)
                    .unwrap_or(0.0),
            ),
            "MAX" => close(
                ok!(self.numbers(args)?)
                    .into_iter()
                    .reduce(f64::max)
                    .unwrap_or(0.0),
            ),
            "MEDIAN" | "LARGE" | "SMALL" => {
                let (from, rank) = if name == "MEDIAN" {
                    (args, None)
                } else {
                    (args.get(..1).ok_or(Unknown)?, Some(ok!(number(1)?)))
                };
                let mut all = ok!(self.numbers(from)?);
                all.sort_by(f64::total_cmp);
                let n = all.len();
                match rank {
                    _ if n == 0 => error("#NUM!"),
                    None => close((all[(n - 1) / 2] + all[n / 2]) / 2.0),
                    Some(rank) if !(1.0..=n as f64).contains(&rank) => error("#NUM!"),
                    Some(rank) if name == "SMALL" => close(all[rank as usize - 1]),
                    Some(rank) => close(all[n - rank as usize]),
                }
            }
            "RANK" | "RANK.EQ" => {
                let n = ok!(number(0)?);
                let up = ok!(number_or(2, 0.0)?) != 0.0;
                let all = ok!(self.numbers(args.get(1..2).ok_or(Unknown)?)?);
                if all.contains(&n) {
                    let ahead = all
                        .iter()
                        .filter(|&&x| if up { x < n } else { x > n })
                        .count();
                    close(ahead as f64 + 1.0)
                } else {
                    error("#N/A")
                }
            }
            "COUNT" => close(
                self.values(args)?
                    .iter()
                    .filter(|v| matches!(v, Value::Number(_)))
                    .count() as f64,
            ),
            "COUNTA" => close(self.values(args)?.len() as f64),
            "COUNTBLANK" => {
                let block = cells(0)?;
                let (r0, c0, r1, c1) = block.bounds;
                let all = f64::from(r1 - r0 + 1) * f64::from(c1 - c0 + 1);
                let held = self.values(args)?;
                close(
                    all - held
                        .iter()
                        .filter(|v| **v != Value::Text(String::new()))
                        .count() as f64,
                )
            }
            "SUMPRODUCT" => {
                let mut total: Option<Vec<((u32, u32), f64)>> = None;
                for arg in args {
                    let Node::Cells(block) = arg else {
                        return Err(Unknown);
                    };
                    let (r0, c0, ..) = block.bounds;
                    let mut here = HashMap::new();
                    for (r, c) in self.held(block)? {
                        match self.cell((block.sheet, r, c)) {
                            Value::Number(n) => {
                                here.insert((r - r0, c - c0), n);
                            }
                            error @ Value::Error(_) => return Ok(error),
                            _ => {}
                        }
                    }
                    total = Some(match total {
                        None => here.into_iter().collect(),
                        Some(total) => total
                            .into_iter()
                            .filter_map(|(at, n)| Some((at, n * here.get(&at)?)))
                            .collect(),
                    });
                }
                close(total.ok_or(Unknown)?.iter().map(|(_, n)| n).sum())
            }
            "COUNTIF" | "COUNTIFS" => close(self.picked(args)?.len() as f64),
            "SUMIF" | "AVERAGEIF" => {
                let places = self.picked(args.get(..2).ok_or(Unknown)?)?;
                let numbers = self.at_places(args.get(2).unwrap_or(&args[0]), &places)?;
                if name == "SUMIF" {
                    close(numbers.iter().sum())
                } else {
                    average(numbers)
                }
            }
            "SUMIFS" | "AVERAGEIFS" => {
                let places = self.picked(args.get(1..).ok_or(Unknown)?)?;
                let numbers = self.at_places(&args[0], &places)?;
                if name == "SUMIFS" {
                    close(numbers.iter().sum())
                } else {
                    average(numbers)
                }
            }
            "IF" => {
                if ok!(as_bool(&value(0)?)) {
                    value(1)?
                } else if args.len() > 2 {
                    value(2)?
                } else {
                    Value::Bool(false)
                }
            }
            "IFS" => {
                for pair in args.chunks(2) {
                    let [when, then] = pair else {
                        return Err(Unknown);
                    };
                    if ok!(as_bool(&self.eval(when)?)) {
                        return self.eval(then);
                    }
                }
                error("#N/A")
            }
            "IFERROR" => match value(0)? {
                Value::Error(_) => value(1)?,
                other => other,
            },
            "IFNA" => match value(0)? {
                Value::Error(e) if e == "#N/A" => value(1)?,
                other => other,
            },
            "AND" | "OR" => {
                let mut said = Vec::new();
                for one in self.values(args)? {
                    said.push(ok!(as_bool(&one)));
                }
                Value::Bool(if name == "AND" {
                    said.iter().all(|b| *b)
                } else {
                    said.contains(&true)
                })
            }
            "NOT" => Value::Bool(!ok!(as_bool(&value(0)?))),
            "ISBLANK" => Value::Bool(value(0)? == Value::Empty),
            "ISNUMBER" => Value::Bool(matches!(value(0)?, Value::Number(_))),
            "ISTEXT" => Value::Bool(matches!(value(0)?, Value::Text(_))),
            "ISERROR" => Value::Bool(matches!(value(0)?, Value::Error(_))),
            "ABS" => close(ok!(number(0)?).abs()),
            "INT" => close(ok!(number(0)?).floor()),
            "SQRT" => close(ok!(number(0)?).sqrt()),
            "POWER" => close(ok!(number(0)?).powf(ok!(number(1)?))),
            "MOD" => {
                let (a, b) = (ok!(number(0)?), ok!(number(1)?));
                if b == 0.0 {
                    error("#DIV/0!")
                } else {
                    close(a - b * (a / b).floor())
                }
            }
            "ROUND" => round(ok!(number(0)?), ok!(number_or(1, 0.0)?), f64::round),
            "ROUNDUP" => round(ok!(number(0)?), ok!(number_or(1, 0.0)?), f64::ceil),
            "ROUNDDOWN" | "TRUNC" => round(ok!(number(0)?), ok!(number_or(1, 0.0)?), f64::floor),
            "CONCATENATE" | "CONCAT" => {
                let mut out = String::new();
                for one in self.values(args)? {
                    out += &ok!(as_text(&one));
                }
                Value::Text(out)
            }
            "TEXTJOIN" => {
                let between = ok!(words(0)?);
                if !ok!(as_bool(&value(1)?)) {
                    return Err(Unknown);
                }
                let mut out = Vec::new();
                for one in self.values(args.get(2..).ok_or(Unknown)?)? {
                    out.push(ok!(as_text(&one)));
                }
                out.retain(|words| !words.is_empty());
                Value::Text(out.join(&between))
            }
            "LEN" => close(ok!(words(0)?).encode_utf16().count() as f64),
            "LEFT" | "RIGHT" | "MID" => {
                let text: Vec<char> = ok!(words(0)?).chars().collect();
                let (from, count) = if name == "MID" {
                    (ok!(number(1)?), ok!(number(2)?))
                } else {
                    (1.0, ok!(number_or(1, 1.0)?))
                };
                if from < 1.0 || count < 0.0 {
                    return Ok(error("#VALUE!"));
                }
                let count = (count as usize).min(text.len());
                let from = if name == "RIGHT" {
                    text.len() - count
                } else {
                    (from as usize - 1).min(text.len())
                };
                Value::Text(text[from..(from + count).min(text.len())].iter().collect())
            }
            "TRIM" => Value::Text(
                ok!(words(0)?)
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            "UPPER" => Value::Text(ok!(words(0)?).to_uppercase()),
            "LOWER" => Value::Text(ok!(words(0)?).to_lowercase()),
            "SUBSTITUTE" if args.len() == 3 => {
                let (text, old, new) = (ok!(words(0)?), ok!(words(1)?), ok!(words(2)?));
                Value::Text(if old.is_empty() {
                    text
                } else {
                    text.replace(&old, &new)
                })
            }
            "VALUE" => close(ok!(number(0)?)),
            "TEXT" => {
                let n = ok!(number(0)?);
                Value::Text(format::show(n, &ok!(words(1)?)))
            }
            // Dates counted from 1904 differ by four years; those workbooks keep their results.
            "DATE" | "YEAR" | "MONTH" | "DAY" if self.book.date1904 => return Err(Unknown),
            "DATE" => {
                let (year, month, day) = (ok!(number(0)?), ok!(number(1)?), ok!(number(2)?));
                if !(1900.0..=9999.0).contains(&year) || month.abs() > 1e5 || day.abs() > 1e7 {
                    return Ok(error("#NUM!"));
                }
                let months = year as i64 * 12 + month as i64 - 1;
                let first =
                    format::serial(months.div_euclid(12), months.rem_euclid(12) as u32 + 1, 1);
                close(first + day.trunc() - 1.0)
            }
            "YEAR" | "MONTH" | "DAY" => {
                let n = match value(0)? {
                    Value::Text(text) => match format::typed(&text) {
                        Some(n) => n,
                        None => return Ok(error("#VALUE!")),
                    },
                    other => ok!(as_number(&other)),
                };
                let (year, month, day, ..) = format::civil(n);
                close(match name {
                    "YEAR" => year as f64,
                    "MONTH" => f64::from(month),
                    _ => f64::from(day),
                })
            }
            "MATCH" => {
                let near = ok!(number_or(2, 1.0)?);
                if near < 0.0 {
                    return Err(Unknown);
                }
                let wanted = value(0)?;
                match self.found(&wanted, cells(1)?, near > 0.0)? {
                    Some(at) => close(f64::from(at) + 1.0),
                    None => error("#N/A"),
                }
            }
            "VLOOKUP" | "HLOOKUP" | "XLOOKUP" | "INDEX" => return self.look_up(name, args),
            _ => return Err(Unknown),
        })
    }

    fn look_up(&self, name: &str, args: &[Node]) -> Known<Value> {
        let cells = |i: usize| match args.get(i) {
            Some(Node::Cells(cells)) => Ok(*cells),
            _ => Err(Unknown),
        };
        let number = |i: usize, other: f64| match args.get(i) {
            None | Some(Node::Missing) => Ok(Ok(other)),
            Some(node) => Ok(as_number(&self.eval(node)?)),
        };
        if name == "INDEX" {
            let block = cells(0)?;
            let (r0, c0, r1, c1) = block.bounds;
            let (mut row, mut col) = (ok!(number(1, 0.0)?), ok!(number(2, 0.0)?));
            if args.len() < 3 && r0 == r1 {
                (row, col) = (1.0, row);
            }
            if r0 == r1 && row == 0.0 {
                row = 1.0
            }
            if c0 == c1 && col == 0.0 {
                col = 1.0
            }
            if row < 1.0 || col < 1.0 {
                return Err(Unknown);
            }
            if row > f64::from(r1 - r0 + 1) || col > f64::from(c1 - c0 + 1) {
                return Ok(error(LOST));
            }
            return Ok(self.cell((block.sheet, r0 + row as u32 - 1, c0 + col as u32 - 1)));
        }
        let wanted = self.eval(args.first().ok_or(Unknown)?)?;
        if matches!(wanted, Value::Error(_)) {
            return Ok(wanted);
        }
        let block = cells(1)?;
        let (r0, c0, r1, c1) = block.bounds;
        if name == "XLOOKUP" {
            if args.len() > 4 {
                return Err(Unknown);
            }
            let from = cells(2)?;
            return Ok(match self.found(&wanted, &block, false)? {
                Some(at) if c0 == c1 && from.bounds.1 == from.bounds.3 => {
                    self.cell((from.sheet, from.bounds.0 + at, from.bounds.1))
                }
                Some(at) if r0 == r1 && from.bounds.0 == from.bounds.2 => {
                    self.cell((from.sheet, from.bounds.0, from.bounds.1 + at))
                }
                Some(_) => return Err(Unknown),
                None if args.len() > 3 => self.eval(&args[3])?,
                None => error("#N/A"),
            });
        }
        let down = name == "VLOOKUP";
        let nth = ok!(number(2, 0.0)?);
        let near = match args.get(3) {
            None => true,
            Some(node) => ok!(as_bool(&self.eval(node)?)),
        };
        let (key, wide) = if down {
            ((r0, c0, r1, c0), c1 - c0 + 1)
        } else {
            ((r0, c0, r0, c1), r1 - r0 + 1)
        };
        if nth < 1.0 {
            return Ok(error("#VALUE!"));
        }
        if nth > f64::from(wide) {
            return Ok(error(LOST));
        }
        let nth = nth as u32 - 1;
        let key = Cells {
            sheet: block.sheet,
            bounds: key,
        };
        Ok(match self.found(&wanted, &key, near)? {
            Some(at) if down => self.cell((block.sheet, r0 + at, c0 + nth)),
            Some(at) => self.cell((block.sheet, r0 + nth, c0 + at)),
            None => error("#N/A"),
        })
    }
}

/// What the file (or someone typing) put in a cell, a formula's stored result included.
fn stored(book: &Book, (sheet, r, c): At) -> Value {
    let Some(cell) = book.sheets[sheet].cells.get(&(r, c)) else {
        return Value::Empty;
    };
    match cell.raw {
        Some(n) => Value::Number(n),
        None if cell.text.is_empty() => Value::Empty,
        None if cell.text == "TRUE" => Value::Bool(true),
        None if cell.text == "FALSE" => Value::Bool(false),
        None if cell.text.starts_with('#') && cell.text.ends_with(['!', '?', 'A']) => {
            Value::Error(cell.text.clone())
        }
        None => Value::Text(cell.text.clone()),
    }
}

/// Which formulas to work out again.
pub(super) enum Stale<'a> {
    /// The ones the file holds no result for.
    Unsaid,
    /// Those too, and every one these cells (by sheet) feed.
    After(&'a BTreeSet<At>),
    All,
}

/// Works out the stale formulas in `book` and returns the cells whose result changed.
pub(super) fn work_out(book: &mut Book, stale: &Stale) -> Vec<At> {
    if book.kind != Kind::Excel {
        return Vec::new();
    }
    let formulas: BTreeSet<At> = book
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(i, sheet)| {
            sheet
                .cells
                .iter()
                .filter(|(_, cell)| cell.formula)
                .map(move |(&(r, c), _)| (i, r, c))
        })
        .collect();
    let unsaid = |book: &Book, (i, r, c): At| {
        let cell = &book.sheets[i].cells[&(r, c)];
        cell.raw.is_none() && cell.text.is_empty()
    };
    let nothing = match stale {
        Stale::Unsaid => !formulas.iter().any(|at| unsaid(book, *at)),
        Stale::After(_) | Stale::All => formulas.is_empty(),
    };
    if nothing {
        return Vec::new();
    }
    let mut work = Work {
        book,
        done: HashMap::new(),
        read: std::cell::Cell::new(0),
    };
    // Each formula after the ones it reads, without recursion: a running balance is a chain as
    // long as its column. `true` when it is worked out again.
    let mut settled: HashMap<At, bool> = HashMap::new();
    let mut open: BTreeSet<At> = BTreeSet::new();
    'each: for &first in &formulas {
        let mut stack = vec![(first, None::<(Option<Node>, bool, Vec<At>)>)];
        while let Some((at, read)) = stack.pop() {
            if settled.contains_key(&at) {
                continue;
            }
            let (node, touched, feeds) = match read {
                Some(read) => read,
                None => {
                    open.insert(at);
                    let input = &work.book.sheets[at.0].cells[&(at.1, at.2)].input;
                    let parts: Vec<Token> = tokens(input.strip_prefix('=').unwrap_or(input))
                        .into_iter()
                        .map(|(token, ..)| token)
                        .collect();
                    let mut parser = Parser {
                        book: work.book,
                        home: at.0,
                        tokens: parts,
                        at: 0,
                        depth: 0,
                    };
                    let node = parser
                        .pair(1)
                        .ok()
                        .filter(|_| parser.at == parser.tokens.len());
                    let mut touched = match stale {
                        Stale::All => true,
                        Stale::After(cells) => cells.contains(&at) || unsaid(work.book, at),
                        Stale::Unsaid => unsaid(work.book, at),
                    };
                    let mut feeds = Vec::new();
                    let mut areas = Vec::new();
                    if let Some(node) = &node {
                        gather(node, &mut areas);
                    }
                    for area in &areas {
                        let Ok(held) = work.held(area) else {
                            break 'each;
                        };
                        for (r, c) in held {
                            let one = (area.sheet, r, c);
                            if formulas.contains(&one) {
                                feeds.push(one);
                            }
                        }
                        // Emptied cells are not among those held.
                        if let Stale::After(cells) = stale {
                            let (r0, c0, r1, c1) = area.bounds;
                            touched |= cells
                                .range((area.sheet, r0, 0)..=(area.sheet, r1, MAX_COL))
                                .any(|(.., c)| (c0..=c1).contains(c));
                        }
                    }
                    let waits: Vec<At> = feeds
                        .iter()
                        .copied()
                        .filter(|one| !settled.contains_key(one) && !open.contains(one))
                        .collect();
                    stack.push((at, Some((node, touched, feeds))));
                    stack.extend(waits.into_iter().map(|one| (one, None)));
                    continue;
                }
            };
            open.remove(&at);
            // One that reads itself round a circle keeps what it had.
            let round = feeds.iter().any(|one| !settled.contains_key(one));
            let stale = touched || feeds.iter().any(|one| settled.get(one) == Some(&true));
            let value = match &node {
                Some(node) if stale && !round => work.eval(node).ok(),
                _ => None,
            };
            settled.insert(at, value.is_some());
            if let Some(value) = value {
                // A formula that points at an empty cell says 0.
                let value = if value == Value::Empty {
                    Value::Number(0.0)
                } else {
                    value
                };
                work.done.insert(at, value);
            }
        }
    }
    let mut done: Vec<(At, Value)> = work.done.into_iter().collect();
    done.sort_by_key(|(at, _)| *at);
    let mut changed = Vec::new();
    for (at, value) in done {
        if stored(book, at) == value && !unsaid(book, at) {
            continue;
        }
        let style = book.sheets[at.0].cells[&(at.1, at.2)].style;
        let (text, raw) = match value {
            Value::Number(n) => (book.shown(n, style), Some(n)),
            Value::Bool(b) => (if b { "TRUE" } else { "FALSE" }.to_owned(), None),
            Value::Text(text) | Value::Error(text) => (text, None),
            Value::Empty => (String::new(), None),
        };
        if let Some(cell) = book.sheets[at.0].cells.get_mut(&(at.1, at.2)) {
            (cell.text, cell.raw, cell.number) = (text, raw, raw.is_some());
        }
        changed.push(at);
    }
    changed
}

fn gather(node: &Node, out: &mut Vec<Cells>) {
    match node {
        Node::Cells(cells) => out.push(*cells),
        Node::Minus(one) | Node::Percent(one) => gather(one, out),
        Node::Pair(_, a, b) => {
            gather(a, out);
            gather(b, out);
        }
        Node::Call(_, args) => args.iter().for_each(|arg| gather(arg, out)),
        Node::Value(_) | Node::Missing => {}
    }
}
