//! Markdown for model answers, as lines the output page draws with Slint
//! elements (renderer/markdown.js's rules, without the HTML). Headings,
//! paragraphs that join their soft-wrapped lines, lists that survive blank
//! lines and nest, quotes, rules, tables and fenced code.
//!
//! Model output is untrusted, and nothing here makes markup the model wrote:
//! every block is plain text plus its runs (bold, italic, struck, code, a
//! link). The page draws the runs with Slint's StyledText, from a source
//! this file writes itself (`Inline::styled`) with every character of the
//! model's words escaped, so only the runs found here are ever styled. A
//! link keeps its label (with its host when the label does not say it) and
//! opens through `open-external`; only http and https are links.
//!
//! Everything is a pure function of the whole text, so a streaming answer is
//! parsed again on each update; an open fence shows what has arrived, and
//! `hold_back` keeps a half-written token off the page until it closes.

use std::sync::OnceLock;

use i_slint_core::styled_text::{parse_markdown, StyledText};
use regex::{Captures, Regex};

macro_rules! re {
    ($src:expr) => {{
        static R: OnceLock<Regex> = OnceLock::new();
        R.get_or_init(|| Regex::new($src).expect("a valid pattern"))
    }};
}

/// Text with its inline markers dropped, and the runs they marked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub links: Vec<Link>,
    /// The whole text was bold (`**...**`).
    pub strong: bool,
    /// The whole text was one code span.
    pub mono: bool,
    /// `text` in pieces, each with its style. Joined, they are `text`.
    pub runs: Vec<Run>,
}

/// A stretch of a block's words in one style.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Where a link goes; "" for words that are not one.
    pub url: String,
}

/// A link: its label as shown, where it goes, and the host shown beside
/// the label ("" when the label already is the address).
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub label: String,
    pub url: String,
    pub host: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

impl Align {
    pub fn as_str(self) -> &'static str {
        match self {
            Align::None => "",
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
        }
    }
}

/// One drawn block. `depth` is the list nesting a block sits in (0 outside
/// any list).
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// Levels 1 to 3 (`#`, `##`, `###` and below).
    Heading {
        level: usize,
        text: Inline,
    },
    Para {
        depth: usize,
        text: Inline,
    },
    /// A list item's first paragraph, with its marker ("•", "3.").
    Item {
        depth: usize,
        marker: String,
        text: Inline,
    },
    Quote(Inline),
    Rule,
    Code {
        depth: usize,
        lang: String,
        text: String,
    },
    Table {
        head: Vec<Inline>,
        aligns: Vec<Align>,
        rows: Vec<Vec<Inline>>,
    },
}

// ------------------------------------------------------------------ inline

/// The host `url` goes to, port included, or "".
fn host_of(url: &str) -> String {
    let Ok(u) = url::Url::parse(url) else {
        return String::new();
    };
    let Some(h) = u.host_str() else {
        return String::new();
    };
    match u.port() {
        Some(p) => format!("{h}:{p}"),
        None => h.to_string(),
    }
}

/// What a label or address says, for telling whether a label is its own
/// address (markdown.js `bare`).
fn bare(s: &str) -> String {
    let cut: String = s.chars().filter(|c| !"*_`~".contains(*c)).collect();
    let low = cut.trim().to_lowercase();
    let low = low
        .strip_prefix("https://")
        .or_else(|| low.strip_prefix("http://"))
        .unwrap_or(&low);
    let low = low.strip_prefix("www.").unwrap_or(low);
    low.trim_end_matches('/').to_string()
}

// Marks an emphasis leaves behind until the runs are cut: private-use
// characters, removed from the model's text before anything else.
const BOLD_ON: char = '\u{E000}';
const BOLD_OFF: char = '\u{E001}';
const ITAL_ON: char = '\u{E002}';
const ITAL_OFF: char = '\u{E003}';
const STRIKE_ON: char = '\u{E004}';
const STRIKE_OFF: char = '\u{E005}';

fn is_mark(c: char) -> bool {
    ('\u{E000}'..='\u{E005}').contains(&c)
}

/// Bold, italic and strike-through markers swapped for the marks above.
fn mark_emphasis(s: &str) -> String {
    let mut out = re!(r"\*\*\*([^*\n]+)\*\*\*")
        .replace_all(s, "\u{E000}\u{E002}${1}\u{E003}\u{E001}")
        .into_owned();
    out = re!(r"\*\*([^*\n]+)\*\*")
        .replace_all(&out, "\u{E000}${1}\u{E001}")
        .into_owned();
    out = re!(r"__([^_\n]+)__")
        .replace_all(&out, "\u{E000}${1}\u{E001}")
        .into_owned();
    out = re!(r"(?m)(^|[\s(])\*([^*\s][^*\n]*)\*")
        .replace_all(&out, "${1}\u{E002}${2}\u{E003}")
        .into_owned();
    // markdown.js looks ahead for the character after `_x_`; this takes it
    // and puts it back, so two spans that share a space take two passes.
    for _ in 0..4 {
        let next = re!(r"(?m)(^|[\s(])_([^_\n]+)_($|[\s).,;:!?])")
            .replace_all(&out, "${1}\u{E002}${2}\u{E003}${3}")
            .into_owned();
        if next == out {
            break;
        }
        out = next;
    }
    re!(r"~~([^~\n]+)~~")
        .replace_all(&out, "\u{E004}${1}\u{E005}")
        .into_owned()
}

/// Bold, italic and strike-through markers dropped, the words kept.
fn strip_emphasis(s: &str) -> String {
    mark_emphasis(s).chars().filter(|c| !is_mark(*c)).collect()
}

fn restore(s: &str, tag: char, parts: &[String]) -> String {
    let pattern = match tag {
        'c' => re!(r"\x00c(\d+)\x00"),
        _ => re!(r"\x00l(\d+)\x00"),
    };
    pattern
        .replace_all(s, |c: &Captures| {
            c[1].parse::<usize>()
                .ok()
                .and_then(|i| parts.get(i))
                .cloned()
                .unwrap_or_default()
        })
        .into_owned()
}

/// A bare address in the words is a link too. What follows it in a
/// sentence (a full stop, a closing bracket) is not part of it.
fn bare_links(s: &str, links: &mut Vec<Link>, shown: &mut Vec<String>) -> String {
    re!(r"https?://[^\s<>\x00\[\]]+")
        .replace_all(s, |c: &Captures| {
            let all = &c[0];
            let url =
                all.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\'', '"', '*', '_']);
            if host_of(url).is_empty() {
                return all.to_string();
            }
            shown.push(url.to_string());
            links.push(Link {
                label: url.to_string(),
                url: url.to_string(),
                host: String::new(),
            });
            format!("\0l{}\0{}", shown.len() - 1, &all[url.len()..])
        })
        .into_owned()
}

/// Cuts marked text into runs: the marks switch a style, a code or link
/// placeholder becomes a run of its own.
fn runs_of(marked: &str, codes: &[String], shown: &[String], links: &[Link]) -> Vec<Run> {
    fn flush(buf: &mut String, style: (u32, u32, u32), out: &mut Vec<Run>) {
        if buf.is_empty() {
            return;
        }
        out.push(Run {
            text: std::mem::take(buf),
            bold: style.0 > 0,
            italic: style.1 > 0,
            strike: style.2 > 0,
            ..Run::default()
        });
    }
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut style = (0u32, 0u32, 0u32);
    let mut chars = marked.chars();
    while let Some(c) = chars.next() {
        match c {
            BOLD_ON | BOLD_OFF | ITAL_ON | ITAL_OFF | STRIKE_ON | STRIKE_OFF => {
                flush(&mut buf, style, &mut out);
                match c {
                    BOLD_ON => style.0 += 1,
                    BOLD_OFF => style.0 = style.0.saturating_sub(1),
                    ITAL_ON => style.1 += 1,
                    ITAL_OFF => style.1 = style.1.saturating_sub(1),
                    STRIKE_ON => style.2 += 1,
                    _ => style.2 = style.2.saturating_sub(1),
                }
            }
            '\0' => {
                let tag: String = chars.by_ref().take_while(|c| *c != '\0').collect();
                let n = tag.get(1..).and_then(|d| d.parse::<usize>().ok());
                let (text, code, url) = match (tag.chars().next(), n) {
                    (Some('c'), Some(n)) => (codes.get(n).cloned(), true, String::new()),
                    (Some('l'), Some(n)) => (
                        shown.get(n).cloned(),
                        false,
                        links.get(n).map(|l| l.url.clone()).unwrap_or_default(),
                    ),
                    _ => (None, false, String::new()),
                };
                if let Some(text) = text.filter(|t| !t.is_empty()) {
                    flush(&mut buf, style, &mut out);
                    out.push(Run {
                        text,
                        bold: style.0 > 0,
                        italic: style.1 > 0,
                        strike: style.2 > 0,
                        code,
                        url,
                    });
                }
            }
            c => buf.push(c),
        }
    }
    flush(&mut buf, style, &mut out);
    out
}

/// The inline rules: code spans first, so nothing inside one is touched,
/// then links, then emphasis.
pub fn inline(text: &str) -> Inline {
    let text: String = text
        .chars()
        .filter(|c| *c != '\0' && !is_mark(*c))
        .collect();
    let mono = re!(r"^`[^`\n]+`$").is_match(text.trim());
    let mut codes: Vec<String> = Vec::new();
    let coded = re!(r"`([^`\n]+)`")
        .replace_all(&text, |c: &Captures| {
            codes.push(c[1].to_string());
            format!("\0c{}\0", codes.len() - 1)
        })
        .into_owned();
    let mut links: Vec<Link> = Vec::new();
    let mut shown: Vec<String> = Vec::new();
    let linked = re!(r"\[([^\]\n]+)\]\((https?://[^)\s]+)\)")
        .replace_all(&coded, |c: &Captures| {
            let with_code = restore(&c[1], 'c', &codes);
            let label = strip_emphasis(&with_code);
            let url = c[2].to_string();
            let host = host_of(&url);
            let plain = bare(&with_code);
            let h = host.strip_prefix("www.").unwrap_or(&host).to_lowercase();
            let show = !host.is_empty() && plain != h && plain != bare(&url);
            let host = if show { host } else { String::new() };
            shown.push(if host.is_empty() {
                label.clone()
            } else {
                format!("{label} ({host})")
            });
            links.push(Link { label, url, host });
            format!("\0l{}\0", shown.len() - 1)
        })
        .into_owned();
    let linked = bare_links(&linked, &mut links, &mut shown);
    let whole = linked.trim();
    let strong = re!(r"^\*\*\*[^*\n]+\*\*\*$").is_match(whole)
        || re!(r"^\*\*[^*\n]+\*\*$").is_match(whole)
        || re!(r"^__[^_\n]+__$").is_match(whole);
    let runs = runs_of(&mark_emphasis(&linked), &codes, &shown, &links);
    let out: String = runs.iter().map(|r| r.text.as_str()).collect();
    Inline {
        text: out,
        links,
        strong,
        mono,
        runs,
    }
}

// --------------------------------------------------- the source Slint draws

fn escape_into(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// A code span in a fence longer than any run of backticks inside it.
fn code_into(s: &str, out: &mut String) {
    let mut longest = 0;
    let mut run = 0;
    for c in s.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = s.starts_with(['`', ' ']) || s.ends_with(['`', ' ']);
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(s);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

/// What the address may hold between the angle brackets of a link.
fn url_into(url: &str, out: &mut String) {
    for c in url.chars() {
        match c {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            c if c.is_whitespace() || c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// The markup as Slint draws it, without the box Slint puts behind inline
/// code: a fill with a 1 px line round it, tight against the letters, in
/// colours no property reaches. Slint draws it behind each run of text that
/// lies inside one code span, so the span goes in as one span a character:
/// the run is in the code font as before, and inside none of them. A code
/// span of a single character would still get its box: it is plain text.
/// None: the markup cannot be read.
pub fn drawn(markup: &str) -> Option<StyledText> {
    // Slint's own mark for "an argument goes here", as its compiler writes
    // it. A model that types it means nothing by it.
    const HERE: char = '\u{E541}';
    let markup = markup.replace(HERE, "");
    let whole = StyledText::from_markdown(&markup).ok()?;
    if !markup.contains('`') {
        return Some(whole);
    }
    let mut out = String::new();
    let mut parts: Vec<StyledText> = Vec::new();
    let mut rest = markup.as_str();
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            // An escaped character, or a backslash before a line's end.
            let n = rest.chars().take(2).map(char::len_utf8).sum();
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        }
        let Some((code, after)) = code_span(rest) else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        rest = after;
        if code.chars().nth(1).is_none() {
            escape_into(code, &mut out);
            continue;
        }
        for c in code.chars() {
            let mut one = String::new();
            if c == ' ' {
                // A span of nothing but a space keeps it as it is.
                one.push_str("` `");
            } else {
                code_into(c.encode_utf8(&mut [0; 4]), &mut one);
            }
            parts.push(StyledText::from_markdown(&one).ok()?);
            out.push(HERE);
        }
    }
    Some(parse_markdown(&out, &parts))
}

/// The code span `s` starts with, if it does, without its fence and the
/// space that keeps a backtick off it, and what follows.
fn code_span(s: &str) -> Option<(&str, &str)> {
    let run = |s: &str| s.len() - s.trim_start_matches('`').len();
    let fence = run(s);
    if fence == 0 {
        return None;
    }
    let body = &s[fence..];
    let mut at = 0;
    while let Some(i) = body[at..].find('`') {
        let start = at + i;
        let n = run(&body[start..]);
        if n == fence {
            let code = &body[..start];
            let bare = code
                .strip_prefix(' ')
                .and_then(|c| c.strip_suffix(' '))
                .filter(|c| !c.trim().is_empty());
            return Some((bare.unwrap_or(code), &body[start + n..]));
        }
        at = start + n;
    }
    None
}

impl Inline {
    /// The block as the markup Slint's StyledText reads: this file's own
    /// runs, written out again with every character of the words escaped.
    /// Nothing the model typed is markup here.
    ///
    /// CommonMark only opens or closes an emphasis beside a letter or a
    /// digit when a letter follows or leads it, so spaces and punctuation at
    /// a run's ends go outside the marks when they would break that.
    pub fn styled(&self) -> String {
        let mut out = String::new();
        let n = self.runs.len();
        for (i, r) in self.runs.iter().enumerate() {
            let plain = !r.bold && !r.italic && !r.strike;
            if r.code && plain {
                code_into(&r.text, &mut out);
                continue;
            }
            if !r.url.is_empty() && plain {
                out.push('[');
                escape_into(&r.text, &mut out);
                out.push_str("](<");
                url_into(&r.url, &mut out);
                out.push_str(">)");
                continue;
            }
            if plain {
                escape_into(&r.text, &mut out);
                continue;
            }
            let before = if i > 0 {
                self.runs[i - 1].text.chars().next_back()
            } else {
                None
            };
            let after = if i + 1 < n {
                self.runs[i + 1].text.chars().next()
            } else {
                None
            };
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let edge = |c: char, beside_word: bool| {
                c.is_whitespace() || (beside_word && !c.is_alphanumeric())
            };
            let text = r.text.as_str();
            let lead = text.len() - text.trim_start_matches(|c| edge(c, word(before))).len();
            let rest = &text[lead..];
            let core = rest.trim_end_matches(|c| edge(c, word(after)));
            let trail = &rest[core.len()..];
            escape_into(&text[..lead], &mut out);
            if !core.is_empty() {
                let mut marks = String::new();
                if r.strike {
                    marks.push_str("~~");
                }
                if r.bold {
                    marks.push_str("**");
                }
                if r.italic {
                    marks.push('*');
                }
                out.push_str(&marks);
                if r.code {
                    code_into(core, &mut out);
                } else if !r.url.is_empty() {
                    out.push('[');
                    escape_into(core, &mut out);
                    out.push_str("](<");
                    url_into(&r.url, &mut out);
                    out.push_str(">)");
                } else {
                    escape_into(core, &mut out);
                }
                out.extend(marks.chars().rev());
            }
            escape_into(trail, &mut out);
        }
        // Four spaces at the start of a line would read as a code block.
        let lines: Vec<&str> = out
            .split('\n')
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        lines.join("\n")
    }
}

// ------------------------------------------------------------------ tables

fn is_table_row(t: &str) -> bool {
    t.len() >= 2 && t.starts_with('|') && t.ends_with('|')
}

/// A row's cells; `\|` is a pipe inside a cell.
fn cells(line: &str) -> Vec<String> {
    let mut s = line.trim();
    s = s.strip_prefix('|').unwrap_or(s);
    if !s.ends_with("\\|") {
        s = s.strip_suffix('|').unwrap_or(s);
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev = '\0';
    for c in s.chars() {
        if c == '|' && prev != '\\' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
        prev = c;
    }
    out.push(cur);
    out.into_iter()
        .map(|c| c.replace("\\|", "|").trim().to_string())
        .collect()
}

fn align_of(sep: &str) -> Align {
    let c: String = sep.chars().filter(|c| !c.is_whitespace()).collect();
    let dashes = |s: &str| !s.is_empty() && s.chars().all(|c| c == '-');
    if let Some(mid) = c.strip_prefix(':').and_then(|s| s.strip_suffix(':')) {
        if dashes(mid) {
            return Align::Center;
        }
    }
    if c.strip_suffix(':').is_some_and(dashes) {
        return Align::Right;
    }
    if c.strip_prefix(':').is_some_and(dashes) {
        return Align::Left;
    }
    Align::None
}

fn table(header: &str, sep: &str, rows: &[&str]) -> Line {
    let head: Vec<Inline> = cells(header).iter().map(|c| inline(c)).collect();
    let n = head.len();
    let mut aligns: Vec<Align> = cells(sep).iter().map(|c| align_of(c)).collect();
    aligns.resize(n, Align::None);
    let rows = rows
        .iter()
        .map(|r| {
            let cs = cells(r);
            (0..n)
                .map(|i| inline(cs.get(i).map_or("", String::as_str)))
                .collect()
        })
        .collect();
    Line::Table { head, aligns, rows }
}

/// How wide a piece of text is, in average characters: capitals and the
/// wide letters count for more, the thin ones and spaces for less. Close
/// enough to share a table's width out before anything is drawn.
fn width_units(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            'm' | 'w' | 'M' | 'W' | '@' | '%' => 1.5,
            c if c.is_uppercase() => 1.15,
            'i' | 'j' | 'l' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | ' ' => {
                0.55
            }
            _ => 1.0,
        })
        .sum()
}

/// The widest a column's least width gets: a longer word (a path, an
/// address) breaks inside its cell, so a small table stays in the column
/// and only a table with many columns scrolls sideways.
const WORD_MOST: f32 = 26.0;

/// How much a column gets of the table's width, and the least it needs.
/// A column's weight is its longest cell, so a column of numbers stays
/// narrow beside one of sentences; its least width fits its longest word
/// up to `WORD_MOST`. Both are in average characters (`width_units`),
/// capped so one long cell does not take the whole table.
pub fn column_shape(head: &[Inline], rows: &[Vec<Inline>]) -> Vec<(f32, f32)> {
    (0..head.len())
        .map(|i| {
            let cells = std::iter::once(&head[i]).chain(rows.iter().filter_map(|r| r.get(i)));
            let (mut longest, mut word) = (1.0f32, 1.0f32);
            for c in cells {
                longest = longest.max(width_units(&c.text));
                for w in c.text.split_whitespace() {
                    word = word.max(width_units(w));
                }
            }
            let least = word.clamp(3.0, WORD_MOST).ceil();
            (longest.min(48.0).max(least), least)
        })
        .collect()
}

// ------------------------------------------------------------------ blocks

/// A source line of this many characters or more was wrapped by whoever
/// wrote it, so the break after it is only a wrap. A shorter line ends
/// where its writer meant it to (an address, a verse, "Name: value").
const WRAPPED_AT: usize = 60;

/// The lines of one paragraph as its text: a break after a short line is
/// kept, as is one the source asks for (two spaces or a backslash at the
/// end of the line); the rest join with a space.
fn join_lines(lines: &[String]) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let hard = line.ends_with("  ") || line.ends_with('\\');
        let text = line.trim_end().trim_end_matches('\\').trim();
        out.push_str(text);
        if i + 1 < lines.len() {
            let keeps = hard || line.trim().chars().count() < WRAPPED_AT;
            out.push(if keeps { '\n' } else { ' ' });
        }
    }
    out
}

/// A list as it is built: a blank line, a nested list or an indented code
/// block can still belong to the item above, so it is written out only when
/// it closes.
struct Node {
    ordered: bool,
    start: u64,
    level: usize,
    items: Vec<Vec<Part>>,
}

enum Part {
    Text(Vec<String>),
    List(usize),
    Code(String, String),
}

struct Fence {
    lang: String,
    lines: Vec<String>,
    indent: usize,
    fence: String,
    in_list: bool,
}

fn indent_of(s: &str) -> usize {
    s.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

fn bullet(depth: usize) -> &'static str {
    match depth {
        0 => "\u{2022}",
        1 => "\u{25E6}",
        _ => "\u{25AA}",
    }
}

fn emit_list(arena: &[Node], at: usize, depth: usize, out: &mut Vec<Line>) {
    let node = &arena[at];
    for (i, item) in node.items.iter().enumerate() {
        let marker = if node.ordered {
            format!("{}.", node.start + i as u64)
        } else {
            bullet(depth).to_string()
        };
        let mut first = true;
        for part in item {
            match part {
                Part::Text(lines) => {
                    let text = inline(&join_lines(lines));
                    if first {
                        out.push(Line::Item {
                            depth,
                            marker: marker.clone(),
                            text,
                        });
                        first = false;
                    } else {
                        out.push(Line::Para {
                            depth: depth + 1,
                            text,
                        });
                    }
                }
                Part::List(j) => emit_list(arena, *j, depth + 1, out),
                Part::Code(lang, text) => out.push(Line::Code {
                    depth: depth + 1,
                    lang: lang.clone(),
                    text: text.clone(),
                }),
            }
        }
    }
}

/// `^\s{0,3}([-*_])(\s*\1){2,}\s*$`, which the regex crate cannot say.
fn is_rule(line: &str) -> bool {
    let lead = line.chars().take_while(|c| c.is_whitespace()).count();
    if lead > 3 {
        return false;
    }
    let rest = line.trim();
    let Some(mark) = rest.chars().next().filter(|c| "-*_".contains(*c)) else {
        return false;
    };
    rest.chars().all(|c| c == mark || c.is_whitespace())
        && rest.chars().filter(|c| *c == mark).count() >= 3
}

#[derive(Default)]
struct Parser {
    out: Vec<Line>,
    para: Vec<String>,
    arena: Vec<Node>,
    stack: Vec<usize>,
    pending_break: bool,
    code: Option<Fence>,
}

impl Parser {
    fn flush_para(&mut self) {
        if self.para.is_empty() {
            return;
        }
        let text = inline(&join_lines(&self.para));
        self.out.push(Line::Para { depth: 0, text });
        self.para.clear();
    }

    fn close_lists(&mut self) {
        if let Some(&root) = self.stack.first() {
            emit_list(&self.arena, root, 0, &mut self.out);
        }
        self.stack.clear();
        self.arena.clear();
        self.pending_break = false;
    }

    fn item(&mut self) -> Option<&mut Vec<Part>> {
        let top = *self.stack.last()?;
        self.arena[top].items.last_mut()
    }

    fn add_text(&mut self, text: String, fresh: bool) {
        let Some(it) = self.item() else {
            return;
        };
        match it.last_mut() {
            Some(Part::Text(lines)) if !fresh => lines.push(text),
            _ => it.push(Part::Text(vec![text])),
        }
    }

    /// A blank line keeps the list open only when what follows still belongs
    /// to it: an item of the same type, a nested item, or indented text.
    fn continues_list(&self, line: &str) -> bool {
        let Some(&root) = self.stack.first() else {
            return false;
        };
        let root = &self.arena[root];
        if let Some(m) = item_re().captures(line) {
            let level = indent_of(&m[1]) / 2;
            if level > root.level {
                return true;
            }
            return m.get(3).is_some() == root.ordered;
        }
        indent_of(line) >= 2
    }

    fn end_code(&mut self) {
        let Some(c) = self.code.take() else {
            return;
        };
        let text = c.lines.join("\n");
        if c.in_list {
            if let Some(it) = self.item() {
                it.push(Part::Code(c.lang, text));
                return;
            }
        }
        self.out.push(Line::Code {
            depth: 0,
            lang: c.lang,
            text,
        });
    }

    fn list_item(&mut self, m: &Captures) {
        self.flush_para();
        let level = indent_of(&m[1]) / 2;
        let ordered = m.get(3).is_some();
        let start = m.get(3).and_then(|n| n.as_str().parse().ok()).unwrap_or(1);
        // Back out of lists nested deeper than this item; a root list
        // indented deeper than it ends.
        while self.stack.len() > 1 && self.top().is_some_and(|t| self.arena[t].level > level) {
            self.stack.pop();
        }
        if self.stack.len() == 1 && self.arena[self.stack[0]].level > level {
            self.close_lists();
        }
        // Same level, other type: that list ends and a new one starts.
        if let Some(t) = self.top() {
            if self.arena[t].level == level && self.arena[t].ordered != ordered {
                if self.stack.len() == 1 {
                    self.close_lists();
                } else {
                    self.stack.pop();
                }
            }
        }
        let node = Node {
            ordered,
            start,
            level,
            items: Vec::new(),
        };
        match self.top() {
            None => {
                self.arena.push(node);
                self.stack = vec![self.arena.len() - 1];
            }
            Some(t) if self.arena[t].level < level => {
                self.arena.push(node);
                let at = self.arena.len() - 1;
                if let Some(it) = self.arena[t].items.last_mut() {
                    it.push(Part::List(at));
                }
                self.stack.push(at);
            }
            Some(_) => {}
        }
        if let Some(t) = self.top() {
            self.arena[t]
                .items
                .push(vec![Part::Text(vec![m[4].trim_start().to_string()])]);
        }
        self.pending_break = false;
    }

    fn top(&self) -> Option<usize> {
        self.stack.last().copied()
    }
}

fn item_re() -> &'static Regex {
    re!(r"^(\s*)([-*+]|(\d{1,9})[.)])\s+(.*)$")
}

fn fence_re() -> &'static Regex {
    re!(r"^(\s*)(`{3,}|~{3,})\s*([A-Za-z0-9_+#.-]*)")
}

fn quote_re() -> &'static Regex {
    re!(r"^\s{0,3}>\s?(.*)$")
}

/// The blocks of `raw`, in order, as the page draws them.
pub fn lines(raw: &str) -> Vec<Line> {
    let src = raw
        .replace('\0', "")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut p = Parser::default();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;

        if let Some(code) = p.code.as_mut() {
            if let Some(close) = fence_re().captures(line) {
                let run = &close[2];
                let rest = line.trim().get(run.len()..).unwrap_or("");
                if run.starts_with(&code.fence[..1])
                    && run.len() >= code.fence.len()
                    && rest.is_empty()
                {
                    p.end_code();
                    continue;
                }
            }
            // Drop the fence's own indent from each line, never more.
            let k = line
                .bytes()
                .take(code.indent)
                .take_while(|b| *b == b' ')
                .count();
            code.lines.push(line[k..].to_string());
            continue;
        }

        if let Some(f) = fence_re().captures(line) {
            p.flush_para();
            let indent = indent_of(&f[1]);
            let in_list = !p.stack.is_empty() && indent >= 2;
            if !in_list {
                p.close_lists();
            }
            p.pending_break = false;
            p.code = Some(Fence {
                lang: f[3].to_string(),
                lines: Vec::new(),
                indent,
                fence: f[2].to_string(),
                in_list,
            });
            continue;
        }

        if line.trim().is_empty() {
            p.flush_para();
            if !p.stack.is_empty() {
                let next = lines[i..].iter().find(|l| !l.trim().is_empty());
                if next.is_some_and(|l| p.continues_list(l)) {
                    p.pending_break = true;
                } else {
                    p.close_lists();
                }
            }
            continue;
        }

        if let Some(h) = re!(r"^\s{0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$").captures(line) {
            p.flush_para();
            p.close_lists();
            p.out.push(Line::Heading {
                level: h[1].len().min(3),
                text: inline(&h[2]),
            });
            continue;
        }

        if is_rule(line) {
            p.flush_para();
            p.close_lists();
            p.out.push(Line::Rule);
            continue;
        }

        let next_sep = lines
            .get(i)
            .is_some_and(|n| re!(r"^\|?\s*:?-{3,}[\s|:-]*$").is_match(n.trim()));
        if is_table_row(line.trim()) && next_sep {
            p.flush_para();
            p.close_lists();
            let sep = lines[i];
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().starts_with('|') {
                j += 1;
            }
            p.out.push(table(line, sep, &lines[i + 1..j]));
            i = j;
            continue;
        }

        if quote_re().is_match(line) {
            p.flush_para();
            p.close_lists();
            let mut paras: Vec<Vec<String>> = vec![Vec::new()];
            let mut j = i - 1;
            while let Some(m) = lines.get(j).and_then(|l| quote_re().captures(l)) {
                let text = m[1].to_string();
                if text.trim().is_empty() {
                    if paras.last().is_some_and(|p| !p.is_empty()) {
                        paras.push(Vec::new());
                    }
                } else if let Some(last) = paras.last_mut() {
                    last.push(text);
                }
                j += 1;
            }
            for para in paras.iter().filter(|p| !p.is_empty()) {
                p.out.push(Line::Quote(inline(&join_lines(para))));
            }
            i = j;
            continue;
        }

        if let Some(m) = item_re().captures(line) {
            p.list_item(&m);
            continue;
        }

        if !p.stack.is_empty() {
            // Text under an item: a lazy continuation of its line, or after a
            // blank line an indented paragraph of its own.
            if !p.pending_break || indent_of(line) >= 2 {
                let fresh = p.pending_break;
                p.add_text(line.trim_start().to_string(), fresh);
                p.pending_break = false;
                continue;
            }
            p.close_lists();
        }
        p.para.push(line.trim_start().to_string());
    }

    // Mid-stream: whatever has arrived so far is shown, open fence included.
    p.end_code();
    p.flush_para();
    p.close_lists();
    p.out
}

/// The text of a block as the transcript reads it (probes, copy).
pub fn plain(line: &Line) -> String {
    match line {
        Line::Heading { text, .. } | Line::Para { text, .. } | Line::Quote(text) => {
            text.text.clone()
        }
        Line::Item { marker, text, .. } => format!("{marker} {}", text.text),
        Line::Rule => String::new(),
        Line::Code { text, .. } => text.clone(),
        Line::Table { head, rows, .. } => {
            let row = |r: &[Inline]| {
                r.iter()
                    .map(|c| c.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            let mut out = vec![row(head)];
            out.extend(rows.iter().map(|r| row(r)));
            out.join("\n")
        }
    }
}

/// The answer as it reads on the page, for Copy: the words without their
/// markers, a blank line between blocks, list items one under another, a
/// table's cells apart by tabs so it pastes into a sheet.
pub fn shown(lines: &[Line]) -> String {
    let mut out = String::new();
    let mut prev: Option<&Line> = None;
    for line in lines {
        let text = match line {
            Line::Item {
                depth,
                marker,
                text,
            } => {
                format!("{}{marker} {}", "  ".repeat(*depth), text.text)
            }
            Line::Para { depth, text } => format!("{}{}", "  ".repeat(*depth), text.text),
            Line::Rule => continue,
            Line::Table { head, rows, .. } => {
                let row = |r: &[Inline]| {
                    r.iter()
                        .map(|c| c.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\t")
                };
                let mut t = vec![row(head)];
                t.extend(rows.iter().map(|r| row(r)));
                t.join("\n")
            }
            other => plain(other),
        };
        if let Some(p) = prev {
            let close = match (p, line) {
                (Line::Item { .. }, Line::Item { .. }) => true,
                (_, Line::Para { depth, .. }) | (_, Line::Code { depth, .. }) => *depth > 0,
                _ => false,
            };
            out.push_str(if close { "\n" } else { "\n\n" });
        }
        out.push_str(&text);
        prev = Some(line);
    }
    out
}

// --------------------------------------------------------------- streaming

/// A half-written token is held at most this many bytes; past it the token
/// is taken to be text (a lone asterisk in a sentence never closes).
const HOLD_MAX: usize = 240;

/// Whether the text ends inside a fenced block.
fn in_fence(raw: &str) -> bool {
    let mut open: Option<String> = None;
    for line in raw.split('\n') {
        let Some(f) = fence_re().captures(line) else {
            continue;
        };
        match &open {
            Some(mark) => {
                let run = &f[2];
                let rest = line.trim().get(run.len()..).unwrap_or("");
                if run.starts_with(&mark[..1]) && run.len() >= mark.len() && rest.is_empty() {
                    open = None;
                }
            }
            None => open = Some(f[2].to_string()),
        }
    }
    open.is_some()
}

/// Where the last line's unclosed inline token starts, if it has one.
fn open_token(tail: &str) -> Option<usize> {
    fn take(cut: &mut Option<usize>, at: usize) {
        *cut = Some(cut.map_or(at, |c| c.min(at)));
    }
    let mut cut: Option<usize> = None;
    // Code spans: runs of backticks pair with the next run of their length.
    let bytes = tail.as_bytes();
    let mut i = 0;
    let mut clear = String::with_capacity(tail.len());
    while i < bytes.len() {
        if bytes[i] != b'`' {
            let ch = tail[i..].chars().next().unwrap_or(' ');
            clear.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let fence = &tail[start..i];
        match tail[i..].find(fence) {
            Some(end) => {
                // What a span holds is not markup: blank it for the rest.
                let span = i + end + fence.len() - start;
                clear.push_str(&" ".repeat(span));
                i = start + span;
            }
            None => {
                take(&mut cut, start);
                break;
            }
        }
    }
    let end = clear.len().min(cut.unwrap_or(usize::MAX));
    let seen = &clear[..end];
    for mark in ["**", "~~"] {
        if seen.matches(mark).count() % 2 == 1 {
            if let Some(at) = seen.rfind(mark) {
                take(&mut cut, at);
            }
        }
    }
    // The first half of a pair that has not arrived yet.
    if seen.ends_with('*') || seen.ends_with('~') {
        take(&mut cut, seen.len() - 1);
    }
    if let Some(m) = re!(r"\[[^\]\n]*$|\[[^\]\n]*\]\([^)\s]*$").find(seen) {
        take(&mut cut, m.start());
    }
    // A marker with nothing after it yet: a heading, an item, a quote.
    if re!(r"^\s*(#{1,6}|[-+*]|\d{1,9}[.)]?|>)$").is_match(seen) {
        take(&mut cut, 0);
    }
    cut
}

/// How much of a streaming answer to show: all of it, less a token at the
/// end that is still being written (an unclosed `**`, code span or link, a
/// table's first row before the row of dashes under it, a table row still
/// arriving). Shown early, those appear as raw markers and then change
/// shape when they close. When the stream ends the caller shows everything.
pub fn hold_back(raw: &str) -> &str {
    if in_fence(raw) {
        return raw;
    }
    let done_len = raw.rfind('\n').map_or(0, |i| i + 1);
    let (done, tail) = raw.split_at(done_len);
    let mut cut = raw.len();
    if tail.trim_start().starts_with('|') {
        cut = done_len;
    } else if let Some(at) = open_token(tail) {
        cut = done_len + at;
    }
    // A table's header shows as a row of pipes until its dashes come.
    let dashes = tail.chars().all(|c| "|:- \t".contains(c));
    if dashes && !done.ends_with("\n\n") {
        let mut lines = done.trim_end_matches('\n').rsplit('\n');
        let last = lines.next().unwrap_or("");
        let before = lines.next().unwrap_or("");
        let row = |l: &str| l.trim().starts_with('|');
        if row(last) && !row(before) {
            let start = done.trim_end_matches('\n').len() - last.len();
            cut = cut.min(start);
        }
    }
    if raw.len() - cut > HOLD_MAX {
        return raw;
    }
    &raw[..cut]
}

// ------------------------------------------------------------------- reads

/// "Answer ready. <first sentence>." (C-37): the answer's first sentence as
/// plain words, at most 160 characters.
pub fn first_sentence(raw: &str) -> String {
    let s = re!(r"(?s)```.*?(```|$)").replace_all(raw, " ");
    let s = re!(r"`([^`]*)`").replace_all(&s, "${1}");
    let s = re!(r"\[([^\]]*)\]\([^)]*\)").replace_all(&s, "${1}");
    let s = re!(r"(?m)^\s*(#{1,6}|>|\d+[.)]|[-*+])\s+").replace_all(&s, "");
    let s = re!(r"[*_~|#]").replace_all(&s, "");
    let s = re!(r"\s+").replace_all(&s, " ");
    let plain = s.trim();
    let mut out = re!(r"^(.+?[.!?])(\s|$)")
        .captures(plain)
        .map_or_else(|| plain.to_string(), |m| m[1].to_string());
    if out.chars().count() > 160 {
        let cut: String = out.chars().take(159).collect();
        let cut = re!(r"\s+\S*$").replace(&cut, "").into_owned();
        out = format!("{cut}\u{2026}");
    }
    out
}

/// An answer that reads as steps to take: at least two list lines that
/// start with an action (U39). Those get Do it.
pub fn reads_as_steps(raw: &str) -> bool {
    re!(r"(?im)^\s*(?:\d+[.)]|[-*])\s+(?:\*\*|__)?(?:click|double-click|right-click|press|open|type|select|choose|go to|drag|enter)\b")
        .find_iter(raw)
        .count()
        >= 2
}

/// A row in a list shows one line of an answer: this much of it is plenty.
pub const PREVIEW_FROM: usize = 600;

/// An answer's opening as plain words, for a one-line preview (History's
/// rows; `history:list` may send it as each row's `preview`). Markdown
/// marks are gone, and only the opening is read however long the answer is.
pub fn preview(raw: &str) -> String {
    let mut end = raw.len().min(PREVIEW_FROM);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    let words: Vec<String> = lines(&raw[..end])
        .iter()
        .map(plain)
        .filter(|t| !t.trim().is_empty())
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &Line) -> &str {
        match l {
            Line::Heading { text, .. }
            | Line::Para { text, .. }
            | Line::Item { text, .. }
            | Line::Quote(text) => &text.text,
            Line::Code { text, .. } => text,
            _ => "",
        }
    }

    #[test]
    fn headings_and_paragraphs() {
        let wrapped =
            "a line long enough that whoever wrote it wrapped it at the margin\nand went on";
        let l = lines(&format!("# One\n## Two\n#### Four\n\n{wrapped}"));
        assert_eq!(l.len(), 4);
        assert!(matches!(&l[0], Line::Heading { level: 1, .. }));
        assert!(matches!(&l[1], Line::Heading { level: 2, .. }));
        assert!(matches!(&l[2], Line::Heading { level: 3, .. }));
        assert_eq!(text(&l[3]), wrapped.replace('\n', " "));
        assert_eq!(text(&lines("## Closed ##")[0]), "Closed");
        // No space after the marks: a paragraph.
        assert!(matches!(&lines("#tag")[0], Line::Para { .. }));
    }

    /// The smoke's markdownStructure: one ordered list across a blank line,
    /// the third item holding a nested list.
    #[test]
    fn lists_survive_blank_lines_and_nest() {
        let src = "1. first\n2. second\n\n3. third\n   - nested\n4. fourth";
        let l = lines(src);
        let items: Vec<(usize, String, String)> = l
            .iter()
            .filter_map(|x| match x {
                Line::Item {
                    depth,
                    marker,
                    text,
                } => Some((*depth, marker.clone(), text.text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(l.len(), 5);
        assert_eq!(items[0], (0, "1.".into(), "first".into()));
        assert_eq!(items[2], (0, "3.".into(), "third".into()));
        assert_eq!(items[3], (1, bullet(1).to_string(), "nested".into()));
        assert_eq!(items[4], (0, "4.".into(), "fourth".into()));
    }

    #[test]
    fn lists_end_and_change_type() {
        let l = lines("- a\n- b\n\nafter");
        assert_eq!(l.len(), 3);
        assert!(matches!(&l[2], Line::Para { depth: 0, .. }));
        let l = lines("- a\n1. b");
        assert!(matches!(&l[1], Line::Item { marker, .. } if marker == "1."));
        // A numbered list keeps its start.
        let l = lines("3. c\n4. d");
        assert!(matches!(&l[0], Line::Item { marker, .. } if marker == "3."));
        assert!(matches!(&l[1], Line::Item { marker, .. } if marker == "4."));
        // Lazy continuation joins the item's line; an indented paragraph
        // after a blank line is its own.
        let l = lines("- one\ncontinued\n\n  more");
        assert_eq!(text(&l[0]), "one\ncontinued");
        assert!(matches!(&l[1], Line::Para { depth: 1, .. }));
    }

    /// Slint boxes a run of code that lies inside one code span. None of
    /// the spans it is given is longer than a character.
    #[test]
    fn inline_code_is_drawn_without_a_box() {
        for (source, shown, code) in [
            (
                inline("run `echo $env:TEMP` now").styled(),
                "run echo $env:TEMP now",
                14,
            ),
            (
                inline("**use `Get-Item`** and _`x`_").styled(),
                "use Get-Item and x",
                8,
            ),
            (inline("none at \u{E541}all").styled(), "none at all", 0),
            // A fence of two, and a backtick that is only a backtick.
            (
                "a ``tick ` in`` it, 3 \\` 4".into(),
                "a tick ` in it, 3 ` 4",
                9,
            ),
        ] {
            let styled = drawn(&source).expect("it reads");
            assert_eq!(i_slint_core::styled_text::get_raw_text(&styled), shown);
            let said = format!("{styled:?}");
            let spans: Vec<usize> = said
                .match_indices("style: Code")
                .map(|(at, _)| {
                    let range = said[..at].rsplit("range: ").next().unwrap_or_default();
                    let (a, b) = range
                        .split(',')
                        .next()
                        .and_then(|r| r.split_once(".."))
                        .expect("a range");
                    let byte = |s: &str| s.trim().parse::<usize>().expect("a number");
                    byte(b) - byte(a)
                })
                .collect();
            assert_eq!(spans.len(), code, "{source}: {said}");
            assert!(spans.iter().all(|n| *n == 1), "{source}: {spans:?}");
        }
    }

    #[test]
    fn code_fences() {
        let l = lines("Before\n```rust\nfn main() {}\n  x\n```\nafter");
        assert_eq!(l.len(), 3);
        assert_eq!(
            l[1],
            Line::Code {
                depth: 0,
                lang: "rust".into(),
                text: "fn main() {}\n  x".into(),
            }
        );
        // Mid-stream, an open fence shows what arrived.
        let l = lines("```\nhalf");
        assert_eq!(text(&l[0]), "half");
        // Nothing inside a fence is markdown.
        let l = lines("```\n# not a heading\n- nor a list\n```");
        assert_eq!(l.len(), 1);
        // A fence inside an item belongs to it.
        let l = lines("- step\n  ```\n  code\n  ```");
        assert!(matches!(&l[1], Line::Code { depth: 1, text, .. } if text == "code"));
    }

    #[test]
    fn tables_keep_their_alignment() {
        let l = lines("| A | B | C |\n|:---|---:|:-:|\n| x | y |\n\ntail");
        let Line::Table { head, aligns, rows } = &l[0] else {
            panic!("not a table: {l:?}");
        };
        assert_eq!(head.len(), 3);
        assert_eq!(
            aligns.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            ["left", "right", "center"]
        );
        assert_eq!(rows[0].len(), 3);
        assert_eq!(rows[0][2].text, "");
        assert_eq!(cells("| a \\| b | c |"), ["a | b", "c"]);
    }

    #[test]
    fn quotes_and_rules() {
        let l = lines("> one\n> two\n>\n> three\n\n---\n* * *");
        assert_eq!(
            l,
            vec![
                Line::Quote(inline("one\ntwo")),
                Line::Quote(inline("three")),
                Line::Rule,
                Line::Rule,
            ]
        );
        assert!(!is_rule("--"));
        assert!(!is_rule("    ---"));
    }

    #[test]
    fn inline_markers_drop_and_links_stay() {
        let i = inline("**bold** and *it* and `code` and ~~gone~~ and _em_.");
        assert_eq!(i.text, "bold and it and code and gone and em.");
        assert_eq!(i.runs.len(), 10);
        assert!(!i.strong);
        assert!(inline("**all bold**").strong);
        assert!(inline("`only code`").mono);
        // Code spans are left alone.
        assert_eq!(inline("`**x**`").text, "**x**");
        let i = inline("See [the book](https://doc.rust-lang.org/book/).");
        assert_eq!(i.text, "See the book (doc.rust-lang.org).");
        assert_eq!(i.links[0].url, "https://doc.rust-lang.org/book/");
        assert_eq!(i.links[0].host, "doc.rust-lang.org");
        // A label that is the address says no host.
        let i = inline("[example.com](https://www.example.com/)");
        assert_eq!(i.text, "example.com");
        assert_eq!(i.links[0].host, "");
        // Only http and https are links.
        let i = inline("[x](javascript:alert(1))");
        assert!(i.links.is_empty());
        // Two underscored spans sharing a space.
        assert_eq!(inline("_a_ _b_").text, "a b");
        // Snake case is not emphasis.
        assert_eq!(inline("snake_case_name").text, "snake_case_name");
    }

    #[test]
    fn short_lines_keep_their_breaks() {
        let l = lines("Name: Ada\nBorn: 1815\nKnown for: the first program");
        assert_eq!(
            text(&l[0]),
            "Name: Ada\nBorn: 1815\nKnown for: the first program"
        );
        // Two spaces or a backslash ask for the break whatever the length.
        let long = "x".repeat(70);
        assert_eq!(
            text(&lines(&format!("{long}  \nnext"))[0]),
            format!("{long}\nnext")
        );
        assert_eq!(
            text(&lines(&format!("{long}\\\nnext"))[0]),
            format!("{long}\nnext")
        );
        assert_eq!(
            text(&lines(&format!("{long}\nnext"))[0]),
            format!("{long} next")
        );
    }

    fn run(text: &str) -> Run {
        Run {
            text: text.into(),
            ..Run::default()
        }
    }

    #[test]
    fn runs_carry_the_styles() {
        let i = inline("Run **cargo build** then *wait* for `target/` or ~~give up~~.");
        assert_eq!(i.text, "Run cargo build then wait for target/ or give up.");
        assert_eq!(
            i.runs,
            vec![
                run("Run "),
                Run {
                    bold: true,
                    ..run("cargo build")
                },
                run(" then "),
                Run {
                    italic: true,
                    ..run("wait")
                },
                run(" for "),
                Run {
                    code: true,
                    ..run("target/")
                },
                run(" or "),
                Run {
                    strike: true,
                    ..run("give up")
                },
                run("."),
            ]
        );
        let i = inline("***both*** and **a `code` in bold**");
        assert!(i.runs[0].bold && i.runs[0].italic);
        assert!(i.runs.iter().any(|r| r.code && r.bold && r.text == "code"));
        // A product of numbers is not an emphasis.
        assert_eq!(inline("2 * 3 * 4").runs.len(), 1);
    }

    #[test]
    fn links_are_runs_and_bare_addresses_are_links() {
        let i =
            inline("See [the book](https://doc.rust-lang.org/book/) or https://example.com/a_b.");
        assert_eq!(
            i.text,
            "See the book (doc.rust-lang.org) or https://example.com/a_b."
        );
        assert_eq!(i.runs[1].url, "https://doc.rust-lang.org/book/");
        assert_eq!(i.runs[3].url, "https://example.com/a_b");
        assert_eq!(i.runs[4].text, ".");
        assert_eq!(i.links.len(), 2);
        // An address inside a code span stays code.
        assert!(inline("`https://x.y`").links.is_empty());
    }

    #[test]
    fn the_styled_source_escapes_the_words() {
        let i = inline("**Note:** use `a|b` and [docs](https://x.y/z) *now*.");
        assert_eq!(
            i.styled(),
            "**Note\\:** use `a|b` and [docs \\(x\\.y\\)](<https://x.y/z>) *now*\\."
        );
        // Markup the model typed is words, never markup.
        let i = inline("# not <b>a</b> heading & 1. [x](javascript:alert(1))");
        let s = i.styled();
        assert!(s.starts_with("\\# not \\<b\\>a\\<\\/b\\> heading \\& 1\\. "));
        assert!(!s.contains("](<"));
        // Punctuation at the end of a bold run moves out when a letter
        // follows, or CommonMark would not close the run.
        assert_eq!(inline("**Note:**then").styled(), "**Note**\\:then");
        // A code span that holds a backtick takes a longer fence.
        let i = Inline {
            runs: vec![Run {
                code: true,
                ..run("a`b")
            }],
            ..Inline::default()
        };
        assert_eq!(i.styled(), "``a`b``");
        // Lines stay lines.
        assert_eq!(inline("one\ntwo").styled(), "one\ntwo");
    }

    #[test]
    fn a_half_written_token_is_held_back() {
        assert_eq!(hold_back("Done. **bo"), "Done. ");
        assert_eq!(hold_back("Done. **bold** and"), "Done. **bold** and");
        assert_eq!(hold_back("Run `car"), "Run ");
        assert_eq!(hold_back("See [the bo"), "See ");
        assert_eq!(hold_back("See [the book](https://doc.ru"), "See ");
        assert_eq!(hold_back("line\n#"), "line\n");
        assert_eq!(hold_back("line\n- "), "line\n- ");
        assert_eq!(hold_back("a*"), "a");
        // Inside a fence everything shows as it comes.
        assert_eq!(hold_back("```\nlet a = b **"), "```\nlet a = b **");
        // A table: its first row waits for the dashes, a row for its end.
        assert_eq!(hold_back("Intro\n\n| A | B |\n"), "Intro\n\n");
        assert_eq!(hold_back("Intro\n\n| A | B |\n|--"), "Intro\n\n");
        let table = "| A | B |\n|---|---|\n";
        assert_eq!(hold_back(&format!("{table}| x | y")), table);
        assert_eq!(
            hold_back(&format!("{table}| x | y |\n")),
            format!("{table}| x | y |\n")
        );
        // A token that never closes is shown after a while.
        let long = format!("a ** {}", "word ".repeat(60));
        assert_eq!(hold_back(&long), long);
    }

    #[test]
    fn copy_reads_as_the_page_does() {
        let l =
            lines("# Fix\n\nRun **this**:\n\n1. one\n2. two\n\n| A | B |\n|---|---|\n| x | y |");
        assert_eq!(
            shown(&l),
            "Fix\n\nRun this:\n\n1. one\n2. two\n\nA\tB\nx\ty"
        );
    }

    #[test]
    fn columns_are_weighted_by_what_they_hold() {
        let l = lines("| N | Path |\n|---|---|\n| 1 | C:\\Users\\you\\AppData\\Local |");
        let Line::Table { head, rows, .. } = &l[0] else {
            panic!("not a table");
        };
        let shape = column_shape(head, rows);
        // A number: the least a column can be.
        assert_eq!(shape[0], (3.0, 3.0));
        // A path: its weight is its whole length, its least width is
        // capped (it breaks inside the cell).
        // A path: wide enough for the whole of it.
        assert!(
            shape[1].1 > 20.0 && shape[1].1 <= WORD_MOST,
            "{:?}",
            shape[1]
        );
        assert!(
            shape[1].0 >= shape[1].1 && shape[1].0 <= 48.0,
            "{:?}",
            shape[1]
        );
        // A word longer than a column should be is capped: it breaks
        // inside its cell.
        let l = lines(&format!("| A |\n|---|\n| {} |", "x".repeat(80)));
        let Line::Table { head, rows, .. } = &l[0] else {
            panic!("not a table");
        };
        assert_eq!(column_shape(head, rows)[0].1, WORD_MOST);
        let l = lines("| A | B |\n|---|---|\n| one two three four five six seven eight nine ten eleven twelve | x |");
        let Line::Table { head, rows, .. } = &l[0] else {
            panic!("not a table");
        };
        let shape = column_shape(head, rows);
        assert_eq!(shape[0].0, 48.0);
        assert!(shape[0].1 < 8.0, "{:?}", shape[0]);
    }

    #[test]
    fn markup_is_never_made() {
        let l = lines("<img src=x onerror=\"alert(1)\">");
        assert_eq!(text(&l[0]), "<img src=x onerror=\"alert(1)\">");
        assert_eq!(inline("a\0c0\0b").text, "ac0b");
    }

    #[test]
    fn sentences_and_steps() {
        assert_eq!(
            first_sentence("## Fix\n\nRun `cargo build`. Then wait."),
            "Fix Run cargo build."
        );
        let long = "word ".repeat(60);
        let s = first_sentence(&long);
        assert!(s.ends_with('\u{2026}') && s.chars().count() <= 160);
        assert!(reads_as_steps("1. Click Start\n2. Type notepad\n"));
        assert!(!reads_as_steps("1. Click Start\nThen wait."));
    }
}
