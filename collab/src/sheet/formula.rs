//! Formulas: how their references follow rows and columns that move, and what the common ones
//! come to, so a changed number shows in its totals without Excel.
// Known limit: no array formulas, defined names, structured references or functions beyond
// `call`'s; a cell holding one keeps the result the file stored until something it reads changes.
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::{column_name, format, Book, Cell, Holds, Kind, Sheet, MAX_COL, MAX_ROW};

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
                    // Excel drops the digits past its fifteen, so more of them are not read here.
                    let digits = formula[from..at].split(['e', 'E']).next();
                    let digits = digits.unwrap_or_default().trim_start_matches(['0', '.']);
                    let digits = digits.bytes().filter(u8::is_ascii_digit).count();
                    let token = formula[from..at]
                        .parse()
                        .ok()
                        .filter(|n: &f64| digits <= 15 && n.is_finite())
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

/// The functions Excel gained after 2007. Its files name them `_xlfn.XLOOKUP` and a bare name there
/// is an error (#NAME?); Excel shows and takes them bare.
// Known limit: not the ones whose files need more than the prefix (LET, LAMBDA, FILTER and what
// else fills several cells): typed here they stay as typed, and the file's own keep their prefix.
#[rustfmt::skip]
const NEWER: &[&str] = &[
    "ACOT", "ACOTH", "AGGREGATE", "ARABIC", "ARRAYTOTEXT", "BASE", "BETA.DIST", "BETA.INV",
    "BINOM.DIST", "BINOM.DIST.RANGE", "BINOM.INV", "BITAND", "BITLSHIFT", "BITOR", "BITRSHIFT",
    "BITXOR", "CEILING.MATH", "CEILING.PRECISE", "CHISQ.DIST", "CHISQ.DIST.RT", "CHISQ.INV",
    "CHISQ.INV.RT", "CHISQ.TEST", "COMBINA", "CONCAT", "CONFIDENCE.NORM", "CONFIDENCE.T", "COT",
    "COTH", "COVARIANCE.P", "COVARIANCE.S", "CSC", "CSCH", "DAYS", "DECIMAL", "ENCODEURL",
    "ERF.PRECISE", "ERFC.PRECISE", "EXPON.DIST", "F.DIST", "F.DIST.RT", "F.INV", "F.INV.RT",
    "F.TEST", "FILTERXML", "FLOOR.MATH", "FLOOR.PRECISE", "FORECAST.ETS", "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY", "FORECAST.ETS.STAT", "FORECAST.LINEAR", "FORMULATEXT", "GAMMA",
    "GAMMA.DIST", "GAMMA.INV", "GAMMALN.PRECISE", "GAUSS", "HYPGEOM.DIST", "IFNA", "IFS",
    "IMCOSH", "IMCOT", "IMCSC", "IMCSCH", "IMSEC", "IMSECH", "IMSINH", "IMTAN", "ISFORMULA",
    "ISOWEEKNUM", "LOGNORM.DIST", "LOGNORM.INV", "MAXIFS", "MINIFS", "MODE.SNGL",
    "NEGBINOM.DIST", "NORM.DIST", "NORM.INV", "NORM.S.DIST", "NORM.S.INV", "NUMBERVALUE",
    "PDURATION", "PERCENTILE.EXC", "PERCENTILE.INC", "PERCENTRANK.EXC", "PERCENTRANK.INC",
    "PERMUTATIONA", "PHI", "POISSON.DIST", "QUARTILE.EXC", "QUARTILE.INC", "RANK.AVG", "RANK.EQ",
    "RRI", "SEC", "SECH", "SHEET", "SHEETS", "SKEW.P", "STDEV.P", "STDEV.S", "SWITCH", "T.DIST",
    "T.DIST.2T", "T.DIST.RT", "T.INV", "T.INV.2T", "T.TEST", "TEXTAFTER", "TEXTBEFORE",
    "TEXTJOIN", "UNICHAR", "UNICODE", "VALUETOTEXT", "VAR.P", "VAR.S", "WEBSERVICE",
    "WEIBULL.DIST", "XLOOKUP", "XMATCH", "XOR", "Z.TEST",
];

/// `formula` with `prefix` before each of [`NEWER`], in place of the one it may have: `_xlfn.` as
/// a file keeps it, nothing as someone types it.
pub(super) fn prefixed(formula: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut at = 0;
    for (token, from, to) in tokens(formula) {
        if let Token::Function(name) = token {
            // `ıfs` is IFS in upper case only, and no function of Excel's.
            let bare = to.saturating_sub(name.len());
            let same = |said: &str| said.eq_ignore_ascii_case(&name);
            if NEWER.contains(&name.as_str()) && formula.get(bare..to).is_some_and(same) {
                out.push_str(&formula[at..from]);
                out.push_str(prefix);
                at = bare;
            }
        }
    }
    out.push_str(&formula[at..]);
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

/// The formula without what it counts from its own row, or with `rows` off its own column.
pub(super) fn fixed(formula: &str, rows: bool) -> String {
    let free = |c: Corner| matches!(if rows { c.row } else { c.col }, Some((_, false)));
    replaced(formula, |_, area| {
        (free(area.from) || area.to.is_some_and(free)).then(|| "0".to_owned())
    })
}

/// Whether `formula`, written on sheet `home`, points at `sheet`.
pub(super) fn reaches(formula: &str, home: &str, sheet: &str) -> bool {
    tokens(formula).iter().any(|(token, ..)| {
        matches!(token, Token::Area(named, _)
            if named.as_deref().unwrap_or(home).eq_ignore_ascii_case(sheet))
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

    /// Whether an area has more or less in it after this, rather than the same cells elsewhere.
    fn cuts(&self, area: &Area) -> bool {
        let part = |c: Corner| if self.rows { c.row } else { c.col };
        let Some((from, _)) = part(area.from) else {
            // Whole columns stay where they are while the rows in them move.
            return true;
        };
        let to = area.to.and_then(part).map_or(from, |(to, _)| to);
        let (from, to) = (from.min(to), from.max(to));
        if self.insert {
            from < self.at && self.at <= to
        } else {
            from < self.at.saturating_add(self.count) && self.at <= to
        }
    }

    /// Whether `formula` may come to something else after this. `named` says so of a name.
    pub fn stirs(
        &self,
        formula: &str,
        home: &str,
        sheet: &str,
        named: &dyn Fn(&str) -> bool,
    ) -> bool {
        tokens(formula).iter().any(|(token, from, to)| match token {
            Token::Area(at, area) => {
                at.as_deref().unwrap_or(home).eq_ignore_ascii_case(sheet) && self.cuts(area)
            }
            Token::Name(name) => named(&name.to_lowercase()),
            Token::Function(name) => {
                roams(name)
                    || matches!(name.as_str(), "ROW" | "COLUMN" | "CELL" | "FORMULATEXT")
                    || named(&name.to_lowercase())
            }
            Token::Error(what) => what == "#",
            Token::Other => formula[*from..*to].starts_with(':'),
            _ => false,
        })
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
//
// A result is Excel's own or there is none. Whatever depends on a function this module does not
// have, on rounding or sorting it cannot be sure Excel does the same way, or on how a region
// writes dates and money is `Unknown`, and the cell goes without a result until Excel opens it.
// Known limit: numbers read and write with a decimal point, as English and East Asian Excel do.

/// How deep parentheses, signs and functions nest, and how tall a formula's tree grows: a long
/// `1+1+…` leans left without nesting. Both are walked by recursion.
const NEST: usize = 64;
const TALL: usize = 256;
/// The most characters (UTF-16 units) a cell holds, and a formula.
const CELL_TEXT: usize = 32_767;
const FORMULA_TEXT: usize = 8_192;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

/// Something this module does not work out.
#[derive(Debug)]
struct Unknown;

type Known<T> = Result<T, Unknown>;
/// The inner error is one of Excel's: what a function given it comes to.
type Checked<T> = Known<Result<T, Value>>;

fn error(what: &str) -> Value {
    Value::Error(what.to_owned())
}

type Bounds = (u32, u32, u32, u32);

#[derive(Clone, Copy, Debug)]
struct Cells {
    sheet: usize,
    bounds: Bounds,
}

impl Cells {
    /// Rows and columns, less one.
    fn size(&self) -> (u32, u32) {
        let (r0, c0, r1, c1) = self.bounds;
        (r1 - r0, c1 - c0)
    }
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

fn parse(book: &Book, home: usize, formula: &str) -> Option<Node> {
    if formula.len() > FORMULA_TEXT && formula.chars().count() > FORMULA_TEXT {
        return None;
    }
    let mut parser = Parser {
        book,
        home,
        tokens: tokens(formula).into_iter().map(|(t, ..)| t).collect(),
        at: 0,
        depth: 0,
    };
    let (node, _) = parser.pair(1).ok()?;
    (parser.at == parser.tokens.len()).then_some(node)
}

fn taller(height: usize) -> Known<usize> {
    if height < TALL {
        Ok(height + 1)
    } else {
        Err(Unknown)
    }
}

impl Parser<'_> {
    fn take(&mut self, wanted: &Token) -> bool {
        let here = self.tokens.get(self.at) == Some(wanted);
        self.at += usize::from(here);
        here
    }

    fn deeper(&mut self) -> Known<()> {
        self.depth += 1;
        if self.depth > NEST {
            Err(Unknown)
        } else {
            Ok(())
        }
    }

    /// A tree and its height.
    fn pair(&mut self, least: u8) -> Known<(Node, usize)> {
        self.deeper()?;
        let (mut left, mut height) = self.one()?;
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
            let (right, other) = self.pair(level + 1)?;
            height = taller(height.max(other))?;
            left = Node::Pair(sign, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok((left, height))
    }

    fn one(&mut self) -> Known<(Node, usize)> {
        let token = self.tokens.get(self.at).cloned().ok_or(Unknown)?;
        self.at += 1;
        let mut height = 1;
        let mut node = match token {
            Token::Sign(sign @ ("-" | "+")) => {
                self.deeper()?;
                let (node, tall) = self.one()?;
                self.depth -= 1;
                height = taller(tall)?;
                if sign == "-" {
                    Node::Minus(Box::new(node))
                } else {
                    node
                }
            }
            Token::Number(n) => Node::Value(Value::Number(n)),
            Token::Text(words) => Node::Value(Value::Text(words)),
            Token::Error(what) => Node::Value(Value::Error(what)),
            Token::Name(name) if name.eq_ignore_ascii_case("true") => {
                Node::Value(Value::Bool(true))
            }
            Token::Name(name) if name.eq_ignore_ascii_case("false") => {
                Node::Value(Value::Bool(false))
            }
            Token::Area(sheet, area) => Node::Cells(Cells {
                sheet: sheet_at(self.book, self.home, sheet.as_deref()).ok_or(Unknown)?,
                bounds: area.bounds(),
            }),
            Token::Open => {
                let (node, tall) = self.pair(1)?;
                if !self.take(&Token::Close) {
                    return Err(Unknown);
                }
                height = tall;
                node
            }
            Token::Function(name) => {
                self.at += 1;
                let mut args = Vec::new();
                if !self.take(&Token::Close) {
                    loop {
                        match self.tokens.get(self.at) {
                            Some(Token::Comma | Token::Close) => args.push(Node::Missing),
                            _ => {
                                let (arg, tall) = self.pair(1)?;
                                height = height.max(taller(tall)?);
                                args.push(arg);
                            }
                        }
                        if self.take(&Token::Close) {
                            break;
                        }
                        if !self.take(&Token::Comma) {
                            return Err(Unknown);
                        }
                    }
                }
                // What is summed is as large as what is tested, whatever the formula says.
                if matches!(name.as_str(), "SUMIF" | "AVERAGEIF") {
                    if let [Node::Cells(tested), _, Node::Cells(summed)] = &mut args[..] {
                        let (rows, cols) = tested.size();
                        let (r0, c0, ..) = summed.bounds;
                        if r0 + rows >= MAX_ROW || c0 + cols >= MAX_COL {
                            return Err(Unknown);
                        }
                        summed.bounds = (r0, c0, r0 + rows, c0 + cols);
                    }
                }
                Node::Call(name, args)
            }
            _ => return Err(Unknown),
        };
        while self.take(&Token::Sign("%")) {
            height = taller(height)?;
            node = Node::Percent(Box::new(node));
        }
        Ok((node, height))
    }
}

fn sheet_at(book: &Book, home: usize, name: Option<&str>) -> Option<usize> {
    match name {
        Some(name) => book
            .every_sheet()
            .position(|sheet| sheet.name.eq_ignore_ascii_case(name)),
        None => Some(home),
    }
}

type At = (usize, u32, u32);

/// The fifteen digits Excel compares numbers by and writes them with.
pub(super) fn fifteen(n: f64) -> f64 {
    format!("{n:.14e}").parse().unwrap_or(n)
}

/// The number a text reads as. `Unknown` when Excel may read one this module does not: a date, a
/// time, an amount of money, more digits than it keeps.
fn number_in(text: &str) -> Known<Option<f64>> {
    let text = text.trim_matches(' ');
    if !text.contains(char::is_numeric) {
        return Ok(None);
    }
    let (body, scale) = match text.strip_suffix('%') {
        Some(body) => (body, 100.0),
        None => (text, 1.0),
    };
    let plain = body
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    if let Some(n) = body.parse::<f64>().ok().filter(|_| plain) {
        let digits = body.split(['e', 'E']).next().unwrap_or_default();
        let digits = digits.bytes().filter(u8::is_ascii_digit).count();
        return if digits <= 15 && n.is_finite() {
            Ok(Some(n / scale))
        } else {
            Err(Unknown)
        };
    }
    // `Q1` and `PO-12` are words. `5 May`, `1:30 PM` and their like in Chinese or Japanese may be dates.
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let counted = text.starts_with(|c: char| c.is_numeric() || matches!(c, '.' | '-' | '+'));
    let parted = text.matches(['/', '.', '-']).count() > 1;
    let dated = |word: &str| match word {
        "a" | "p" | "am" | "pm" | "e" => counted,
        // Japanese eras: `R6.1.1`.
        "r" | "h" | "s" | "t" | "m" => parted,
        _ => {
            word.len() > 2 && MONTHS.iter().any(|month| month.starts_with(word))
                || word
                    .chars()
                    .all(|c| "年月日时時分秒上下午前後令和平成昭大正明治元".contains(c))
        }
    };
    let lower = text.to_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty());
    if words.all(dated) {
        Err(Unknown)
    } else {
        Ok(None)
    }
}

fn as_number(value: &Value) -> Checked<f64> {
    Ok(match value {
        Value::Empty => Ok(0.0),
        Value::Number(n) => Ok(*n),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Text(text) => number_in(text)?.ok_or_else(|| error("#VALUE!")),
        Value::Error(_) => Err(value.clone()),
    })
}

fn as_text(value: &Value) -> Checked<String> {
    Ok(match value {
        Value::Empty => Ok(String::new()),
        Value::Number(n) => {
            let n = fifteen(*n);
            // Outside these Excel turns to 1E+15 at points this module does not know.
            if n != 0.0 && !(1e-4..1e15).contains(&n.abs()) {
                return Err(Unknown);
            }
            Ok(n.to_string())
        }
        Value::Bool(b) => Ok(if *b { "TRUE" } else { "FALSE" }.to_owned()),
        Value::Text(text) => Ok(text.clone()),
        Value::Error(_) => Err(value.clone()),
    })
}

fn truth_in(text: &str) -> bool {
    text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("false")
}

fn as_bool(value: &Value) -> Checked<bool> {
    match value {
        Value::Text(text) if truth_in(text) || number_in(text)?.is_some() => Err(Unknown),
        Value::Text(_) => Ok(Err(error("#VALUE!"))),
        other => Ok(as_number(other)?.map(|n| n != 0.0)),
    }
}

/// Signs compare fifteen digits, look-ups and criteria (`exact`) every bit. Where the two could
/// tell a pair apart, only what is sure either way is said.
fn number_order(a: f64, b: f64, exact: bool) -> Known<Ordering> {
    let apart = (a - b).abs() / a.abs().max(b.abs());
    // Writing the digits out is slow, and further apart than this they differ.
    let alike = a == b || (apart < 1e-13 && fifteen(a) == fifteen(b));
    if a == b || (!exact && alike && apart < 5e-16) {
        Ok(Ordering::Equal)
    } else if alike || apart < 9e-16 {
        Err(Unknown)
    } else {
        Ok(a.total_cmp(&b))
    }
}

/// Full-width letters as plain ones and hiragana as katakana: texts only this makes alike are
/// ones Excel may or may not tell apart.
fn loosely(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '\u{3041}'..='\u{3096}' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
            c => c,
        })
        .collect()
}

/// Half-width kana, and accents written on their own.
fn composed(text: &str) -> bool {
    text.contains(
        |c| matches!(c, '\u{ff61}'..='\u{ff9f}' | '\u{300}'..='\u{36f}' | '\u{3099}'..='\u{309a}'),
    )
}

/// A text made ready to be looked for in many cells.
struct Folded {
    ascii: bool,
    composed: bool,
    lower: String,
    loose: String,
}

impl Folded {
    fn new(text: &str) -> Folded {
        Folded {
            ascii: text.is_ascii(),
            composed: composed(text),
            lower: text.to_lowercase(),
            loose: loosely(text),
        }
    }

    fn is(&self, text: &str) -> Known<bool> {
        let ascii = text.is_ascii();
        if self.ascii && ascii {
            Ok(self.lower.eq_ignore_ascii_case(text))
        } else if self.lower == text.to_lowercase() {
            Ok(true)
        } else if self.loose == loosely(text)
            || (!self.ascii && !ascii && (self.composed || composed(text)))
        {
            Err(Unknown)
        } else {
            Ok(false)
        }
    }
}

/// Steps folding a cell's text to compare it takes.
fn folding(text: &str) -> usize {
    1 + text.len() / 32 + if text.is_ascii() { 0 } else { 3 }
}

fn same_text(a: &str, b: &str) -> Known<bool> {
    if a.is_ascii() && b.is_ascii() {
        Ok(a.eq_ignore_ascii_case(b))
    } else {
        Folded::new(a).is(b)
    }
}

/// Excel sorts by the rules of a language: sure only for plain letters, digits and spaces.
fn text_order(a: &str, b: &str) -> Known<Ordering> {
    let simple = |text: &str| text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ');
    if a.is_empty() || b.is_empty() || (simple(a) && simple(b)) {
        Ok(a.to_lowercase().cmp(&b.to_lowercase()))
    } else if same_text(a, b)? {
        Ok(Ordering::Equal)
    } else {
        Err(Unknown)
    }
}

/// What an empty cell counts as beside `other`.
fn blank(other: &Value) -> Value {
    match other {
        Value::Text(_) => Value::Text(String::new()),
        Value::Bool(_) => Value::Bool(false),
        _ => Value::Number(0.0),
    }
}

fn equal(a: &Value, b: &Value, exact: bool) -> Known<bool> {
    match (a, b) {
        (Value::Empty, _) => equal(&blank(b), b, exact),
        (_, Value::Empty) => equal(a, &blank(a), exact),
        (Value::Number(a), Value::Number(b)) => Ok(number_order(*a, *b, exact)?.is_eq()),
        (Value::Text(a), Value::Text(b)) => same_text(a, b),
        (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
        (Value::Error(_), _) | (_, Value::Error(_)) => Err(Unknown),
        _ => Ok(false),
    }
}

/// Excel's order: numbers, then text without regard to case, then FALSE and TRUE.
fn compare(a: &Value, b: &Value, exact: bool) -> Known<Ordering> {
    let rank = |v: &Value| match v {
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        _ => 0,
    };
    match (a, b) {
        (Value::Empty, Value::Empty) => Ok(Ordering::Equal),
        (Value::Empty, _) => compare(&blank(b), b, exact),
        (_, Value::Empty) => compare(a, &blank(a), exact),
        (Value::Number(a), Value::Number(b)) => number_order(*a, *b, exact),
        (Value::Text(a), Value::Text(b)) => text_order(a, b),
        (Value::Bool(a), Value::Bool(b)) => Ok(a.cmp(b)),
        (Value::Error(_), _) | (_, Value::Error(_)) => Err(Unknown),
        _ => Ok(rank(a).cmp(&rank(b))),
    }
}

fn close(value: f64) -> Value {
    if !value.is_finite() {
        error("#NUM!")
    } else if value.is_normal() {
        Value::Number(value)
    } else {
        Value::Number(0.0)
    }
}

/// A sum, unless it cancels down to what may be rounding alone: Excel calls some of those 0.
fn total(numbers: impl IntoIterator<Item = f64>) -> Known<Value> {
    let (mut sum, mut most) = (0.0f64, 0.0f64);
    for n in numbers {
        sum += n;
        most = most.max(n.abs()).max(sum.abs());
    }
    if sum != 0.0 && sum.abs() < most * 1e-14 {
        Err(Unknown)
    } else {
        Ok(close(sum))
    }
}

fn power(a: f64, b: f64) -> Value {
    match (a == 0.0, b) {
        (true, 0.0) => error("#NUM!"),
        (true, b) if b < 0.0 => error("#DIV/0!"),
        _ => close(a.powf(b)),
    }
}

/// The whole number below, when a last digit off could not make it another.
fn floor(n: f64) -> Known<f64> {
    if n == n.floor() || fifteen(n).floor() == n.floor() {
        Ok(n.floor())
    } else {
        Err(Unknown)
    }
}

/// `n` at `places` decimals, from its decimal digits as Excel does: 1.005 is a half there and
/// not in binary. `up` says from what is cut off, out of how much, whether the last digit grows.
fn rounded(n: f64, places: f64, up: fn(u128, u128) -> bool) -> Known<f64> {
    if places.fract() != 0.0 || places.abs() > 300.0 {
        return Err(Unknown);
    }
    let places = places as i32;
    let cut = |text: String| -> Option<f64> {
        let (digits, exponent) = text.split_once('e')?;
        let decimals = digits.split_once('.').map_or(0, |(_, d)| d.len() as i32);
        let digits: u128 = digits.replace('.', "").parse().ok()?;
        let drop = decimals - exponent.parse::<i32>().ok()? - places;
        if drop <= 0 {
            return text.parse().ok();
        }
        let step = 10u128.pow(drop.min(20) as u32);
        let whole = digits / step + u128::from(up(digits % step, step));
        format!("{whole}e{}", -places).parse().ok()
    };
    // All its digits, and the fifteen Excel goes by.
    let one = cut(format!("{:e}", n.abs())).ok_or(Unknown)?;
    let other = cut(format!("{:.14e}", n.abs())).ok_or(Unknown)?;
    if one == other {
        Ok(one * n.signum())
    } else {
        Err(Unknown)
    }
}

const HALF_UP: fn(u128, u128) -> bool = |rest, step| rest * 2 >= step;

/// What TEXT says: the plain number formats and the dates every region writes alike.
fn written(n: f64, code: &str, date1904: bool) -> Known<String> {
    if code == "@" || code.eq_ignore_ascii_case("general") {
        return as_text(&Value::Number(n))?.map_err(|_| Unknown);
    }
    let (body, percent) = match code.strip_suffix('%') {
        Some(body) => (body, 2),
        None => (code, 0),
    };
    let (whole, decimals) = body.split_once('.').unwrap_or((body, "0"));
    let zeros = |text: &str| !text.is_empty() && text.bytes().all(|b| b == b'0');
    if (whole == "#,##0" || zeros(whole)) && zeros(decimals) {
        let places = body.split_once('.').map_or(0, |(_, d)| d.len()) as i32 + percent;
        // Past fifteen digits Excel writes zeros.
        if places > 15 || n.abs() * 10f64.powi(places) >= 1e15 {
            return Err(Unknown);
        }
        let n = rounded(n, f64::from(places), HALF_UP)?;
        if n == 0.0 && n.is_sign_negative() {
            return Err(Unknown);
        }
        return Ok(format::show(n, code));
    }
    let (mut time, mut quoted) = (false, false);
    let chars: Vec<char> = code.to_lowercase().chars().collect();
    for run in chars.chunk_by(|a, b| a == b) {
        let known = match (run[0], run.len()) {
            ('"', n) => {
                quoted ^= n % 2 == 1;
                n < 3
            }
            _ if quoted => true,
            ('h' | 's', n) => {
                time = true;
                n < 3
            }
            ('y', n) => n == 2 || n == 4,
            ('m' | 'd', n) => n < 5,
            (c, _) => " /-:.年月日".contains(c),
        };
        if !known {
            return Err(Unknown);
        }
    }
    // Before March 1900 Excel's days are one off the calendar's.
    if quoted
        || (time && code.contains('"'))
        || date1904
        || !(61.0..2_958_466.0).contains(&n)
        || !format::is_date(code)
    {
        return Err(Unknown);
    }
    let day = floor(n)?;
    if !time {
        return Ok(format::show(day, code));
    }
    // A part of a second is cut off by some formats and rounded by others.
    let seconds = (n - day) * 86_400.0;
    if (seconds - seconds.round()).abs() > 1e-3 || seconds.round() >= 86_400.0 {
        return Err(Unknown);
    }
    Ok(format::show(n, code))
}

/// A pattern with `*` and `?` as Excel reads them, `~` before one meaning itself.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Star,
    Any,
    Is(char),
}

fn pattern(text: &str) -> Option<Vec<Part>> {
    if !text.contains(['*', '?', '~']) {
        return None;
    }
    let mut chars = text.chars().peekable();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        out.push(match c {
            '*' => Part::Star,
            '?' => Part::Any,
            '~' => Part::Is(
                chars
                    .next_if(|c| matches!(c, '*' | '?' | '~'))
                    .unwrap_or('~'),
            ),
            c => Part::Is(c),
        });
    }
    Some(out)
}

/// Only the last star is ever tried again, so this never takes more steps than one text's length
/// times the other's.
fn like(pattern: &[Part], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(Part::Star) => {
                star = Some((p, t));
                p += 1;
                continue;
            }
            Some(Part::Any) => {}
            Some(Part::Is(c)) if *c == text[t] => {}
            _ => {
                let Some((at, from)) = star else { return false };
                star = Some((at, from + 1));
                (p, t) = (at + 1, from + 1);
                continue;
            }
        }
        (p, t) = (p + 1, t + 1);
    }
    pattern[p..].iter().all(|part| *part == Part::Star)
}

/// Text to look for, as it is or with stars.
struct Wanted {
    text: Folded,
    pattern: Option<(Vec<Part>, Vec<Part>)>,
}

impl Wanted {
    fn new(text: &str, stars: bool) -> Known<Wanted> {
        // Longer than this Excel gives up on it.
        if text.chars().count() > 255 {
            return Err(Unknown);
        }
        let parts = stars.then(|| pattern(&text.to_lowercase())).flatten();
        Ok(Wanted {
            text: Folded::new(text),
            pattern: parts.zip(pattern(&loosely(text))),
        })
    }

    fn is(&self, text: &str) -> Known<bool> {
        let Some((parts, loose)) = &self.pattern else {
            return self.text.is(text);
        };
        if like(parts, &text.to_lowercase()) {
            Ok(true)
        } else if !text.is_ascii() && (composed(text) || like(loose, &loosely(text))) {
            Err(Unknown)
        } else {
            Ok(false)
        }
    }

    /// Steps a look at `text` takes at worst.
    fn cost(&self, text: &str) -> usize {
        let parts = self.pattern.as_ref().map_or(0, |(parts, _)| parts.len());
        folding(text) + parts * text.len() / 16
    }
}

/// Whether two texts that may be dates (a month's label, `2024/1/5`) surely say different ones: alike
/// but for a number. `24` may be `2024`, `1/13` may be `13/1`, `12:00 AM` is `0:00 AM`, and `$1.1` is
/// `$1.10` (with a comma in some countries).
fn other_date(a: &str, b: &str) -> bool {
    let digit = |c: char| c.is_ascii_digit();
    let apart = |text: &str| -> Option<(Vec<u32>, String)> {
        let runs = text.split(|c| !digit(c)).filter(|run| !run.is_empty());
        let numbers = runs.map(|run| run.parse().ok()).collect::<Option<_>>()?;
        Some((
            numbers,
            text.split(digit)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("0"),
        ))
    };
    let (Some((x, words)), Some((y, others))) = (apart(a), apart(b)) else {
        return false;
    };
    let years = |n: u32| (1900..=9999).contains(&n);
    let mut other = x.iter().zip(&y).filter(|(x, y)| x != y);
    words == others
        && !words.contains(['.', ','])
        && x.len() == y.len()
        && other
            .clone()
            .all(|(x, y)| (*x < 32 && *y < 32) || (years(*x) && years(*y)))
        && !other
            .clone()
            .any(|(x, y)| (*x.min(y), *x.max(y)) == (0, 12))
        && match other.by_ref().count() {
            0 => false,
            1 => true,
            _ => a.chars().all(|c| digit(c) || !c.is_ascii()),
        }
}

/// What COUNTIF and its kin test for: `>=10`, `app*`, or a value.
enum Criterion {
    /// A text that may be a date: whichever it is, a cell with the same text meets it.
    Date(Wanted, String),
    Number(&'static str, f64),
    Bool(bool),
    Words(Wanted),
    Order(&'static str, String),
    /// `<>` alone: any cell with something in it.
    Held,
}

impl Criterion {
    fn new(wanted: &Value) -> Known<Criterion> {
        let text = match wanted {
            Value::Empty => return Ok(Criterion::Number("=", 0.0)),
            Value::Number(n) => return Ok(Criterion::Number("=", *n)),
            Value::Bool(b) => return Ok(Criterion::Bool(*b)),
            Value::Error(_) => return Err(Unknown),
            Value::Text(text) => text,
        };
        let (sign, rest) = ["<>", "<=", ">=", "<", ">", "="]
            .iter()
            .find_map(|sign| Some((*sign, text.strip_prefix(sign)?)))
            .unwrap_or(("=", text));
        match sign {
            "<>" if rest.is_empty() => return Ok(Criterion::Held),
            // Empty cells meet these, the ones the file does not have too.
            "<>" => return Err(Unknown),
            _ if rest.is_empty() || rest.starts_with('#') => return Err(Unknown),
            _ => {}
        }
        if rest.contains(['*', '?', '~']) {
            return if sign == "=" {
                Ok(Criterion::Words(Wanted::new(rest, true)?))
            } else {
                Err(Unknown)
            };
        }
        match number_in(rest) {
            Ok(Some(n)) => return Ok(Criterion::Number(sign, n)),
            Ok(None) => {}
            Err(_) if sign == "=" => {
                return Ok(Criterion::Date(Wanted::new(rest, false)?, rest.to_owned()));
            }
            Err(_) => return Err(Unknown),
        }
        match (truth_in(rest), sign) {
            (true, "=") => Ok(Criterion::Bool(rest.eq_ignore_ascii_case("true"))),
            (true, _) => Err(Unknown),
            (false, "=") => Ok(Criterion::Words(Wanted::new(rest, false)?)),
            (false, _) => Ok(Criterion::Order(sign, rest.to_owned())),
        }
    }

    /// The cells worth asking whether they meet it.
    fn like(&self) -> Like<'_> {
        match self {
            Criterion::Number("=", n) => Like::Number(*n),
            Criterion::Words(wanted) => Like::Words(wanted),
            _ => Like::Any,
        }
    }

    /// Steps asking takes.
    fn cost(&self, value: &Value) -> usize {
        match (self, value) {
            (Criterion::Words(wanted), Value::Text(text)) => wanted.cost(text),
            (Criterion::Order(_, wanted), Value::Text(text)) => folding(wanted) + folding(text),
            (Criterion::Date(..), Value::Text(text)) => 4 * folding(text),
            (_, Value::Text(text)) => folding(text),
            _ => 1,
        }
    }

    /// Whether a cell that holds something meets it.
    fn met(&self, value: &Value) -> Known<bool> {
        match (self, value) {
            (Criterion::Number(sign, n), Value::Number(here)) => {
                Ok(holds(sign, number_order(*here, *n, true)?))
            }
            (Criterion::Number("=", n), Value::Text(text)) => match number_in(text)? {
                Some(here) => Ok(number_order(here, *n, true)?.is_eq()),
                None => Ok(false),
            },
            (Criterion::Date(..), Value::Number(_)) => Err(Unknown),
            (Criterion::Date(wanted, date), Value::Text(text)) => {
                if wanted.is(text)? {
                    Ok(true)
                } else if other_date(date, text) || number_in(text).is_ok_and(|n| n.is_none()) {
                    Ok(false)
                } else {
                    Err(Unknown)
                }
            }
            (Criterion::Bool(wanted), Value::Bool(here)) => Ok(wanted == here),
            (Criterion::Bool(_), Value::Text(text)) if truth_in(text) => Err(Unknown),
            (Criterion::Words(wanted), Value::Text(text)) => wanted.is(text),
            (Criterion::Order(sign, wanted), Value::Text(text)) if !text.is_empty() => {
                Ok(holds(sign, text_order(text, wanted)?))
            }
            (Criterion::Order(..), Value::Text(_)) => Err(Unknown),
            (Criterion::Held, Value::Error(_)) => Err(Unknown),
            (Criterion::Held, Value::Text(text)) if text.is_empty() => Err(Unknown),
            (Criterion::Held, _) => Ok(true),
            _ => Ok(false),
        }
    }
}

fn holds(sign: &str, order: Ordering) -> bool {
    match sign {
        "=" => order.is_eq(),
        "<>" => order.is_ne(),
        "<" => order.is_lt(),
        ">" => order.is_gt(),
        "<=" => order.is_le(),
        _ => order.is_ge(),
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

/// What to look for in a column.
enum Like<'t> {
    Any,
    Number(f64),
    Words(&'t Wanted),
}

/// What a column's cells hold, read once: totals and look-ups by the thousand go through the same
/// few columns.
struct Column {
    /// By row, without the empty ones.
    cells: Vec<(u32, Known<Value>)>,
    /// Where each number is, one written as text too, smallest first.
    numbers: Vec<(f64, usize)>,
    /// Where texts are by the hash of their loosest form.
    words: HashMap<u64, Vec<usize>>,
    /// Cells that leave a comparison with anything unsure.
    unsure: Vec<usize>,
}

fn hashed(loose: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    loose.hash(&mut hasher);
    hasher.finish()
}

impl Column {
    fn push(&mut self, row: u32, value: Known<Value>) {
        let at = self.cells.len();
        match &value {
            Ok(Value::Number(n)) => self.numbers.push((*n, at)),
            Ok(Value::Text(text)) => {
                match number_in(text) {
                    Ok(Some(n)) => self.numbers.push((n, at)),
                    Ok(None) => {}
                    Err(_) => self.unsure.push(at),
                }
                if !text.is_ascii() && composed(text) {
                    self.unsure.push(at);
                }
                let words = self.words.entry(hashed(&loosely(text)));
                words.or_default().push(at);
            }
            Ok(_) => {}
            Err(_) => self.unsure.push(at),
        }
        self.cells.push((row, value));
    }

    /// Every cell that is, or may be, what is looked for, in order. `None`: any may.
    fn like(&self, wanted: &Like) -> Option<Vec<usize>> {
        let mut out = self.unsure.clone();
        match wanted {
            Like::Number(n) => {
                // Wider than any two numbers `number_order` is not sure to tell apart.
                let around = n.abs() * 1e-12;
                let from = self.numbers.partition_point(|(x, _)| *x < n - around);
                let near = self.numbers[from..].iter();
                out.extend(near.take_while(|(x, _)| *x <= n + around).map(|(_, at)| at));
            }
            Like::Words(wanted) if wanted.pattern.is_none() && !wanted.text.composed => {
                out.extend(
                    self.words
                        .get(&hashed(&wanted.text.loose))
                        .into_iter()
                        .flatten(),
                );
            }
            _ => return None,
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }
}

/// By sheet and column; `None` for one whose text is too much to keep.
type Columns = HashMap<(usize, u32), Option<Rc<Column>>>;

/// The cells of a block that meet a criterion: a report asks for the same twelve months in every
/// row.
type Picks = HashMap<(usize, Bounds, String), Rc<Vec<(u32, u32)>>>;
/// The most of them kept, and the most numbers one function takes.
const PLACES: usize = 4_000_000;

/// The most text of columns kept beside the book's own.
const COLUMN_TEXT: usize = 16 << 20;

struct Work<'a> {
    book: &'a Book,
    /// The formulas to work out again, and those worked out so far; `None` when one cannot be.
    stale: &'a BTreeSet<At>,
    done: HashMap<At, Option<Value>>,
    /// How many of each column's formulas are still to be worked out.
    left: HashMap<(usize, u32), usize>,
    columns: std::cell::RefCell<Columns>,
    texts: std::cell::Cell<usize>,
    picks: std::cell::RefCell<Picks>,
    held: std::cell::Cell<usize>,
    /// Formulas whose stored result was right when the file was saved and need not be now.
    aged: &'a BTreeSet<At>,
    spent: std::cell::Cell<usize>,
}

/// Goes through the cells of a block the sheet has, in order. It jumps from one to the next: a
/// block may be a million rows with two in it. Each jump is a `None`, for who counts the steps.
fn across(
    sheet: &Sheet,
    (r0, c0, r1, c1): Bounds,
) -> impl Iterator<Item = Option<((u32, u32), &Cell)>> {
    let mut run = sheet.cells.range((r0, c0)..=(r1, c1));
    std::iter::from_fn(move || {
        let (&(r, c), cell) = run.next()?;
        if c < c0 {
            run = sheet.cells.range((r, c0)..=(r1, c1));
        } else if c > c1 {
            if r == r1 {
                return None;
            }
            run = sheet.cells.range((r + 1, c0)..=(r1, c1));
        } else {
            return Some(Some(((r, c), cell)));
        }
        Some(None)
    })
}

impl Work<'_> {
    fn spend(&self, steps: usize) -> Known<()> {
        self.spent.set(self.spent.get() + steps);
        if self.over() {
            Err(Unknown)
        } else {
            Ok(())
        }
    }

    fn over(&self) -> bool {
        self.spent.get() > WORK_LIMIT
    }

    fn value(&self, at: At, cell: &Cell) -> Known<Value> {
        if cell.formula || cell.locked {
            if let Some(value) = self.done.get(&at) {
                return value.clone().ok_or(Unknown);
            }
            // One still to come here waits for itself, round a circle.
            if self.stale.contains(&at) || self.aged.contains(&at) {
                return Err(Unknown);
            }
        }
        stored(cell)
    }

    fn cell(&self, (sheet, r, c): At) -> Known<Value> {
        let cell = self.book.sheet(sheet).cells.get(&(r, c));
        self.spend(1 + cell.map_or(0, |cell| cell.text.len() / 64))?;
        cell.map_or(Ok(Value::Empty), |cell| self.value((sheet, r, c), cell))
    }

    /// A column read once, unless formulas in it are still to come.
    fn column(&self, sheet: usize, col: u32) -> Known<Option<Rc<Column>>> {
        if self.left.get(&(sheet, col)).is_some_and(|left| *left > 0) {
            return Ok(None);
        }
        if let Some(column) = self.columns.borrow().get(&(sheet, col)) {
            return Ok(column.clone());
        }
        let mut column = Column {
            cells: Vec::new(),
            numbers: Vec::new(),
            words: HashMap::new(),
            unsure: Vec::new(),
        };
        let mut letters = self.texts.get();
        for one in across(self.book.sheet(sheet), (0, col, MAX_ROW - 1, col)) {
            self.spend(2)?;
            let Some(((r, c), cell)) = one else { continue };
            self.spend(folding(&cell.text))?;
            let value = self.value((sheet, r, c), cell);
            if let Ok(Value::Text(text)) = &value {
                letters += text.len();
            }
            if letters > COLUMN_TEXT {
                break;
            }
            if !matches!(value, Ok(Value::Empty)) {
                column.push(r, value);
            }
        }
        column.numbers.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let column = (letters <= COLUMN_TEXT).then(|| {
            self.texts.set(letters);
            Rc::new(column)
        });
        let mut columns = self.columns.borrow_mut();
        columns.insert((sheet, col), column.clone());
        Ok(column)
    }

    /// Goes through what the cells of a block hold and where, counted from its corner, in order
    /// and without empty ones, until `f` has seen enough. It may pass over any that are not
    /// `like` what is looked for.
    fn each(
        &self,
        cells: &Cells,
        like: Like,
        mut f: impl FnMut((u32, u32), &Value) -> Known<bool>,
    ) -> Known<()> {
        let (r0, c0, r1, c1) = cells.bounds;
        let column = if c0 == c1 && r1 - r0 >= 32 {
            self.column(cells.sheet, c0)?
        } else {
            None
        };
        if let Some(column) = column {
            let from = column.cells.partition_point(|(r, _)| *r < r0);
            let to = column.cells.partition_point(|(r, _)| *r <= r1);
            let places = column.like(&like);
            self.spend(1 + places.as_ref().map_or(0, Vec::len))?;
            for i in 0..places.as_ref().map_or(to - from, Vec::len) {
                let at = places.as_ref().map_or(from + i, |places| places[i]);
                // Next to a walk through the sheet going down a column takes no time.
                if i % 8 == 0 {
                    self.spend(1)?;
                }
                if !(from..to).contains(&at) {
                    continue;
                }
                let (r, value) = &column.cells[at];
                if !f((r - r0, 0), value.as_ref().map_err(|_| Unknown)?)? {
                    break;
                }
            }
            return Ok(());
        }
        for one in across(self.book.sheet(cells.sheet), cells.bounds) {
            self.spend(1)?;
            let Some(((r, c), cell)) = one else { continue };
            self.spend(cell.text.len() / 64)?;
            match self.value((cells.sheet, r, c), cell)? {
                Value::Empty => {}
                value => {
                    if !f((r - r0, c - c0), &value)? {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    fn eval(&self, node: &Node) -> Known<Value> {
        self.spend(1)?;
        Ok(match node {
            Node::Value(value) => value.clone(),
            Node::Missing => return Err(Unknown),
            Node::Cells(cells) => {
                let (r0, c0, ..) = cells.bounds;
                if cells.size() != (0, 0) {
                    return Err(Unknown);
                }
                self.cell((cells.sheet, r0, c0))?
            }
            Node::Minus(one) => close(-ok!(as_number(&self.eval(one)?)?)),
            Node::Percent(one) => close(ok!(as_number(&self.eval(one)?)?) / 100.0),
            Node::Pair(sign, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                return self.paired(sign, &a, &b);
            }
            Node::Call(name, args) => return self.call(name, args),
        })
    }

    fn paired(&self, sign: &str, a: &Value, b: &Value) -> Known<Value> {
        Ok(match sign {
            "&" => {
                let (a, b) = (ok!(as_text(a)?), ok!(as_text(b)?));
                self.joined([a.as_str(), &b], "")?
            }
            "+" | "-" | "*" | "/" | "^" => {
                let (a, b) = (ok!(as_number(a)?), ok!(as_number(b)?));
                match sign {
                    "+" => total([a, b])?,
                    "-" => total([a, -b])?,
                    "*" => close(a * b),
                    "/" if b == 0.0 => error("#DIV/0!"),
                    "/" => close(a / b),
                    _ => power(a, b),
                }
            }
            _ => {
                for side in [a, b] {
                    if matches!(side, Value::Error(_)) {
                        return Ok(side.clone());
                    }
                }
                Value::Bool(match sign {
                    "=" => equal(a, b, false)?,
                    "<>" => !equal(a, b, false)?,
                    _ => holds(sign, compare(a, b, false)?),
                })
            }
        })
    }

    /// Pieces put together, when a cell can hold them.
    fn joined<'t>(&self, pieces: impl IntoIterator<Item = &'t str>, between: &str) -> Known<Value> {
        let mut out = String::new();
        for (i, piece) in pieces.into_iter().enumerate() {
            if i > 0 {
                out += between;
            }
            out += piece;
            if out.len() > CELL_TEXT * 4 {
                return Err(Unknown);
            }
        }
        self.spend(out.len() / 16)?;
        if out.encode_utf16().count() > CELL_TEXT {
            return Err(Unknown);
        }
        Ok(Value::Text(out))
    }

    /// The numbers a total counts: every number in a block, and what is written in place.
    fn numbers(&self, args: &[Node]) -> Checked<Vec<f64>> {
        let mut out = Vec::new();
        let mut failed: Option<Value> = None;
        // Which of two different errors Excel comes to first is not sure.
        let fail = |failed: &mut Option<Value>, error: Value| match failed {
            Some(other) if *other != error => Err(Unknown),
            _ => {
                *failed = Some(error);
                Ok(())
            }
        };
        for arg in args {
            match arg {
                Node::Missing => out.push(0.0),
                Node::Cells(cells) => self.each(cells, Like::Any, |_, value| {
                    match value {
                        Value::Number(n) => out.push(*n),
                        Value::Error(_) => fail(&mut failed, value.clone())?,
                        _ => {}
                    }
                    Ok(true)
                })?,
                _ => {
                    let value = self.eval(arg)?;
                    // These hand on the cell itself, and a cell's text is not counted.
                    let refers = matches!(arg, Node::Call(name, _)
                        if matches!(name.as_str(), "IF" | "IFS" | "INDEX" | "XLOOKUP"));
                    if refers && !matches!(value, Value::Number(_) | Value::Error(_)) {
                        return Err(Unknown);
                    }
                    match as_number(&value)? {
                        Ok(n) => out.push(n),
                        Err(error) => fail(&mut failed, error)?,
                    }
                }
            }
            if out.len() > PLACES {
                return Err(Unknown);
            }
        }
        Ok(failed.map_or(Ok(out), Err))
    }

    /// What every argument holds, empty cells left out, and whether it is a block's.
    fn values(&self, args: &[Node]) -> Known<Vec<(Value, bool)>> {
        let mut out = Vec::new();
        for arg in args {
            if let Node::Cells(cells) = arg {
                self.each(cells, Like::Any, |_, value| {
                    let text = if let Value::Text(text) = value {
                        text
                    } else {
                        ""
                    };
                    self.spend(1 + text.len() / 16)?;
                    out.push((value.clone(), true));
                    Ok(true)
                })?;
            } else {
                out.push((self.eval(arg)?, false));
            }
        }
        Ok(out)
    }

    /// The cells of a block, counted from its corner, that meet a criterion.
    fn meeting(&self, cells: &Cells, wanted: &Criterion) -> Known<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        self.each(cells, wanted.like(), |at, value| {
            self.spend(wanted.cost(value))?;
            if wanted.met(value)? {
                out.push(at);
            }
            Ok(true)
        })?;
        Ok(out)
    }

    /// The cells, counted from their block's corner, that meet every range and criterion pair.
    fn picked(&self, pairs: &[Node], size: Option<(u32, u32)>) -> Known<Vec<(u32, u32)>> {
        let mut size = size;
        let mut out: Option<Vec<(u32, u32)>> = None;
        for pair in pairs.chunks(2) {
            let [Node::Cells(cells), wanted] = pair else {
                return Err(Unknown);
            };
            if *size.get_or_insert(cells.size()) != cells.size() {
                return Err(Unknown);
            }
            let wanted = self.eval(wanted)?;
            let key = (cells.sheet, cells.bounds, format!("{wanted:?}"));
            let here = self.picks.borrow().get(&key).cloned();
            let here = match here {
                Some(here) => here,
                None => {
                    let here = Rc::new(self.meeting(cells, &Criterion::new(&wanted)?)?);
                    self.held
                        .set(self.held.get() + here.len() + key.2.len() / 8);
                    if self.held.get() < PLACES {
                        self.picks.borrow_mut().insert(key, here.clone());
                    }
                    here
                }
            };
            self.spend(here.len() / 8)?;
            out = Some(match out {
                None => here.to_vec(),
                // Both in order.
                Some(mut out) => {
                    out.retain(|at| here.binary_search(at).is_ok());
                    out
                }
            });
        }
        out.ok_or(Unknown)
    }

    /// The numbers of `from` at these places.
    fn at_places(&self, from: &Node, places: &[(u32, u32)]) -> Checked<Vec<f64>> {
        let Node::Cells(cells) = from else {
            return Err(Unknown);
        };
        let mut out = Vec::new();
        for (r, c) in places {
            match self.cell((cells.sheet, cells.bounds.0 + r, cells.bounds.1 + c))? {
                Value::Number(n) => out.push(n),
                error @ Value::Error(_) => return Ok(Err(error)),
                _ => {}
            }
        }
        Ok(Ok(out))
    }

    /// Where `wanted` is along a single row or column, from 0: the same value, or with `near`
    /// the last one no greater in a sorted run.
    fn found(&self, wanted: &Value, cells: &Cells, near: bool, stars: bool) -> Known<Option<u32>> {
        if cells.size().0 != 0 && cells.size().1 != 0 {
            return Err(Unknown);
        }
        let zero = Value::Number(0.0);
        let wanted = match wanted {
            Value::Empty if near => return Err(Unknown),
            Value::Empty => &zero,
            other => other,
        };
        let words = match wanted {
            Value::Text(text) => Some(Wanted::new(text, stars && !near)?),
            _ => None,
        };
        let mut last = None;
        let mut before: Option<Value> = None;
        let like = match (&words, wanted) {
            _ if near => Like::Any,
            (Some(words), _) => Like::Words(words),
            (_, Value::Number(n)) => Like::Number(*n),
            _ => Like::Any,
        };
        self.each(cells, like, |(r, c), value| {
            // A cell of another kind never matches, an empty one included.
            if std::mem::discriminant(value) != std::mem::discriminant(wanted) {
                return Ok(true);
            }
            if near {
                self.spend(1)?;
                for one in [value, wanted] {
                    if let Value::Text(text) = one {
                        self.spend(2 * folding(text))?;
                    }
                }
                // Excel halves its way to it, so in a run out of order it lands anywhere.
                if let Some(before) = &before {
                    if compare(before, value, true)?.is_gt() {
                        return Err(Unknown);
                    }
                }
                if compare(value, wanted, true)?.is_le() {
                    last = Some(r + c);
                }
                before = Some(value.clone());
                return Ok(true);
            }
            let same = match (&words, value) {
                (Some(words), Value::Text(text)) => {
                    self.spend(words.cost(text))?;
                    words.is(text)?
                }
                _ => equal(value, wanted, true)?,
            };
            if same {
                last = Some(r + c);
            }
            Ok(!same)
        })?;
        Ok(last)
    }

    fn call(&self, name: &str, args: &[Node]) -> Known<Value> {
        match name {
            "VLOOKUP" | "HLOOKUP" | "XLOOKUP" | "INDEX" | "MATCH" => self.look_up(name, args),
            "IF" | "IFS" | "IFERROR" | "IFNA" | "AND" | "OR" | "NOT" | "ISBLANK" | "ISNUMBER"
            | "ISTEXT" | "ISERROR" => self.choose(name, args),
            "CONCATENATE" | "CONCAT" | "TEXTJOIN" | "LEN" | "LEFT" | "RIGHT" | "MID" | "TRIM"
            | "UPPER" | "LOWER" | "SUBSTITUTE" | "VALUE" | "TEXT" => self.spell(name, args),
            _ => self.count(name, args),
        }
    }

    fn arg(&self, args: &[Node], i: usize) -> Known<Value> {
        self.eval(args.get(i).ok_or(Unknown)?)
    }

    fn number(&self, args: &[Node], i: usize) -> Checked<f64> {
        as_number(&self.arg(args, i)?)
    }

    /// A number that may be left out.
    fn number_or(&self, args: &[Node], i: usize, other: f64) -> Checked<f64> {
        match args.get(i) {
            None => Ok(Ok(other)),
            Some(Node::Missing) => Ok(Ok(0.0)),
            Some(_) => self.number(args, i),
        }
    }

    fn count(&self, name: &str, args: &[Node]) -> Known<Value> {
        let average = |numbers: Vec<f64>| match (numbers.len(), total(numbers)?) {
            (0, _) => Ok(error("#DIV/0!")),
            (n, Value::Number(sum)) => Ok(close(sum / n as f64)),
            (_, error) => Ok(error),
        };
        Ok(match name {
            "SUM" => total(ok!(self.numbers(args)?))?,
            "AVERAGE" => average(ok!(self.numbers(args)?))?,
            "PRODUCT" => {
                let all = ok!(self.numbers(args)?);
                close(if all.is_empty() {
                    0.0
                } else {
                    all.iter().product()
                })
            }
            "MIN" | "MAX" => {
                let all = ok!(self.numbers(args)?).into_iter();
                let one = all.reduce(if name == "MIN" { f64::min } else { f64::max });
                close(one.unwrap_or(0.0))
            }
            "MEDIAN" | "LARGE" | "SMALL" => {
                let (from, rank) = if name == "MEDIAN" {
                    (args, None)
                } else {
                    let from = args.get(..1).ok_or(Unknown)?;
                    (from, Some(ok!(self.number(args, 1)?)))
                };
                let mut all = ok!(self.numbers(from)?);
                self.spend(all.len())?;
                all.sort_by(f64::total_cmp);
                let n = all.len();
                match rank {
                    _ if n == 0 => error("#NUM!"),
                    None => close((all[(n - 1) / 2] + all[n / 2]) / 2.0),
                    Some(rank) if rank.fract() != 0.0 => return Err(Unknown),
                    Some(rank) if !(1.0..=n as f64).contains(&rank) => error("#NUM!"),
                    Some(rank) if name == "SMALL" => close(all[rank as usize - 1]),
                    Some(rank) => close(all[n - rank as usize]),
                }
            }
            "RANK" | "RANK.EQ" => {
                let n = ok!(self.number(args, 0)?);
                let up = ok!(self.number_or(args, 2, 0.0)?) != 0.0;
                let from @ [Node::Cells(_)] = args.get(1..2).ok_or(Unknown)? else {
                    return Err(Unknown);
                };
                let (mut here, mut ahead) = (false, 0.0);
                for x in ok!(self.numbers(from)?) {
                    match number_order(x, n, true)? {
                        Ordering::Equal => here = true,
                        Ordering::Less if up => ahead += 1.0,
                        Ordering::Greater if !up => ahead += 1.0,
                        _ => {}
                    }
                }
                if here {
                    close(ahead + 1.0)
                } else {
                    error("#N/A")
                }
            }
            "COUNT" | "COUNTA" => {
                let mut n = 0.0;
                for (value, block) in self.values(args)? {
                    match value {
                        Value::Number(_) => n += 1.0,
                        // Written in place, some texts count as numbers.
                        Value::Empty => return Err(Unknown),
                        Value::Text(_) | Value::Bool(_) if name == "COUNT" && !block => {
                            return Err(Unknown)
                        }
                        _ if name == "COUNTA" => n += 1.0,
                        _ => {}
                    }
                }
                close(n)
            }
            "COUNTBLANK" => {
                let [Node::Cells(cells)] = args else {
                    return Err(Unknown);
                };
                let (rows, cols) = cells.size();
                let mut left = f64::from(rows + 1) * f64::from(cols + 1);
                self.each(cells, Like::Any, |_, value| {
                    if !matches!(value, Value::Text(text) if text.is_empty()) {
                        left -= 1.0;
                    }
                    Ok(true)
                })?;
                close(left)
            }
            "SUMPRODUCT" => {
                let mut size = None;
                let mut failed = None;
                let mut products: Option<BTreeMap<(u32, u32), f64>> = None;
                for arg in args {
                    let Node::Cells(cells) = arg else {
                        return Err(Unknown);
                    };
                    if *size.get_or_insert(cells.size()) != cells.size() {
                        return Err(Unknown);
                    }
                    let mut here = BTreeMap::new();
                    self.each(cells, Like::Any, |at, value| {
                        match value {
                            Value::Number(n) => {
                                self.spend(2)?;
                                here.insert(at, *n);
                            }
                            Value::Error(_) if failed.as_ref().is_some_and(|e| e != value) => {
                                return Err(Unknown)
                            }
                            Value::Error(_) => failed = Some(value.clone()),
                            _ => {}
                        }
                        Ok(true)
                    })?;
                    products = Some(match products {
                        None => here,
                        Some(products) => products
                            .into_iter()
                            .filter_map(|(at, n)| Some((at, n * here.get(&at)?)))
                            .collect(),
                    });
                }
                match failed {
                    Some(error) => error,
                    None => total(products.ok_or(Unknown)?.into_values())?,
                }
            }
            "COUNTIF" | "COUNTIFS" => close(self.picked(args, None)?.len() as f64),
            "SUMIF" | "AVERAGEIF" => {
                let places = self.picked(args.get(..2).ok_or(Unknown)?, None)?;
                let numbers = ok!(self.at_places(args.get(2).unwrap_or(&args[0]), &places)?);
                if name == "SUMIF" {
                    total(numbers)?
                } else {
                    average(numbers)?
                }
            }
            "SUMIFS" | "AVERAGEIFS" => {
                let Some(Node::Cells(from)) = args.first() else {
                    return Err(Unknown);
                };
                let places = self.picked(&args[1..], Some(from.size()))?;
                let numbers = ok!(self.at_places(&args[0], &places)?);
                if name == "SUMIFS" {
                    total(numbers)?
                } else {
                    average(numbers)?
                }
            }
            "ABS" => close(ok!(self.number(args, 0)?).abs()),
            "INT" => close(floor(ok!(self.number(args, 0)?))?),
            "SQRT" => close(ok!(self.number(args, 0)?).sqrt()),
            "POWER" => {
                let a = ok!(self.number(args, 0)?);
                power(a, ok!(self.number(args, 1)?))
            }
            "MOD" => {
                let (a, b) = (ok!(self.number(args, 0)?), ok!(self.number(args, 1)?));
                if b == 0.0 {
                    return Ok(error("#DIV/0!"));
                }
                // The remainder itself, and by the sum Excel does: they part at the last digit.
                let rest = a % b;
                let rest = if rest != 0.0 && (rest < 0.0) != (b < 0.0) {
                    rest + b
                } else {
                    rest
                };
                if (a / b).abs() > 1e12 || rest != a - b * (a / b).floor() {
                    return Err(Unknown);
                }
                close(rest)
            }
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "TRUNC" => {
                let n = ok!(self.number(args, 0)?);
                let up: fn(u128, u128) -> bool = match name {
                    "ROUND" => HALF_UP,
                    "ROUNDUP" => |rest, _| rest > 0,
                    _ => |_, _| false,
                };
                close(rounded(n, ok!(self.number_or(args, 1, 0.0)?), up)?)
            }
            // Dates counted from 1904 differ by four years.
            "DATE" | "YEAR" | "MONTH" | "DAY" if self.book.date1904 => return Err(Unknown),
            "DATE" => {
                let year = ok!(self.number(args, 0)?);
                let month = ok!(self.number(args, 1)?);
                let day = ok!(self.number(args, 2)?);
                if [year, month, day].iter().any(|n| n.fract() != 0.0)
                    || month.abs() > 1e5
                    || day.abs() > 1e7
                {
                    return Err(Unknown);
                }
                let year = if (0.0..1900.0).contains(&year) {
                    year + 1900.0
                } else {
                    year
                };
                if !(1900.0..=9999.0).contains(&year) {
                    return Ok(error("#NUM!"));
                }
                let months = year as i64 * 12 + month as i64 - 1;
                let first =
                    format::serial(months.div_euclid(12), months.rem_euclid(12) as u32 + 1, 1);
                match first + day - 1.0 {
                    // Before March 1900 Excel's days are one off the calendar's.
                    n if n < 61.0 => return Err(Unknown),
                    n if n > 2_958_465.0 => error("#NUM!"),
                    n => close(n),
                }
            }
            "YEAR" | "MONTH" | "DAY" => {
                let n = floor(ok!(self.number(args, 0)?))?;
                if !(0.0..=2_958_465.0).contains(&n) {
                    return Ok(error("#NUM!"));
                }
                // Excel's calendar has a day 0 and a 29 February 1900.
                let (year, month, day) = match n as u32 {
                    0 => (1900, 1, 0),
                    60 => (1900, 2, 29),
                    n => {
                        let (year, month, day, ..) =
                            format::civil(f64::from(n + u32::from(n < 60)));
                        (year, month, day)
                    }
                };
                close(match name {
                    "YEAR" => year as f64,
                    "MONTH" => f64::from(month),
                    _ => f64::from(day),
                })
            }
            _ => return Err(Unknown),
        })
    }

    fn choose(&self, name: &str, args: &[Node]) -> Known<Value> {
        let value = |i: usize| self.arg(args, i);
        Ok(match name {
            "IF" => {
                if ok!(as_bool(&value(0)?)?) {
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
                    if ok!(as_bool(&self.eval(when)?)?) {
                        return self.eval(then);
                    }
                }
                error("#N/A")
            }
            "IFERROR" | "IFNA" => match value(0)? {
                Value::Error(e) if name == "IFERROR" || e == "#N/A" => value(1)?,
                Value::Empty => return Err(Unknown),
                other => other,
            },
            "AND" | "OR" => {
                let mut said = Vec::new();
                for (one, block) in self.values(args)? {
                    match one {
                        // A block's words are passed over.
                        Value::Text(_) if block => {}
                        Value::Text(_) | Value::Empty => return Err(Unknown),
                        other => said.push(ok!(as_bool(&other)?)),
                    }
                }
                if said.is_empty() {
                    error("#VALUE!")
                } else if name == "AND" {
                    Value::Bool(said.iter().all(|b| *b))
                } else {
                    Value::Bool(said.contains(&true))
                }
            }
            "NOT" => Value::Bool(!ok!(as_bool(&value(0)?)?)),
            "ISBLANK" => match (value(0)?, args.first()) {
                (Value::Empty, Some(Node::Cells(_))) => Value::Bool(true),
                (Value::Empty, _) => return Err(Unknown),
                _ => Value::Bool(false),
            },
            "ISNUMBER" => Value::Bool(matches!(value(0)?, Value::Number(_))),
            "ISTEXT" => Value::Bool(matches!(value(0)?, Value::Text(_))),
            "ISERROR" => Value::Bool(matches!(value(0)?, Value::Error(_))),
            _ => return Err(Unknown),
        })
    }

    fn spell(&self, name: &str, args: &[Node]) -> Known<Value> {
        let words = |i: usize| as_text(&self.arg(args, i)?);
        Ok(match name {
            "CONCATENATE" | "CONCAT" => {
                let wide = |arg: &Node| matches!(arg, Node::Cells(c) if c.size() != (0, 0));
                if name == "CONCATENATE" && args.iter().any(wide) {
                    return Err(Unknown);
                }
                let mut out = Vec::new();
                for (one, _) in self.values(args)? {
                    out.push(ok!(as_text(&one)?));
                }
                self.joined(out.iter().map(String::as_str), "")?
            }
            "TEXTJOIN" => {
                let between = ok!(words(0)?);
                if !ok!(as_bool(&self.arg(args, 1)?)?) {
                    return Err(Unknown);
                }
                let mut out = Vec::new();
                for (one, _) in self.values(args.get(2..).ok_or(Unknown)?)? {
                    out.push(ok!(as_text(&one)?));
                }
                let out = out.iter().map(String::as_str);
                self.joined(out.filter(|words| !words.is_empty()), &between)?
            }
            "LEN" | "LEFT" | "RIGHT" | "MID" => {
                let text: Vec<char> = ok!(words(0)?).chars().collect();
                // Newer Excels count an emoji as one, older ones as two.
                if text.iter().any(|c| c.len_utf16() > 1) {
                    return Err(Unknown);
                }
                if name == "LEN" {
                    return Ok(close(text.len() as f64));
                }
                let (from, count) = if name == "MID" {
                    (ok!(self.number(args, 1)?), ok!(self.number(args, 2)?))
                } else {
                    (1.0, ok!(self.number_or(args, 1, 1.0)?))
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
            "TRIM" => {
                let text = ok!(words(0)?);
                self.joined(text.split(' ').filter(|word| !word.is_empty()), " ")?
            }
            "UPPER" | "LOWER" => {
                let text = ok!(words(0)?);
                // `ß` and the Greek sigma turn into something else here than in Excel.
                if text.contains(|c: char| {
                    matches!(c, 'Σ' | 'σ' | 'ς')
                        || c.to_uppercase().len() + c.to_lowercase().len() > 2
                }) {
                    return Err(Unknown);
                }
                Value::Text(if name == "UPPER" {
                    text.to_uppercase()
                } else {
                    text.to_lowercase()
                })
            }
            "SUBSTITUTE" if args.len() == 3 => {
                let (text, old, new) = (ok!(words(0)?), ok!(words(1)?), ok!(words(2)?));
                if old.is_empty() {
                    Value::Text(text)
                } else {
                    self.joined(text.split(&old), &new)?
                }
            }
            "VALUE" => match self.arg(args, 0)? {
                Value::Bool(_) => return Err(Unknown),
                value => close(ok!(as_number(&value)?)),
            },
            "TEXT" => {
                let (value, code) = (self.arg(args, 0)?, ok!(words(1)?));
                // Words come back as they are, but for the parts of a code made for them.
                if matches!(&value, Value::Text(text) if number_in(text)?.is_none()) {
                    return if code.contains(['@', ';']) || code.is_empty() {
                        Err(Unknown)
                    } else {
                        Ok(value)
                    };
                }
                if matches!(value, Value::Bool(_)) {
                    return Err(Unknown);
                }
                let n = ok!(as_number(&value)?);
                Value::Text(written(n, &code, self.book.date1904)?)
            }
            _ => return Err(Unknown),
        })
    }

    fn look_up(&self, name: &str, args: &[Node]) -> Known<Value> {
        let cells = |i: usize| match args.get(i) {
            Some(Node::Cells(cells)) => Ok(*cells),
            _ => Err(Unknown),
        };
        if name == "INDEX" {
            let block = cells(0)?;
            let (r0, c0, ..) = block.bounds;
            let (rows, cols) = block.size();
            let mut row = ok!(self.number_or(args, 1, 0.0)?);
            let mut col = ok!(self.number_or(args, 2, 0.0)?);
            if args.len() < 3 && rows == 0 {
                (row, col) = (1.0, row);
            }
            if rows == 0 && row == 0.0 {
                row = 1.0
            }
            if cols == 0 && col == 0.0 {
                col = 1.0
            }
            if row < 1.0 || col < 1.0 || args.len() > 3 {
                return Err(Unknown);
            }
            if row >= f64::from(rows) + 2.0 || col >= f64::from(cols) + 2.0 {
                return Ok(error(LOST));
            }
            return self.cell((block.sheet, r0 + row as u32 - 1, c0 + col as u32 - 1));
        }
        let wanted = self.arg(args, 0)?;
        if matches!(wanted, Value::Error(_)) {
            return Ok(wanted);
        }
        let block = cells(1)?;
        let (r0, c0, r1, c1) = block.bounds;
        if name == "MATCH" {
            let near = ok!(self.number_or(args, 2, 1.0)?);
            if near < 0.0 {
                return Err(Unknown);
            }
            return Ok(match self.found(&wanted, &block, near > 0.0, true)? {
                Some(at) => close(f64::from(at) + 1.0),
                None => error("#N/A"),
            });
        }
        if name == "XLOOKUP" {
            let from = cells(2)?;
            // An empty cell looks for an empty one here, and it can hand on a whole row.
            if args.len() > 4 || wanted == Value::Empty || from.size() != block.size() {
                return Err(Unknown);
            }
            return match self.found(&wanted, &block, false, false)? {
                Some(at) if c0 == c1 => self.cell((from.sheet, from.bounds.0 + at, from.bounds.1)),
                Some(at) => self.cell((from.sheet, from.bounds.0, from.bounds.1 + at)),
                None if args.len() > 3 => self.eval(&args[3]),
                None => Ok(error("#N/A")),
            };
        }
        let down = name == "VLOOKUP";
        let nth = ok!(self.number(args, 2)?);
        let near = match args.get(3) {
            None => true,
            Some(Node::Missing) => false,
            Some(node) => ok!(as_bool(&self.eval(node)?)?),
        };
        let (key, wide) = if down {
            ((r0, c0, r1, c0), c1 - c0 + 1)
        } else {
            ((r0, c0, r0, c1), r1 - r0 + 1)
        };
        if nth < 1.0 {
            return Ok(error("#VALUE!"));
        }
        if nth >= f64::from(wide) + 1.0 {
            return Ok(error(LOST));
        }
        let nth = nth as u32 - 1;
        let key = Cells {
            sheet: block.sheet,
            bounds: key,
        };
        match self.found(&wanted, &key, near, true)? {
            Some(at) if down => self.cell((block.sheet, r0 + at, c0 + nth)),
            Some(at) => self.cell((block.sheet, r0 + nth, c0 + at)),
            None => Ok(error("#N/A")),
        }
    }
}

/// Whether a file can carry a text both ways: `_x000D_` in one stands for a character.
fn carried(text: &str) -> bool {
    !text.contains("_x") && !text.contains(|c: char| c < ' ' && !matches!(c, '\t' | '\n'))
}

/// What the file (or someone typing) put in a cell, a formula's stored result included.
fn stored(cell: &Cell) -> Known<Value> {
    Ok(match cell.holds {
        Holds::Nothing => Value::Empty,
        Holds::Number => Value::Number(cell.raw.ok_or(Unknown)?),
        Holds::Words if carried(&cell.text) => Value::Text(cell.text.clone()),
        Holds::Truth => Value::Bool(cell.text == "TRUE"),
        Holds::Error => Value::Error(cell.text.clone()),
        Holds::Words | Holds::Unsaid => return Err(Unknown),
    })
}

// ---- What feeds what ----

/// The most steps finding what a change reaches takes, and the most working it out does: a
/// second or two at worst. Past the first no result is kept, past the second those worked out
/// by then are.
const REACH_LIMIT: usize = 50_000_000;
const WORK_LIMIT: usize = 20_000_000;
/// Steps noting down one reader takes, for the memory it stays in.
const NOTE: usize = 10;
/// The sheets of what stands between a cell and its readers, at a row of its own: a defined name
/// and a block of cells. Many formulas read one of many cells without a note for each pair.
const NAMES: usize = usize::MAX;
const BLOCKS: usize = usize::MAX - 1;

/// What a formula reads, going by its words, so also for one this module does not work out.
#[derive(Default)]
struct Reach {
    cells: Vec<Cells>,
    /// By number.
    names: Vec<u32>,
    /// Cells its words do not name: INDIRECT and the like.
    anywhere: bool,
    /// The time, or chance.
    clock: bool,
}

/// Functions that find cells by where they are or how they are written.
fn roams(function: &str) -> bool {
    matches!(function, "INDIRECT" | "OFFSET" | "ANCHORARRAY")
}

/// Whether something this module does not read ties a formula to cells it does not name. Another
/// workbook, an array's braces and a table's column do not (a table goes by its name).
fn ties(words: &str, after_table: bool) -> bool {
    match words.chars().next() {
        Some('[') => {
            let inside = words.trim_matches(['[', ']']);
            !after_table && !inside.contains(".xl") && !inside.bytes().all(|b| b.is_ascii_digit())
        }
        Some(c) => !(c.is_alphanumeric() || matches!(c, '$' | '{' | '}' | ';' | '@' | '_')),
        None => false,
    }
}

/// `names` numbers the defined names and tables. The home of what one stands for is [`NAMES`].
fn reach(book: &Book, home: usize, formula: &str, names: &HashMap<&str, u32>) -> Reach {
    let mut out = Reach::default();
    // Longer than Excel takes.
    if formula.len() > FORMULA_TEXT && formula.chars().count() > FORMULA_TEXT {
        out.anywhere = true;
        return out;
    }
    let defines = home == NAMES;
    let mut resized = false;
    let mut table = false;
    for (token, from, to) in tokens(formula) {
        let after_table = std::mem::take(&mut table);
        match token {
            Token::Area(sheet, area) => {
                let held = |c: Corner| c.row.is_none_or(|r| r.1) && c.col.is_none_or(|c| c.1);
                // In a definition a reference without `$` is counted from the cell using it.
                out.anywhere |= defines && !(held(area.from) && area.to.is_none_or(held));
                if defines && sheet.is_none() {
                    out.anywhere = true;
                } else if let Some(sheet) = sheet_at(book, home, sheet.as_deref()) {
                    out.cells.push(Cells {
                        sheet,
                        bounds: area.bounds(),
                    });
                }
            }
            Token::Name(name) | Token::Function(name)
                if names.contains_key(&name.to_lowercase()[..]) =>
            {
                out.names.push(names[&name.to_lowercase()[..]]);
                table = true;
            }
            Token::Function(name) => match name.as_str() {
                "SUMIF" | "AVERAGEIF" => resized = true,
                "NOW" | "TODAY" | "RAND" | "RANDBETWEEN" | "RANDARRAY" | "INFO" | "CELL" => {
                    out.clock = true
                }
                name => out.anywhere |= roams(name),
            },
            Token::Error(what) => out.anywhere |= what == "#",
            Token::Other => out.anywhere |= ties(&formula[from..to], after_table),
            _ => {}
        }
    }
    if resized {
        match (!defines).then(|| parse(book, home, formula)).flatten() {
            Some(node) => gather(&node, &mut out.cells),
            None => out.anywhere = true,
        }
    }
    out
}

/// Where to look for the blocks a cell is in: those of a few rows by each of their rows, tall ones
/// of a few columns by those, the rest by their sheet. Row totals and running totals come by the
/// ten thousand, and going through all of them for each cell would take minutes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Row(usize, u32),
    Column(usize, u32),
    Sheet(usize),
}

/// Who reads each cell and each block.
struct Readers<'a> {
    book: &'a Book,
    /// Each cell, name or block with one that reads it, in order.
    one: Vec<(At, At)>,
    blocks: Vec<Bounds>,
    lanes: HashMap<Lane, Vec<u32>>,
    anywhere: Vec<At>,
    clock: Vec<At>,
    /// Array formulas and data tables, by the corner their formula is in.
    spread: HashMap<At, Cells>,
}

impl<'a> Readers<'a> {
    fn new(book: &'a Book, formulas: &BTreeSet<At>) -> Option<Readers<'a>> {
        let names: HashMap<&str, u32> = book.names.keys().map(String::as_str).zip(0..).collect();
        let mut known: HashMap<(usize, Bounds), u32> = HashMap::new();
        let mut out = Readers {
            book,
            one: Vec::new(),
            blocks: Vec::new(),
            lanes: HashMap::new(),
            anywhere: Vec::new(),
            clock: Vec::new(),
            spread: HashMap::new(),
        };
        for (sheet, each) in book.every_sheet().enumerate() {
            for &bounds in &each.locked_ranges {
                let at = (sheet, bounds.0, bounds.1);
                out.spread.insert(at, Cells { sheet, bounds });
            }
        }
        let mut steps = 0;
        let mut filled = BTreeSet::new();
        for (at, cells) in &out.spread {
            for one in across(book.sheet(cells.sheet), cells.bounds) {
                steps += 5;
                if steps > REACH_LIMIT {
                    return None;
                }
                let one = one.map(|((r, c), _)| (cells.sheet, r, c));
                filled.extend(one.filter(|one| one != at));
            }
        }
        let defined = names
            .iter()
            .map(|(name, i)| ((NAMES, *i, 0), &book.names[*name][..]));
        let written = formulas.iter().filter_map(|&at| {
            let cell = &book.sheet(at.0).cells[&(at.1, at.2)];
            // Without one it is in a data table, or shares a formula the file does not have.
            let formula = if cell.formula { words(cell) } else { "" };
            (cell.formula || !filled.contains(&at)).then_some((at, formula))
        });
        for (at, formula) in defined.chain(written) {
            if formula.is_empty() {
                out.anywhere.push(at);
                continue;
            }
            let reach = reach(book, at.0, formula, &names);
            steps += NOTE * (reach.cells.len() + reach.names.len());
            if steps > REACH_LIMIT {
                return None;
            }
            for cells in &reach.cells {
                let (sheet, (r0, c0, r1, c1)) = (cells.sheet, cells.bounds);
                if cells.size() == (0, 0) {
                    out.one.push(((sheet, r0, c0), at));
                    continue;
                }
                let i = *known.entry((sheet, cells.bounds)).or_insert_with(|| {
                    let lanes: Vec<Lane> = match cells.size() {
                        (rows, _) if rows < 16 => (r0..=r1).map(|r| Lane::Row(sheet, r)).collect(),
                        (_, cols) if cols < 16 => {
                            (c0..=c1).map(|c| Lane::Column(sheet, c)).collect()
                        }
                        _ => vec![Lane::Sheet(sheet)],
                    };
                    let i = out.blocks.len() as u32;
                    steps += NOTE * lanes.len();
                    for lane in lanes {
                        out.lanes.entry(lane).or_default().push(i);
                    }
                    out.blocks.push(cells.bounds);
                    i
                });
                out.one.push(((BLOCKS, i, 0), at));
            }
            let names = reach.names.iter();
            out.one.extend(names.map(|&i| ((NAMES, i, 0), at)));
            if reach.anywhere {
                out.anywhere.push(at);
            }
            if reach.clock {
                out.clock.push(at);
            }
        }
        out.one.sort_unstable();
        Some(out)
    }

    /// `roots` and every formula they feed, straight or through others.
    fn fed(&self, roots: impl IntoIterator<Item = At>) -> Option<BTreeSet<At>> {
        let mut seen = BTreeSet::new();
        let mut next: Vec<At> = roots.into_iter().collect();
        // A block's readers are told once.
        let mut lanes = self.lanes.clone();
        let mut steps = 0;
        while let Some(at) = next.pop() {
            if !seen.insert(at) {
                continue;
            }
            let from = self.one.partition_point(|(read, _)| *read < at);
            let readers = self.one[from..].iter().take_while(|(read, _)| *read == at);
            next.extend(readers.map(|(_, reader)| reader));
            for lane in [
                Lane::Row(at.0, at.1),
                Lane::Column(at.0, at.2),
                Lane::Sheet(at.0),
            ] {
                let Some(blocks) = lanes.get_mut(&lane) else {
                    continue;
                };
                steps += blocks.len();
                if steps > REACH_LIMIT {
                    return None;
                }
                blocks.retain(|&i| {
                    let (r0, c0, r1, c1) = self.blocks[i as usize];
                    let inside = (r0..=r1).contains(&at.1) && (c0..=c1).contains(&at.2);
                    if inside {
                        next.push((BLOCKS, i, 0));
                    }
                    !inside
                });
            }
            if let Some(cells) = self.spread.get(&at) {
                for one in across(self.book.sheet(cells.sheet), cells.bounds) {
                    steps += 1;
                    next.extend(one.map(|((r, c), _)| (cells.sheet, r, c)));
                }
            }
        }
        Some(seen)
    }
}

/// How many notes of who reads what a book takes.
#[cfg(test)]
pub(super) fn notes(book: &Book) -> Option<usize> {
    let sheets = book.every_sheet().enumerate();
    let cells =
        sheets.flat_map(|(i, sheet)| sheet.cells.iter().map(move |(at, cell)| (i, at, cell)));
    let formulas = cells.filter(|(.., cell)| cell.formula || cell.locked);
    let formulas = formulas.map(|(i, (r, c), _)| (i, *r, *c)).collect();
    Some(Readers::new(book, &formulas)?.one.len())
}

fn words(cell: &Cell) -> &str {
    cell.input.strip_prefix('=').unwrap_or(&cell.input)
}

/// Works out the formulas the file has no result for and those they feed; with `touched`, also
/// every one these cells feed. Returns the cells whose result changed. One that cannot be worked
/// out is left without a result (`Holds::Unsaid`): what it had is not what Excel would say now.
pub(super) fn work_out(book: &mut Book, touched: Option<&BTreeSet<At>>) -> Vec<At> {
    if book.kind != Kind::Excel {
        return Vec::new();
    }
    let mut formulas = BTreeSet::new();
    let mut unsaid = Vec::new();
    for (i, sheet) in book.every_sheet().enumerate() {
        for (&(r, c), cell) in &sheet.cells {
            if cell.formula || cell.locked {
                formulas.insert((i, r, c));
                if cell.holds == Holds::Unsaid {
                    unsaid.push((i, r, c));
                }
            }
        }
    }
    let mut changed = Vec::new();
    if !formulas.is_empty() && (touched.is_some() || !unsaid.is_empty()) {
        let results = again(book, &formulas, &unsaid, touched);
        // Only looked at, a file that cannot be worked out stays as it is.
        let results = match results {
            Ok(results) => results,
            Err(_) if touched.is_none() => Vec::new(),
            Err(lost) => lost.into_iter().map(|at| (at, None)).collect(),
        };
        for (at, value) in results {
            if settle(book, at, value) {
                changed.push(at);
            }
        }
    }
    for (i, r, c) in unsaid.iter().chain(&changed) {
        if let Some(cell) = book.sheet_mut(*i).cells.get_mut(&(*r, *c)) {
            if cell.holds == Holds::Unsaid && cell.formula {
                cell.text.clone_from(&cell.input);
            }
        }
    }
    changed
}

/// Puts a result in its cell, or takes away the one there. Whether that changed it.
fn settle(book: &mut Book, (i, r, c): At, value: Option<Value>) -> bool {
    let cell = &book.sheet(i).cells[&(r, c)];
    // A formula that points at an empty cell says 0.
    let value = match value {
        Some(Value::Empty) => Some(Value::Number(0.0)),
        Some(Value::Text(text)) if !carried(&text) => None,
        value => value,
    };
    if stored(cell).ok() == value && (cell.holds != Holds::Words || value.is_some()) {
        return false;
    }
    let (holds, text, raw) = match value {
        None | Some(Value::Empty) => (Holds::Unsaid, String::new(), None),
        Some(Value::Number(n)) => (Holds::Number, book.shown(n, cell.style), Some(n)),
        Some(Value::Bool(b)) => {
            let text = if b { "TRUE" } else { "FALSE" };
            (Holds::Truth, text.to_owned(), None)
        }
        Some(Value::Error(text)) => (Holds::Error, text, None),
        Some(Value::Text(text)) => (Holds::Words, text, None),
    };
    if let Some(cell) = book.sheet_mut(i).cells.get_mut(&(r, c)) {
        (cell.holds, cell.text, cell.raw, cell.number) = (holds, text, raw, raw.is_some());
    }
    true
}

/// What each formula that may say something else now comes to. When it takes too long to find
/// those, or a sheet was not read whole, all that may.
fn again(
    book: &Book,
    formulas: &BTreeSet<At>,
    unsaid: &[At],
    touched: Option<&BTreeSet<At>>,
) -> Result<Vec<(At, Option<Value>)>, BTreeSet<At>> {
    let everything = || formulas.clone();
    let readers = Readers::new(book, formulas).ok_or_else(everything)?;
    let anywhere = readers.anywhere.iter().filter(|_| touched.is_some());
    let roots = unsaid
        .iter()
        .chain(anywhere)
        .chain(touched.into_iter().flatten());
    let mut stale = readers.fed(roots.copied()).ok_or_else(everything)?;
    stale.retain(|at| formulas.contains(at));
    // A total over half a sheet is no total.
    if book.every_sheet().any(|sheet| sheet.cut) {
        return Err(stale);
    }
    let clock = readers.clock.iter().copied();
    let aged = readers.fed(clock).ok_or_else(everything)?;
    let mut left: HashMap<(usize, u32), usize> = HashMap::new();
    for &(sheet, _, c) in &stale {
        *left.entry((sheet, c)).or_default() += 1;
    }
    let by_column: BTreeSet<At> = stale.iter().map(|&(sheet, r, c)| (sheet, c, r)).collect();
    // Results count against the text a book may hold as what they take the place of did.
    let mut letters = 0;
    for (i, sheet) in book.every_sheet().enumerate() {
        for (&(r, c), cell) in &sheet.cells {
            let old = stale.contains(&(i, r, c));
            letters += cell.input.len() + if old { 0 } else { cell.text.len() };
        }
    }
    let mut work = Work {
        book,
        stale: &stale,
        done: HashMap::new(),
        left,
        columns: Default::default(),
        texts: Default::default(),
        picks: Default::default(),
        held: Default::default(),
        aged: &aged,
        spent: std::cell::Cell::new(0),
    };
    // Each formula after the ones it reads, without recursion: a running balance is a chain as
    // long as its column.
    let mut open: BTreeSet<At> = BTreeSet::new();
    // Blocks whose formulas are done, or are what waits for this one, round a circle.
    let mut looked: HashSet<(usize, Bounds)> = HashSet::new();
    // Column by column, so that what goes over a column finds it done.
    'all: for &(sheet, c, r) in &by_column {
        let mut stack = vec![((sheet, r, c), None::<(Option<Node>, Vec<Cells>)>)];
        while let Some((at, waits)) = stack.pop() {
            // Those done by now read nothing that is not, so they stay.
            if work.over() {
                break 'all;
            }
            if work.done.contains_key(&at) {
                continue;
            }
            if let Some((node, mut areas)) = waits {
                // One block after another: the formulas of the next may read this one.
                if let Some(Cells { sheet, bounds }) = areas.pop() {
                    stack.push((at, Some((node, areas))));
                    if !looked.insert((sheet, bounds)) {
                        continue;
                    }
                    let (r0, c0, r1, c1) = bounds;
                    let mut found = |one: At| {
                        if !work.done.contains_key(&one) && !open.contains(&one) {
                            stack.push((one, None));
                            let _ = work.spend(8);
                        }
                        work.spend(1).is_ok()
                    };
                    // By whichever is fewer, so that only the block's own are looked at.
                    if r1 - r0 < c1 - c0 {
                        (r0..=r1).all(|r| {
                            let here = stale.range((sheet, r, c0)..=(sheet, r, c1));
                            work.spend(1).is_ok() && here.copied().all(&mut found)
                        });
                    } else {
                        (c0..=c1).all(|c| {
                            let left = work.left.get(&(sheet, c)).is_some_and(|left| *left > 0);
                            let here = by_column.range((sheet, c, r0)..=(sheet, c, r1));
                            let mut here = here.map(|&(sheet, c, r)| (sheet, r, c));
                            work.spend(1).is_ok() && (!left || here.all(&mut found))
                        });
                    }
                    continue;
                }
                let value = node.and_then(|node| work.eval(&node).ok());
                if work.over() {
                    break 'all;
                }
                let length = match &value {
                    Some(Value::Text(text)) => text.len(),
                    _ => 0,
                };
                let fits = letters + length <= book.most_text;
                letters += if fits { length } else { 0 };
                work.done.insert(at, value.filter(|_| fits));
                if let Some(left) = work.left.get_mut(&(at.0, at.2)) {
                    *left -= 1;
                }
                continue;
            }
            if !open.insert(at) {
                continue;
            }
            let cell = &book.sheet(at.0).cells[&(at.1, at.2)];
            // Precision as displayed changes every number on its way.
            let node = (!cell.locked && !book.as_shown)
                .then(|| parse(book, at.0, words(cell)))
                .flatten();
            let mut areas = Vec::new();
            if let Some(node) = &node {
                gather(node, &mut areas);
            }
            stack.push((at, Some((node, areas))));
            let _ = work.spend(1 + cell.input.len() / 16);
        }
    }
    let mut done = work.done;
    Ok(stale
        .iter()
        .map(|at| (*at, done.remove(at).flatten()))
        .collect())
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
