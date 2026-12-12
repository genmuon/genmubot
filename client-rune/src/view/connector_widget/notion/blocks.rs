//! A Notion page's Markdown as blocks to edit one at a time, each set as it reads: a heading at
//! its size, a list item after its bullet or number, a quote beside its bar, bold in bold. No
//! `##`, `- ` or `<br />` shows. What cannot be edited this way (code, tables, Notion's own
//! blocks) shows as it reads and is written back as it came, and so is every block left as it
//! was.
use rune::{Mark, MarkRange, TextEdit};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Heading(usize),
    Bullet,
    Number,
    Quote,
    Text,
    /// Shown, not edited: written back as it came.
    Fixed,
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) kind: Kind,
    /// The tabs or spaces before the block, a list item's depth.
    pub(crate) indent: String,
    /// What comes before the words: `## `, `- `, `- [ ] `, `3. `, `> `.
    pub(crate) marker: String,
    /// Notion's `{color="…"}` after the words.
    suffix: String,
    /// The line, or lines, as fetched.
    pub(crate) raw: String,
    pub(crate) edit: TextEdit,
    /// What `edit` was made with; `None` for a block added here.
    was: Option<(Kind, String, Vec<MarkRange>)>,
}

/// The inline marks a block keeps; Markdown has no underline.
fn marks() -> [Mark; 5] {
    [
        Mark::Bold,
        Mark::Italic,
        Mark::Strike,
        Mark::Code,
        Mark::Link(String::new()),
    ]
}

pub(crate) fn field(text: String, marks: Vec<MarkRange>) -> TextEdit {
    TextEdit::from_parts(text, marks, Vec::new())
        .allow_marks(self::marks())
        .allow_blocks([])
}

impl Block {
    /// A block added here: nothing to write back but what is typed.
    pub(crate) fn new(kind: Kind, indent: &str, marker: &str, edit: TextEdit) -> Self {
        Self {
            kind,
            indent: indent.to_owned(),
            marker: marker.to_owned(),
            suffix: String::new(),
            raw: String::new(),
            edit,
            was: None,
        }
    }

    fn fixed(raw: String) -> Self {
        Self {
            was: Some((Kind::Fixed, String::new(), Vec::new())),
            raw,
            ..Self::new(Kind::Fixed, "", "", TextEdit::default())
        }
    }

    fn line(line: &str) -> Self {
        static ATTRS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r#"\s*\{[a-z-]+="[^"]*"(?:\s+[a-z-]+="[^"]*")*\}$"#).unwrap()
        });
        let (body, suffix) = match ATTRS.find(line) {
            Some(found) => line.split_at(found.start()),
            None => (line, ""),
        };
        let rest = body.trim_start_matches(['\t', ' ']);
        let indent = &body[..body.len() - rest.len()];
        let hashes = rest.bytes().take_while(|b| *b == b'#').count();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (kind, marker) = if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
            (Kind::Heading(hashes), hashes + 1)
        } else if let Some(task) = ["- [ ] ", "- [x] ", "- [X] "]
            .iter()
            .find(|task| rest.starts_with(**task))
        {
            (Kind::Bullet, task.len())
        } else if ["- ", "* ", "+ "].iter().any(|b| rest.starts_with(b)) {
            (Kind::Bullet, 2)
        } else if (1..=9).contains(&digits) && rest[digits..].starts_with(". ") {
            (Kind::Number, digits + 2)
        } else if rest.starts_with("> ") {
            (Kind::Quote, 2)
        } else if rest == ">" {
            (Kind::Quote, 1)
        } else {
            (Kind::Text, 0)
        };
        let words = &rest[marker..];
        let (text, marks) = if words.trim() == "<empty-block/>" {
            (String::new(), Vec::new())
        } else {
            inline(words)
        };
        Self {
            kind,
            indent: indent.to_owned(),
            marker: rest[..marker].to_owned(),
            suffix: suffix.to_owned(),
            raw: line.to_owned(),
            was: Some((kind, text.clone(), marks.clone())),
            edit: field(text, marks),
        }
    }

    /// The block as Markdown: as it came while it says what it did.
    fn markdown(&self) -> String {
        let same = |(kind, text, marks): &(Kind, String, Vec<MarkRange>)| {
            *kind == self.kind && *text == self.edit.text && marks.as_slice() == self.edit.marks()
        };
        if self.kind == Kind::Fixed || self.was.as_ref().is_some_and(same) {
            return self.raw.clone();
        }
        format!(
            "{}{}{}{}",
            self.indent,
            self.marker,
            words(&self.edit),
            self.suffix
        )
    }

    /// How many tabs (or four spaces) in, for a list's depth.
    pub(crate) fn depth(&self) -> usize {
        let tabs = self.indent.matches('\t').count();
        tabs + self.indent.matches(' ').count() / 4
    }

    /// Flips a Markdown todo checkbox (`- [ ] ` <-> `- [x] `), preserving indent and suffix.
    pub(crate) fn toggle_todo(&mut self) -> bool {
        if self.kind != Kind::Bullet || !self.marker.contains('[') {
            return false;
        }
        self.marker = if self.marker == "- [ ] " {
            "- [x] ".to_owned()
        } else {
            "- [ ] ".to_owned()
        };
        self.was = None;
        true
    }
}

pub(crate) fn parse(content: &str) -> Vec<Block> {
    let lines: Vec<&str> = content.split('\n').collect();
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        match fixed(&lines[at..]) {
            0 => {
                blocks.push(Block::line(lines[at]));
                at += 1;
            }
            n => {
                blocks.push(Block::fixed(lines[at..at + n].join("\n")));
                at += n;
            }
        }
    }
    blocks
}

pub(crate) fn markdown(blocks: &[Block]) -> String {
    let lines: Vec<String> = blocks.iter().map(Block::markdown).collect();
    lines.join("\n")
}

/// How many of these lines are one block that is shown, not edited; 0 for a line to edit.
fn fixed(lines: &[&str]) -> usize {
    let line = lines[0].trim_start_matches(['\t', ' ']);
    fn within<'a>(line: &&'a str) -> &'a str {
        line.trim_start_matches(['\t', ' '])
    }
    if line.is_empty() || matches!(line.trim_end(), "---" | "***" | "___") || line.starts_with("$$")
    {
        return 1;
    }
    if let Some(fence) = crate::view::markdown::fence_opens(line) {
        let close = lines[1..]
            .iter()
            .position(|l| crate::view::markdown::fence_closes(within(l), fence));
        return close.map_or(lines.len(), |i| i + 2);
    }
    if line.starts_with('|') {
        return lines
            .iter()
            .take_while(|l| within(l).starts_with('|'))
            .count();
    }
    let Some(rest) = line.strip_prefix('<') else {
        return 0;
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    const INLINE: [&str; 14] = [
        "",
        "empty-block",
        "span",
        "br",
        "u",
        "b",
        "i",
        "s",
        "em",
        "strong",
        "del",
        "code",
        "a",
        "sup",
    ];
    if INLINE.contains(&name.as_str()) || name.starts_with("mention-") {
        return 0;
    }
    // Known limit: counts the tag's opens and closes line by line; a self-closing one of the same
    // name inside its own kind would keep it open to the page's end.
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut depth = 0i32;
    for (i, l) in lines.iter().enumerate() {
        let opens = l
            .match_indices(&open)
            .filter(|(at, _)| {
                l[at + open.len()..]
                    .starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace())
            })
            .count() as i32;
        let selfclosed = i == 0 && l.trim_end().ends_with("/>");
        depth += opens - l.matches(&close).count() as i32 - i32::from(selfclosed);
        if depth <= 0 {
            return i + 1;
        }
    }
    lines.len()
}

/// The first private-use character, one per Notion construct taken out before parsing; and the
/// sentinel that keeps the words one paragraph whatever they start with.
const HELD: u32 = 0xE000;
const SENTINEL: &str = "\u{F8FF} ";

/// A block's words: their text and marks. Notion's colours, mentions and unknown tags become
/// pills that keep their Markdown; `<br>` becomes a line.
pub(crate) fn inline(words: &str) -> (String, Vec<MarkRange>) {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    static NOTION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"<br\s*/?>|<span\b[^>]*>.*?</span>|<mention-[a-z-]+\b[^>]*?/>|<mention-[a-z-]+\b[^>]*>.*?</mention-[a-z-]+>|!\[[^\]]*\]\([^)]*\)|<[a-zA-Z/][^>]*>"#,
        )
        .unwrap()
    });
    static CODE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"`+[^`]*`+").unwrap());
    // What is inside backticks is code's own words.
    let code: Vec<_> = CODE.find_iter(words).map(|m| m.range()).collect();
    let mut held = Vec::new();
    let replaced = NOTION.replace_all(words, |found: &regex::Captures| {
        let all = &found[0];
        let at = found.get(0).map_or(0, |m| m.start());
        let index = held.len() as u32;
        let keep = all.starts_with("<br") || index >= 0xF00 || code.iter().any(|c| c.contains(&at));
        match char::from_u32(HELD + index).filter(|_| !keep) {
            Some(c) => {
                held.push(all.to_owned());
                c.to_string()
            }
            None => all.to_owned(),
        }
    });
    let source = format!("{SENTINEL}{replaced}");
    let mut text = String::new();
    let mut marks: Vec<MarkRange> = Vec::new();
    let mut open: Vec<(Mark, usize)> = Vec::new();
    let push = |text: &mut String, marks: &mut Vec<MarkRange>, words: &str| {
        for c in words.chars() {
            let index = (c as u32).wrapping_sub(HELD) as usize;
            match held.get(index) {
                Some(raw) => {
                    let start = text.len();
                    text.push_str(&label(raw));
                    marks.push(MarkRange::new(start..text.len(), Mark::Pill(raw.clone())));
                }
                None => text.push(c),
            }
        }
    };
    for event in Parser::new_ext(&source, Options::ENABLE_STRIKETHROUGH) {
        let mark = match &event {
            Event::Start(Tag::Strong) => Some(Mark::Bold),
            Event::Start(Tag::Emphasis) => Some(Mark::Italic),
            Event::Start(Tag::Strikethrough) => Some(Mark::Strike),
            Event::Start(Tag::Link { dest_url, .. }) => Some(Mark::Link(dest_url.to_string())),
            _ => None,
        };
        if let Some(mark) = mark {
            open.push((mark, text.len()));
            continue;
        }
        match event {
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                if let Some((mark, start)) = open.pop()
                    && start < text.len()
                {
                    marks.push(MarkRange::new(start..text.len(), mark));
                }
            }
            Event::Text(words) => push(&mut text, &mut marks, &words),
            Event::Code(words) => {
                let start = text.len();
                push(&mut text, &mut marks, &words);
                if start < text.len() {
                    marks.push(MarkRange::new(start..text.len(), Mark::Code));
                }
            }
            Event::InlineHtml(_) | Event::SoftBreak | Event::HardBreak => text.push('\n'),
            _ => {}
        }
    }
    let cut = text.strip_prefix(SENTINEL).map_or(0, |_| SENTINEL.len());
    let marks = marks
        .into_iter()
        .filter(|m| m.start >= cut)
        .map(|m| MarkRange::new(m.start - cut..m.end - cut, m.mark))
        .collect();
    (text[cut..].to_owned(), marks)
}

/// What a pill reads as: its words, or what it stands for.
fn label(raw: &str) -> String {
    static TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]*>").unwrap());
    if let Some(alt) = raw.strip_prefix("![") {
        let alt = alt.split(']').next().unwrap_or("");
        return if alt.is_empty() { "🖼" } else { alt }.to_owned();
    }
    let words = TAG.replace_all(raw, "");
    match words.trim() {
        "" if raw.starts_with("<mention") => "@".to_owned(),
        "" => "⋯".to_owned(),
        words => words.to_owned(),
    }
}

/// Marks opened outside in: a link around bold around code.
fn rank(mark: &Mark) -> u8 {
    match mark {
        Mark::Link(_) => 0,
        Mark::Bold => 1,
        Mark::Italic => 2,
        Mark::Strike => 3,
        _ => 4,
    }
}

fn opens(mark: &Mark) -> &'static str {
    match mark {
        Mark::Bold => "**",
        Mark::Italic => "*",
        Mark::Strike => "~~",
        Mark::Code => "`",
        Mark::Link(_) => "[",
        _ => "",
    }
}

fn closes(mark: &Mark) -> String {
    match mark {
        Mark::Link(url) => format!("]({url})"),
        mark => opens(mark).to_owned(),
    }
}

/// Text and marks as Markdown: marks nest, pills give back what they held, lines are `<br>`.
pub(crate) fn words(edit: &TextEdit) -> String {
    let text = &edit.text;
    let marks = edit.marks();
    let mut cuts: Vec<usize> = marks.iter().flat_map(|m| [m.start, m.end]).collect();
    cuts.extend([0, text.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = String::new();
    let mut open: Vec<&Mark> = Vec::new();
    // Code is fenced by one backtick more than its longest run, spaced off one at its edge.
    let mut fence = String::new();
    let close = |out: &mut String, mark: &Mark, fence: &str| {
        if *mark == Mark::Code {
            out.push_str(fence);
        } else {
            out.push_str(&closes(mark));
        }
    };
    for pair in cuts.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let mut here: Vec<&Mark> = marks
            .iter()
            .filter(|m| m.start <= from && to <= m.end && !matches!(m.mark, Mark::Pill(_)))
            .map(|m| &m.mark)
            .collect();
        here.sort_by_key(|m| rank(m));
        // Known limit: closes down to the first mark that ends and opens again what goes on; a
        // mark that starts or ends beside a space stays as written, which Markdown may not read.
        if let Some(gone) = open.iter().position(|m| !here.contains(m)) {
            for mark in open.drain(gone..).rev() {
                close(&mut out, mark, &fence);
            }
        }
        for mark in here {
            if !open.contains(&mark) {
                if *mark == Mark::Code {
                    let span = marks
                        .iter()
                        .find(|m| m.mark == Mark::Code && m.start <= from && to <= m.end)
                        .map_or("", |m| &text[m.start..m.end]);
                    let run = span.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                    let ticks = "`".repeat(run + 1);
                    let pad = if span.starts_with('`') || span.ends_with('`') {
                        " "
                    } else {
                        ""
                    };
                    out.push_str(&ticks);
                    out.push_str(pad);
                    fence = format!("{pad}{ticks}");
                } else {
                    out.push_str(opens(mark));
                }
                open.push(mark);
            }
        }
        let pill = marks
            .iter()
            .find(|m| m.start == from && m.end == to && matches!(m.mark, Mark::Pill(_)));
        let code = open.iter().any(|m| **m == Mark::Code);
        match pill.and_then(|m| m.mark.pill_id()) {
            Some(raw) => out.push_str(raw),
            None => escape(&mut out, &text[from..to], code),
        }
    }
    for mark in open.into_iter().rev() {
        close(&mut out, mark, &fence);
    }
    lead(out)
}

fn escape(out: &mut String, words: &str, code: bool) {
    for c in words.chars() {
        match c {
            '\n' => out.push_str("<br>"),
            '\\' | '*' | '_' | '`' | '~' | '[' | ']' | '<' if !code => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
}

/// Words that would read as a heading, list or quote at a block's start stay words.
fn lead(mut out: String) -> String {
    static LEAD: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:#{1,6} |> |>$|[-+] |\d{1,9}\. )").unwrap());
    if let Some(found) = LEAD.find(&out) {
        let at = match out.as_bytes()[0] {
            b'0'..=b'9' => found.end() - 2,
            _ => 0,
        };
        out.insert(at, '\\');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_left_as_it_was_is_written_back_as_it_came() {
        let page = [
            "## 本周 {color=\"blue\"}",
            "",
            "- 团队版 **子账号**",
            "\t- 下一层 [链接](https://x.y)",
            "- [ ] 待办",
            "1. 一<br />二",
            "2. *斜* ~~删~~ `a<b>`",
            "> 引用 <span color=\"red\">红字</span> <mention-user url=\"user://1\"/>",
            "<empty-block/>",
            "```rust",
            "fn main() {}",
            "```",
            "| a | b |",
            "| - | - |",
            "<callout icon=\"💡\">",
            "\t提示",
            "</callout>",
            "<page url=\"https://www.notion.so/x\">子页</page>",
            "<unknown url=\"u\" alt=\"x\"/>",
            "---",
            "普通 \\*星号\\* 段落 &amp; 5 * 3",
        ]
        .join("\n");
        let blocks = parse(&page);
        assert_eq!(markdown(&blocks), page);
        let kinds: Vec<Kind> = blocks.iter().map(|b| b.kind).collect();
        use Kind::*;
        assert_eq!(
            kinds,
            [
                Heading(2),
                Fixed,
                Bullet,
                Bullet,
                Bullet,
                Number,
                Number,
                Quote,
                Text,
                Fixed,
                Fixed,
                Fixed,
                Fixed,
                Fixed,
                Fixed,
                Text
            ]
        );
        // No Markdown shows in what is typed in.
        let shown: Vec<&str> = blocks.iter().map(|b| b.edit.text.as_str()).collect();
        assert_eq!(shown[0], "本周");
        assert_eq!(shown[2], "团队版 子账号");
        assert_eq!(shown[3], "下一层 链接");
        assert_eq!(shown[5], "一\n二");
        assert_eq!(shown[6], "斜 删 a<b>");
        assert_eq!(shown[7], "引用 红字 @");
        assert_eq!(shown[15], "普通 *星号* 段落 & 5 * 3");
        assert_eq!(blocks[3].depth(), 1);
    }

    #[test]
    fn a_changed_block_is_written_as_markdown_and_keeps_what_it_cannot_show() {
        let page = "- 团队版 **子账号**<br />下一行 <span color=\"red\">红字</span>\n## 标题 {color=\"blue\"}\n2. 二";
        let mut blocks = parse(page);
        for block in &mut blocks {
            let end = block.edit.text.len();
            block.edit.set_caret(end);
            block.edit.insert("!");
        }
        assert_eq!(
            markdown(&blocks),
            "- 团队版 **子账号**<br>下一行 <span color=\"red\">红字</span>!\n## 标题! {color=\"blue\"}\n2. 二!"
        );
        // Words typed that Markdown would read are kept as words.
        let mut typed = Block::new(
            Kind::Text,
            "",
            "",
            field("1. *a* <b> [c]".into(), Vec::new()),
        );
        assert_eq!(
            markdown(std::slice::from_ref(&typed)),
            "1\\. \\*a\\* \\<b> \\[c\\]"
        );
        typed.edit = field(
            "粗 斜".into(),
            vec![
                MarkRange::new(0..7, Mark::Bold),
                MarkRange::new(4..7, Mark::Italic),
                MarkRange::new(4..7, Mark::Link("https://x".into())),
            ],
        );
        assert_eq!(words(&typed.edit), "**粗 [*斜*](https://x)**");
        // Each mark read back is the mark written.
        let (text, marks) = inline(&words(&typed.edit));
        assert_eq!(text, "粗 斜");
        assert_eq!(field(text, marks).marks(), typed.edit.marks());
        // Code holding backticks keeps them, fenced longer than its longest run.
        for code in ["a`b", "``x", "`"] {
            let text = format!("用 {code} 吧");
            typed.edit = field(
                text.clone(),
                vec![MarkRange::new(4..4 + code.len(), Mark::Code)],
            );
            let written = words(&typed.edit);
            let (back, marks) = inline(&written);
            assert_eq!(back, text, "{written}");
            assert_eq!(field(back, marks).marks(), typed.edit.marks(), "{written}");
        }
    }

    #[test]
    fn toggle_todo_preserves_indent_and_notion_color_suffix() {
        let mut blocks = parse("- [ ] 买牛奶 {color=\"blue\"}\n\t- [X] 子任务 {color=\"red\"}");
        assert!(blocks[0].toggle_todo());
        assert!(blocks[1].toggle_todo());
        assert_eq!(
            markdown(&blocks),
            "- [x] 买牛奶 {color=\"blue\"}\n\t- [ ] 子任务 {color=\"red\"}"
        );
    }
}
