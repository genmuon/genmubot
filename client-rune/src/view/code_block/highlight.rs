//! Zero-dependency lexical syntax highlighter for fenced code blocks.
use rune::{Color, text::Span};
use rune_kit::Kit;

/// Maximum source size highlighted synchronously on the UI thread.
const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LangProfile {
    Rust,
    JsTs,
    Json,
    Python,
    Go,
    Shell,
    Sql,
    Toml,
    Yaml,
    Html,
    Css,
    CLike,
    Swift,
}

#[derive(Clone, Copy)]
struct SyntaxPalette {
    comment: Color,
    string: Color,
    number: Color,
    keyword: Color,
    type_or_key: Color,
}

impl SyntaxPalette {
    fn for_kit(k: &Kit) -> Self {
        if k.dark {
            Self {
                comment: k.c.text_muted,
                string: Color::srgb_u8(134, 216, 152),
                number: Color::srgb_u8(245, 181, 107),
                keyword: Color::srgb_u8(199, 146, 234),
                type_or_key: Color::srgb_u8(122, 184, 255),
            }
        } else {
            Self {
                comment: k.c.text_muted,
                string: Color::srgb_u8(22, 121, 51),
                number: Color::srgb_u8(179, 80, 0),
                keyword: Color::srgb_u8(124, 58, 214),
                type_or_key: Color::srgb_u8(9, 102, 209),
            }
        }
    }
}

pub(super) fn detect_language(raw: &str) -> Option<LangProfile> {
    let token = raw
        .trim()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | ':'))
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    Some(match token.as_str() {
        "rust" | "rs" => LangProfile::Rust,
        "js" | "javascript" | "mjs" | "cjs" | "ts" | "typescript" | "tsx" | "jsx" => {
            LangProfile::JsTs
        }
        "json" | "jsonc" | "jsonl" => LangProfile::Json,
        "py" | "python" | "python3" => LangProfile::Python,
        "go" | "golang" => LangProfile::Go,
        "sh" | "bash" | "zsh" | "shell" => LangProfile::Shell,
        "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => LangProfile::Sql,
        "toml" | "ini" => LangProfile::Toml,
        "yaml" | "yml" => LangProfile::Yaml,
        "html" | "htm" | "xml" | "svg" => LangProfile::Html,
        "css" | "scss" | "less" => LangProfile::Css,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "c++" | "java" => LangProfile::CLike,
        "swift" => LangProfile::Swift,
        _ => return None,
    })
}

#[inline]
fn push_span(out: &mut Vec<Span>, source: &str, start: usize, end: usize, color: Color) {
    if start < end
        && end <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(end)
    {
        out.push(Span::new(start, end).color(color));
    }
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8, multiline: bool) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if !multiline && b == b'\n' {
            return i;
        }
        if b == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_triple_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 3;
    while i + 2 < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote && bytes[i + 1] == quote && bytes[i + 2] == quote {
            return i + 3;
        }
        i += 1;
    }
    bytes.len()
}

fn try_scan_rust_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if bytes.get(i) == Some(&b'b') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

fn scan_rust_quote_or_lifetime(bytes: &[u8], start: usize) -> (usize, bool) {
    // Returns (end, is_char_literal). Lifetimes like `'a` or `'static` are not char literals.
    let next = match bytes.get(start + 1) {
        Some(&b) => b,
        None => return (start + 1, false),
    };
    if next == b'\\' {
        let end = scan_quoted(bytes, start, b'\'', false);
        return (end, true);
    }
    if is_ident_start(next) {
        let mut i = start + 2;
        while i < bytes.len() && is_ident_continue(bytes[i]) {
            i += 1;
        }
        if i == start + 2 && bytes.get(i) == Some(&b'\'') {
            return (i + 1, true);
        }
        return (i, false);
    }
    if let Some(ch) = std::str::from_utf8(&bytes[start + 1..])
        .ok()
        .and_then(|s| s.chars().next())
    {
        let after = start + 1 + ch.len_utf8();
        if bytes.get(after) == Some(&b'\'') {
            return (after + 1, true);
        }
    }
    (start + 1, false)
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes[i] == b'0'
        && let Some(&prefix) = bytes.get(i + 1)
        && matches!(prefix, b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
    {
        i += 2;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
            i += 1;
        }
        return i;
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()) {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut exp = i + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            i = exp + 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
    }
    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    i
}

fn classify_word(profile: LangProfile, word: &str, pal: &SyntaxPalette) -> Option<Color> {
    if matches!(
        word,
        "true" | "false" | "null" | "nil" | "None" | "True" | "False" | "NaN" | "Infinity"
    ) {
        return Some(pal.number);
    }
    if profile == LangProfile::Sql {
        let upper = word.to_ascii_uppercase();
        return match upper.as_str() {
            "TRUE" | "FALSE" | "NULL" => Some(pal.number),
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TEXT" | "VARCHAR" | "CHAR" | "BOOLEAN"
            | "BOOL" | "FLOAT" | "DOUBLE" | "REAL" | "NUMERIC" | "DECIMAL" | "DATE"
            | "TIMESTAMP" | "TIMESTAMPTZ" | "JSON" | "JSONB" | "UUID" | "BLOB" | "SERIAL" => {
                Some(pal.type_or_key)
            }
            "SELECT" | "FROM" | "WHERE" | "JOIN" | "LEFT" | "RIGHT" | "INNER" | "OUTER"
            | "CROSS" | "ON" | "AS" | "AND" | "OR" | "NOT" | "IN" | "IS" | "EXISTS" | "INSERT"
            | "INTO" | "VALUES" | "UPDATE" | "SET" | "DELETE" | "CREATE" | "ALTER" | "DROP"
            | "TABLE" | "INDEX" | "VIEW" | "TRIGGER" | "PRIMARY" | "FOREIGN" | "KEY"
            | "REFERENCES" | "UNIQUE" | "DEFAULT" | "CHECK" | "CONSTRAINT" | "GROUP" | "BY"
            | "ORDER" | "HAVING" | "LIMIT" | "OFFSET" | "UNION" | "ALL" | "DISTINCT" | "CASE"
            | "WHEN" | "THEN" | "ELSE" | "END" | "WITH" | "RECURSIVE" | "RETURNING" | "ASC"
            | "DESC" | "BEGIN" | "COMMIT" | "ROLLBACK" | "TRANSACTION" | "COALESCE" | "LIKE"
            | "ILIKE" | "BETWEEN" => Some(pal.keyword),
            _ => None,
        };
    }

    let is_kw = match profile {
        LangProfile::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        LangProfile::JsTs => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "keyof"
                | "let"
                | "new"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "satisfies"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        LangProfile::Python => matches!(
            word,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "match"
                | "case"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "self"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        LangProfile::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "type"
                | "var"
        ),
        LangProfile::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "while"
                | "until"
                | "function"
                | "return"
                | "exit"
                | "local"
                | "export"
                | "readonly"
                | "set"
                | "unset"
                | "shift"
        ),
        LangProfile::CLike => matches!(
            word,
            "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "explicit"
                | "extern"
                | "final"
                | "finally"
                | "for"
                | "goto"
                | "if"
                | "implements"
                | "import"
                | "inline"
                | "interface"
                | "namespace"
                | "new"
                | "noexcept"
                | "nullptr"
                | "operator"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sizeof"
                | "static"
                | "struct"
                | "super"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "throws"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "using"
                | "virtual"
                | "volatile"
                | "while"
        ),
        LangProfile::Swift => matches!(
            word,
            "actor"
                | "as"
                | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "continue"
                | "default"
                | "defer"
                | "do"
                | "else"
                | "enum"
                | "extension"
                | "fallthrough"
                | "fileprivate"
                | "for"
                | "func"
                | "guard"
                | "if"
                | "import"
                | "in"
                | "init"
                | "inout"
                | "internal"
                | "is"
                | "let"
                | "open"
                | "operator"
                | "override"
                | "private"
                | "protocol"
                | "public"
                | "repeat"
                | "rethrows"
                | "return"
                | "self"
                | "some"
                | "static"
                | "struct"
                | "subscript"
                | "super"
                | "switch"
                | "throw"
                | "throws"
                | "try"
                | "typealias"
                | "var"
                | "where"
                | "while"
        ),
        LangProfile::Css => {
            matches!(
                word,
                "important" | "media" | "keyframes" | "import" | "supports"
            )
        }
        LangProfile::Json
        | LangProfile::Toml
        | LangProfile::Yaml
        | LangProfile::Html
        | LangProfile::Sql => false,
    };
    if is_kw {
        return Some(pal.keyword);
    }

    let is_builtin_type = match profile {
        LangProfile::Rust => matches!(
            word,
            "Self"
                | "bool"
                | "char"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Some"
                | "Ok"
                | "Err"
                | "Box"
                | "Arc"
                | "Rc"
        ),
        LangProfile::JsTs => matches!(
            word,
            "any"
                | "boolean"
                | "never"
                | "number"
                | "object"
                | "string"
                | "symbol"
                | "undefined"
                | "unknown"
                | "bigint"
                | "Promise"
                | "Record"
                | "Partial"
                | "Array"
                | "Map"
                | "Set"
        ),
        LangProfile::Go => matches!(
            word,
            "any"
                | "bool"
                | "byte"
                | "comparable"
                | "complex64"
                | "complex128"
                | "error"
                | "float32"
                | "float64"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "rune"
                | "string"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
        ),
        LangProfile::Python => matches!(
            word,
            "int"
                | "str"
                | "float"
                | "bool"
                | "list"
                | "dict"
                | "set"
                | "tuple"
                | "bytes"
                | "Optional"
                | "Any"
                | "Union"
                | "Callable"
        ),
        LangProfile::CLike => matches!(
            word,
            "bool"
                | "boolean"
                | "byte"
                | "char"
                | "double"
                | "float"
                | "int"
                | "long"
                | "short"
                | "signed"
                | "size_t"
                | "int32_t"
                | "int64_t"
                | "uint8_t"
                | "uint32_t"
                | "uint64_t"
                | "unsigned"
                | "void"
                | "wchar_t"
                | "String"
                | "Object"
        ),
        LangProfile::Swift => matches!(
            word,
            "Any"
                | "AnyObject"
                | "Bool"
                | "Character"
                | "Data"
                | "Double"
                | "Float"
                | "Int"
                | "Int64"
                | "Optional"
                | "Result"
                | "Self"
                | "String"
                | "UInt"
                | "Void"
        ),
        _ => false,
    };
    if is_builtin_type {
        return Some(pal.type_or_key);
    }

    // PascalCase type identifiers in statically/structurally typed code languages.
    if matches!(
        profile,
        LangProfile::Rust
            | LangProfile::JsTs
            | LangProfile::Go
            | LangProfile::Python
            | LangProfile::CLike
            | LangProfile::Swift
    ) && word.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && word.bytes().any(|b| b.is_ascii_lowercase())
    {
        return Some(pal.type_or_key);
    }

    None
}

fn highlight_html(source: &str, pal: &SyntaxPalette) -> Vec<Span> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            let end = source[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |rel| i + 4 + rel + 3);
            push_span(&mut out, source, i, end, pal.comment);
            i = end;
            continue;
        }
        if bytes[i] == b'<'
            && bytes
                .get(i + 1)
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!'))
        {
            let mut j = i + 1;
            if matches!(bytes.get(j), Some(b'/' | b'!')) {
                j += 1;
            }
            let tag_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b':' | b'_'))
            {
                j += 1;
            }
            if j > tag_start {
                push_span(&mut out, source, i, j, pal.keyword);
            }
            i = j;
            while i < bytes.len() && bytes[i] != b'>' {
                if matches!(bytes[i], b'"' | b'\'') {
                    let end = scan_quoted(bytes, i, bytes[i], true);
                    push_span(&mut out, source, i, end, pal.string);
                    i = end;
                } else if is_ident_start(bytes[i]) {
                    let attr_start = i;
                    while i < bytes.len()
                        && (is_ident_continue(bytes[i]) || matches!(bytes[i], b'-' | b':'))
                    {
                        i += 1;
                    }
                    push_span(&mut out, source, attr_start, i, pal.type_or_key);
                } else if bytes[i] < 0x80 {
                    i += 1;
                } else if let Some(ch) = source[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            if i < bytes.len() && bytes[i] == b'>' {
                push_span(&mut out, source, i, i + 1, pal.keyword);
                i += 1;
            }
            continue;
        }
        if bytes[i] < 0x80 {
            i += 1;
        } else if let Some(ch) = source[i..].chars().next() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// A patch's added and removed lines whole, its file and place lines quiet.
fn highlight_diff(source: &str, k: &Kit) -> Vec<Span> {
    let (mut out, mut at, mut in_hunk) = (Vec::new(), 0, false);
    for line in source.split_inclusive('\n') {
        let end = at + line.trim_end().len();
        let ink = if line.starts_with("diff --git ")
            || line.starts_with("diff ")
            || line.starts_with("Index: ")
        {
            in_hunk = false;
            Some(k.c.text_muted)
        } else if line.starts_with("@@ ") {
            in_hunk = true;
            Some(k.c.text_muted)
        } else if !in_hunk
            && (line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("---\t")
                || line.starts_with("+++\t")
                || line.starts_with("index "))
        {
            Some(k.c.text_muted)
        } else if line.starts_with('+') {
            Some(k.c.success.fg)
        } else if line.starts_with('-') {
            Some(crate::theme::danger(k))
        } else {
            None
        };
        if let Some(ink) = ink {
            push_span(&mut out, source, at, end, ink);
        }
        at += line.len();
    }
    out
}

pub(super) fn highlight_spans(language: &str, source: &str, k: &Kit) -> Vec<Span> {
    if source.is_empty() || source.len() > MAX_HIGHLIGHT_BYTES {
        return Vec::new();
    }
    if matches!(language.to_ascii_lowercase().as_str(), "diff" | "patch") {
        return highlight_diff(source, k);
    }
    let Some(profile) = detect_language(language) else {
        return Vec::new();
    };
    let pal = SyntaxPalette::for_kit(k);
    if profile == LangProfile::Html {
        return highlight_html(source, &pal);
    }

    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;

    let has_slash_comments = matches!(
        profile,
        LangProfile::Rust
            | LangProfile::JsTs
            | LangProfile::Json
            | LangProfile::Go
            | LangProfile::Css
            | LangProfile::CLike
            | LangProfile::Swift
    );
    let has_hash_comments = matches!(
        profile,
        LangProfile::Python | LangProfile::Shell | LangProfile::Toml | LangProfile::Yaml
    );

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Comments
        if has_slash_comments && b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = source[i..].find('\n').map_or(bytes.len(), |rel| i + rel);
            push_span(&mut out, source, i, end, pal.comment);
            i = end;
            continue;
        }
        if (has_slash_comments || profile == LangProfile::Sql)
            && b == b'/'
            && bytes.get(i + 1) == Some(&b'*')
        {
            let end = source[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            push_span(&mut out, source, i, end, pal.comment);
            i = end;
            line_start = false;
            continue;
        }
        if profile == LangProfile::Sql && b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            let end = source[i..].find('\n').map_or(bytes.len(), |rel| i + rel);
            push_span(&mut out, source, i, end, pal.comment);
            i = end;
            continue;
        }
        if has_hash_comments && b == b'#' {
            let end = source[i..].find('\n').map_or(bytes.len(), |rel| i + rel);
            push_span(&mut out, source, i, end, pal.comment);
            i = end;
            continue;
        }

        // TOML section headers `[section]`
        if profile == LangProfile::Toml && line_start && b == b'[' {
            let end = source[i..].find([']', '\n']).map_or(bytes.len(), |rel| {
                let pos = i + rel;
                if bytes.get(pos) == Some(&b']') {
                    pos + 1
                } else {
                    pos
                }
            });
            push_span(&mut out, source, i, end, pal.keyword);
            i = end;
            line_start = false;
            continue;
        }

        //YAML / TOML bare keys at start of line (`key:` or `key =`)
        if matches!(profile, LangProfile::Yaml | LangProfile::Toml)
            && line_start
            && (b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            let mut j = i;
            if profile == LangProfile::Yaml && b == b'-' && bytes.get(i + 1) == Some(&b' ') {
                j += 2;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
            }
            let key_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'-' | b'.'))
            {
                j += 1;
            }
            if j > key_start {
                let mut k_pos = j;
                while k_pos < bytes.len() && matches!(bytes[k_pos], b' ' | b'\t') {
                    k_pos += 1;
                }
                let expected = if profile == LangProfile::Yaml {
                    b':'
                } else {
                    b'='
                };
                if bytes.get(k_pos) == Some(&expected) {
                    push_span(&mut out, source, key_start, j, pal.type_or_key);
                    i = k_pos + 1;
                    line_start = false;
                    continue;
                }
            }
        }

        line_start = false;

        // Decorators / attributes / CSS at-rules (`@decorator`, `#[derive(...)]`, `$VAR`)
        if matches!(
            profile,
            LangProfile::Python
                | LangProfile::JsTs
                | LangProfile::Swift
                | LangProfile::CLike
                | LangProfile::Css
        ) && b == b'@'
            && bytes.get(i + 1).is_some_and(|c| is_ident_start(*c))
        {
            let mut j = i + 2;
            while j < bytes.len() && (is_ident_continue(bytes[j]) || bytes[j] == b'-') {
                j += 1;
            }
            push_span(&mut out, source, i, j, pal.keyword);
            i = j;
            continue;
        }
        if profile == LangProfile::Shell && b == b'$' {
            let mut j = i + 1;
            if bytes.get(j) == Some(&b'{') {
                j += 1;
                while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'\n' {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'}') {
                    j += 1;
                }
            } else {
                while j < bytes.len()
                    && (is_ident_continue(bytes[j])
                        || matches!(bytes[j], b'?' | b'!' | b'@' | b'*' | b'#'))
                {
                    j += 1;
                }
            }
            if j > i + 1 {
                push_span(&mut out, source, i, j, pal.type_or_key);
                i = j;
                continue;
            }
        }

        // Rust raw strings `r#"..."#` / `br#"..."#`
        if profile == LangProfile::Rust
            && matches!(b, b'r' | b'b')
            && let Some(end) = try_scan_rust_raw_string(bytes, i)
        {
            push_span(&mut out, source, i, end, pal.string);
            i = end;
            continue;
        }

        // Python string prefixes `f"..."`, `r"..."`, `b"..."`
        if profile == LangProfile::Python
            && matches!(b, b'f' | b'F' | b'r' | b'R' | b'b' | b'B')
            && matches!(bytes.get(i + 1), Some(b'"' | b'\''))
        {
            let q = bytes[i + 1];
            let end = if bytes.get(i + 2) == Some(&q) && bytes.get(i + 3) == Some(&q) {
                scan_triple_quoted(bytes, i + 1, q)
            } else {
                scan_quoted(bytes, i + 1, q, false)
            };
            push_span(&mut out, source, i, end, pal.string);
            i = end;
            continue;
        }

        // Strings & char literals
        if b == b'"' {
            let end = if matches!(
                profile,
                LangProfile::Python | LangProfile::Toml | LangProfile::Swift
            ) && bytes.get(i + 1) == Some(&b'"')
                && bytes.get(i + 2) == Some(&b'"')
            {
                scan_triple_quoted(bytes, i, b'"')
            } else {
                scan_quoted(bytes, i, b'"', profile == LangProfile::Rust)
            };
            // In JSON, `"key":` gets key coloring instead of string coloring.
            let mut color = pal.string;
            if profile == LangProfile::Json {
                let mut k_pos = end;
                while k_pos < bytes.len() && bytes[k_pos].is_ascii_whitespace() {
                    k_pos += 1;
                }
                if bytes.get(k_pos) == Some(&b':') {
                    color = pal.type_or_key;
                }
            }
            push_span(&mut out, source, i, end, color);
            i = end;
            continue;
        }
        if b == b'\'' {
            if profile == LangProfile::Rust {
                let (end, is_char) = scan_rust_quote_or_lifetime(bytes, i);
                if end > i + 1 {
                    push_span(
                        &mut out,
                        source,
                        i,
                        end,
                        if is_char { pal.string } else { pal.type_or_key },
                    );
                }
                i = end;
                continue;
            }
            if profile != LangProfile::Json {
                let end = if matches!(profile, LangProfile::Python | LangProfile::Toml)
                    && bytes.get(i + 1) == Some(&b'\'')
                    && bytes.get(i + 2) == Some(&b'\'')
                {
                    scan_triple_quoted(bytes, i, b'\'')
                } else {
                    scan_quoted(bytes, i, b'\'', profile == LangProfile::Sql)
                };
                push_span(&mut out, source, i, end, pal.string);
                i = end;
                continue;
            }
        }
        if b == b'`'
            && matches!(
                profile,
                LangProfile::JsTs | LangProfile::Go | LangProfile::Sql | LangProfile::Shell
            )
        {
            let end = scan_quoted(bytes, i, b'`', true);
            push_span(&mut out, source, i, end, pal.string);
            i = end;
            continue;
        }

        // Numbers
        if b.is_ascii_digit()
            || (b == b'-'
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                && (i == 0 || !is_ident_continue(bytes[i - 1])))
        {
            let num_start = i;
            let digits_start = if b == b'-' { i + 1 } else { i };
            let end = scan_number(bytes, digits_start);
            push_span(&mut out, source, num_start, end, pal.number);
            i = end;
            continue;
        }

        // CSS property names (`color:` / `border-radius:`) and hex colors (`#ff00aa`)
        if profile == LangProfile::Css {
            if b == b'#' && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit) {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                    j += 1;
                }
                push_span(&mut out, source, i, j, pal.number);
                i = j;
                continue;
            }
            if is_ident_start(b) || b == b'-' {
                let mut j = i + 1;
                while j < bytes.len() && (is_ident_continue(bytes[j]) || bytes[j] == b'-') {
                    j += 1;
                }
                let word = &source[i..j];
                let mut k_pos = j;
                while k_pos < bytes.len() && matches!(bytes[k_pos], b' ' | b'\t') {
                    k_pos += 1;
                }
                if bytes.get(k_pos) == Some(&b':') {
                    push_span(&mut out, source, i, j, pal.type_or_key);
                } else if let Some(color) = classify_word(profile, word, &pal) {
                    push_span(&mut out, source, i, j, color);
                }
                i = j;
                continue;
            }
        }

        // Identifiers / keywords / types
        if is_ident_start(b) {
            let mut j = i + 1;
            while j < bytes.len() && is_ident_continue(bytes[j]) {
                j += 1;
            }
            // Rust macros `println!` / `vec!`
            if profile == LangProfile::Rust && bytes.get(j) == Some(&b'!') {
                push_span(&mut out, source, i, j + 1, pal.type_or_key);
                i = j + 1;
                continue;
            }
            let word = &source[i..j];
            if let Some(color) = classify_word(profile, word, &pal) {
                push_span(&mut out, source, i, j, color);
            }
            i = j;
            continue;
        }

        if b < 0x80 {
            i += 1;
        } else if let Some(ch) = source[i..].chars().next() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}
