//! What a file looks like in the Space: a sheet in its format's colour with a white sign on
//! it, a folder in amber. An icon draws in one colour, so each mark is two icons, one over the
//! other. The shapes are drawn here; none is a vendor's logo.

use super::*;

/// How one item is drawn. `Copy`, so a row being dragged can carry it.
#[derive(Clone, Copy)]
pub struct Mark {
    /// The colour of the sheet, or `None` for a plain icon in the row's weak text colour.
    ink: Option<&'static str>,
    body: &'static rune::Icon,
    sign: Option<&'static rune::Icon>,
}

impl Mark {
    /// The mark `size` points square.
    pub(crate) fn el(self, size: f32, k: &Kit) -> El {
        let Some(ink) = self.ink else {
            return rune::icon(self.body, size)
                .color(k.c.text_weak)
                .a11y_hidden();
        };
        let ink = crate::theme::parse(ink).unwrap_or(k.c.text_weak);
        let mut mark = el()
            .size(size, size)
            .child(rune::icon(self.body, size).color(ink).absolute(0.0, 0.0));
        if let Some(sign) = self.sign {
            mark = mark.child(
                rune::icon(sign, size)
                    .color(rune::Color::WHITE)
                    .absolute(0.0, 0.0),
            );
        }
        mark.a11y_hidden()
    }

    /// Whether it carries its own colour, so nothing behind it has to set it off.
    pub(crate) fn coloured(self) -> bool {
        self.ink.is_some()
    }
}

const RED: &str = "#E5484D";
const BLUE: &str = "#3B82F6";
const GREEN: &str = "#21A366";
const ORANGE: &str = "#F97316";
const TEAL: &str = "#0FB5AE";
const PURPLE: &str = "#A855F7";
const PINK: &str = "#EC4899";
const BROWN: &str = "#B7791F";
const INDIGO: &str = "#6366F1";
const SLATE: &str = "#64748B";
const GREY: &str = "#94A3B8";
const AMBER: &str = "#F5A524";

/// The mark for an item of `kind` (the server's word) called `name`. The server only tells
/// folders, documents, tables, PDFs and pictures apart, so the rest goes by the name's ending.
pub fn mark(kind: &str, name: &str) -> Mark {
    let sheet = |ink, sign| Mark {
        ink: Some(ink),
        body: &SHEET,
        sign: Some(sign),
    };
    match kind {
        "folder" => {
            return Mark {
                ink: Some(AMBER),
                body: &FOLDER,
                sign: None,
            };
        }
        "trash" => {
            return Mark {
                ink: None,
                body: &icons::TRASH_2,
                sign: None,
            };
        }
        "recent" => {
            return Mark {
                ink: None,
                body: &icons::CLOCK,
                sign: None,
            };
        }
        "page" => return sheet(INDIGO, &LINES),
        "table" => return sheet(INDIGO, &GRID),
        _ => {}
    }
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_ascii_lowercase())
        .unwrap_or_default();
    match ending.as_str() {
        "pdf" => sheet(RED, &PDF),
        "doc" | "docx" | "rtf" | "odt" | "pages" | "wps" => sheet(BLUE, &W),
        "xls" | "xlsx" | "csv" | "tsv" | "ods" | "numbers" | "et" => sheet(GREEN, &X),
        "ppt" | "pptx" | "odp" | "key" | "dps" => sheet(ORANGE, &P),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "tif" | "tiff" | "svg" => {
            sheet(TEAL, &PICTURE)
        }
        "mp3" | "wav" | "m4a" | "ogg" | "flac" | "aac" => sheet(PURPLE, &NOTE),
        "mp4" | "webm" | "mov" | "mkv" | "avi" => sheet(PINK, &PLAY),
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" => sheet(BROWN, &ZIP),
        "txt" | "md" | "markdown" | "log" => sheet(SLATE, &LINES),
        "json" | "jsonl" | "yaml" | "yml" | "toml" | "ini" | "xml" | "htm" | "html" | "css"
        | "js" | "jsx" | "ts" | "tsx" | "py" | "rs" | "go" | "java" | "c" | "h" | "cpp" | "sh"
        | "sql" => sheet(SLATE, &CODE),
        _ if kind == "image" => sheet(TEAL, &PICTURE),
        _ => Mark {
            ink: Some(GREY),
            body: &SHEET,
            sign: None,
        },
    }
}

const fn drawn(name: &'static str, body: &'static str) -> rune::Icon {
    rune::Icon {
        name,
        view: 24.0,
        body,
    }
}

/// A sheet of paper, its folded corner paler.
static SHEET: rune::Icon = drawn(
    "space-sheet",
    r#"<path fill="currentColor" fill-rule="evenodd" d="M6.2 1.5H14.6L20.5 7.4V19.8A2.7 2.7 0 0 1 17.8 22.5H6.2A2.7 2.7 0 0 1 3.5 19.8V4.2A2.7 2.7 0 0 1 6.2 1.5ZM14.6 1.5V5.6A1.8 1.8 0 0 0 16.4 7.4H20.5Z"/><path fill="currentColor" fill-opacity="0.55" d="M14.6 1.5V5.6A1.8 1.8 0 0 0 16.4 7.4H20.5Z"/>"#,
);

/// A folder, its back and tab paler than its front.
static FOLDER: rune::Icon = drawn(
    "space-folder",
    r#"<path fill="currentColor" fill-opacity="0.6" d="M2.5 6.4A2.6 2.6 0 0 1 5.1 3.8H9.1A2.2 2.2 0 0 1 10.7 4.5L12.1 6H18.9A2.6 2.6 0 0 1 21.5 8.6V12H2.5Z"/><rect fill="currentColor" x="2.5" y="8.6" width="19" height="11.6" rx="2.6"/>"#,
);

static LINES: rune::Icon = drawn(
    "space-sign-lines",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" d="M7.6 11.4H16.4M7.6 14.9H16.4M7.6 18.4H13"/>"#,
);

static GRID: rune::Icon = drawn(
    "space-sign-grid",
    r#"<rect fill="none" stroke="currentColor" stroke-width="1.5" x="7" y="10.8" width="10" height="8" rx="1.3"/><path fill="none" stroke="currentColor" stroke-width="1.5" d="M7 14.8H17M12 10.8V18.8"/>"#,
);

static PDF: rune::Icon = drawn(
    "space-sign-pdf",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" d="M5.7 18.6V12.4H7.4A1.8 1.8 0 0 1 7.4 16H5.7M10.4 12.4V18.6H11.3A3.1 3.1 0 0 0 11.3 12.4ZM16 18.6V12.4H18.7M16 15.6H18.1"/>"#,
);

static W: rune::Icon = drawn(
    "space-sign-w",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" d="M6.9 11.4L9.3 18.6L12 12.9L14.7 18.6L17.1 11.4"/>"#,
);

static X: rune::Icon = drawn(
    "space-sign-x",
    r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" d="M8.4 11.4L15.6 18.6M15.6 11.4L8.4 18.6"/>"#,
);

static P: rune::Icon = drawn(
    "space-sign-p",
    r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M9.2 18.8V11.3H12.6A2.6 2.6 0 0 1 12.6 16.5H9.2"/>"#,
);

static PICTURE: rune::Icon = drawn(
    "space-sign-picture",
    r#"<circle fill="currentColor" cx="9" cy="12.2" r="1.5"/><path fill="currentColor" stroke="currentColor" stroke-width="1" stroke-linejoin="round" d="M6.8 18.8L10 15.2L12.2 17.4L14.6 14.2L17.2 18.8Z"/>"#,
);

static NOTE: rune::Icon = drawn(
    "space-sign-note",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" d="M10.4 17.6V12L16 10.8V16.4"/><circle fill="currentColor" cx="8.9" cy="17.6" r="1.7"/><circle fill="currentColor" cx="14.5" cy="16.4" r="1.7"/>"#,
);

static PLAY: rune::Icon = drawn(
    "space-sign-play",
    r#"<path fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round" d="M9.8 11.6V18.4L15.8 15Z"/>"#,
);

static ZIP: rune::Icon = drawn(
    "space-sign-zip",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.8" d="M11 4.6H13M11 7.4H13M11 10.2H13"/><rect fill="none" stroke="currentColor" stroke-width="1.5" x="9.9" y="13.2" width="4.2" height="5.2" rx="1.3"/>"#,
);

static CODE: rune::Icon = drawn(
    "space-sign-code",
    r#"<path fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" d="M10 11.8L7 15L10 18.2M14 11.8L17 15L14 18.2"/>"#,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_coloured_by_its_format_and_a_folder_is_not_a_sheet() {
        for (kind, name, ink) in [
            ("pdf", "报价单.PDF", RED),
            ("file", "合同.docx", BLUE),
            ("file", "名单.csv", GREEN),
            ("file", "汇报.pptx", ORANGE),
            ("image", "照片.jpg", TEAL),
            ("file", "录音.m4a", PURPLE),
            ("file", "演示.mov", PINK),
            ("file", "备份.tar.gz", BROWN),
            ("file", "main.rs", SLATE),
            ("page", "周报.md", INDIGO),
            ("table", "客户.table", INDIGO),
            ("folder", "项目.pdf", AMBER),
            ("file", "没有后缀", GREY),
        ] {
            assert_eq!(mark(kind, name).ink, Some(ink), "{name}");
        }
        assert!(!mark("trash", "回收站").coloured());
        // Every drawing parses to something visible.
        for icon in [
            &SHEET, &FOLDER, &LINES, &GRID, &PDF, &W, &X, &P, &PICTURE, &NOTE, &PLAY, &ZIP, &CODE,
        ] {
            assert!(
                rune::text::icon_coverage(icon, 32).iter().any(|&c| c != 0),
                "{}",
                icon.name
            );
        }
    }
}
