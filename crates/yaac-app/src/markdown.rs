//! Agent prose as markdown: `pulldown-cmark` into a small block model, drawn with egui.
//!
//! Parse once: a completed item keeps its parsed blocks. While an item streams, only a
//! bounded tail is re-parsed — the text before the last blank line outside a code fence is
//! parsed once and kept — and the item gets one exact parse when it completes.

use std::collections::HashMap;

use egui::{self, Color32, FontId, Galley, Pos2, Rect, text::LayoutJob};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use yaac_protocol::ItemId;

use crate::seltext::SelCx;
use crate::theme::{self, Palette};

/// A run of inline text with its style.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: Option<String>,
    link_start: bool,
}

/// A block.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Block {
    Para(Vec<Span>),
    Heading(u8, Vec<Span>),
    Code { lang: String, text: String },
    Item { depth: u8, marker: String, spans: Vec<Span> },
    Quote(Vec<Span>),
    Rule,
    /// A table: the header cells, then each row's cells. Each cell is drawn (and selected)
    /// as its own part, header first, then row by row.
    Table { head: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
}

/// A table row: its cells' spans.
type Row = Vec<Vec<Span>>;

/// Parse markdown into blocks.
pub(crate) fn parse(text: &str) -> Vec<Block> {
    parse_with(text, false)
}

/// Parse markdown the way a person typed it (D157): every single line break is kept as a line
/// break, not joined into the paragraph as markdown does. For the user's own messages.
pub(crate) fn parse_typed(text: &str) -> Vec<Block> {
    parse_with(text, true)
}

fn parse_with(text: &str, typed: bool) -> Vec<Block> {
    let mut out = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let (mut bold, mut italic) = (0u32, 0u32);
    let mut link = None;
    let mut link_start = false;
    let mut code: Option<(String, String)> = None;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_marker: Option<(u8, String)> = None;
    let mut heading: Option<u8> = None;
    let mut quote = 0u32;
    // A table being read: (header cells, rows, the row being read).
    let mut table: Option<(Row, Vec<Row>, Row)> = None;
    let flush = |spans: &mut Vec<Span>, out: &mut Vec<Block>, heading: Option<u8>, item: &mut Option<(u8, String)>, quote: u32| {
        if spans.is_empty() {
            return;
        }
        let s = std::mem::take(spans);
        if let Some(level) = heading {
            out.push(Block::Heading(level, s));
        } else if let Some((depth, marker)) = item.take() {
            out.push(Block::Item { depth, marker, spans: s });
        } else if quote > 0 {
            out.push(Block::Quote(s));
        } else {
            out.push(Block::Para(s));
        }
    };
    for ev in Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES) {
        if let Some((_, buf)) = &mut code {
            match ev {
                Event::Text(t) => buf.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    if let Some((lang, text)) = code.take() {
                        let text = if crate::mermaid::language(&lang) { text } else { text.trim_end_matches('\n').to_owned() };
                        out.push(Block::Code { lang, text });
                    }
                }
                _ => {}
            }
            continue;
        }
        let mut push = |spans: &mut Vec<Span>, t: &str, c: bool, b: u32, i: u32, l: Option<&str>| {
            let link_start = l.is_some() && std::mem::take(&mut link_start);
            spans.push(Span { text: t.to_owned(), bold: b > 0, italic: i > 0, code: c, link: l.map(str::to_owned), link_start });
        };
        match ev {
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => flush(&mut spans, &mut out, heading, &mut item_marker, quote),
            Event::Start(Tag::Heading { level, .. }) => heading = Some(level as u8),
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                heading = None;
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((lang, String::new()));
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                let depth = u8::try_from(lists.len().saturating_sub(1)).unwrap_or(0);
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "•".to_owned(),
                };
                item_marker = Some((depth, marker));
            }
            Event::End(TagEnd::Item) => flush(&mut spans, &mut out, heading, &mut item_marker, quote),
            Event::Start(Tag::BlockQuote(_)) => quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                quote = quote.saturating_sub(1);
            }
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some(dest_url.into_string());
                link_start = true;
            }
            Event::End(TagEnd::Link) => link = None,
            Event::Text(t) => push(&mut spans, &t, false, bold, italic, link.as_deref()),
            Event::Code(t) => push(&mut spans, &t, true, bold, italic, link.as_deref()),
            // HTML is not rendered: it is text the author wrote (`<details>`, `Vec<T>`, a tag a
            // harness left), shown as written rather than dropped.
            Event::InlineHtml(t) => push(&mut spans, &t, false, bold, italic, link.as_deref()),
            Event::Start(Tag::HtmlBlock) => flush(&mut spans, &mut out, heading, &mut item_marker, quote),
            Event::Html(t) => push(&mut spans, &t, false, 0, 0, None),
            Event::End(TagEnd::HtmlBlock) => {
                if let Some(last) = spans.last_mut() {
                    let trimmed = last.text.trim_end_matches('\n').len();
                    last.text.truncate(trimmed);
                }
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
            }
            // Tables: before, the cells' text ran together into one paragraph.
            Event::Start(Tag::Table(_)) => {
                flush(&mut spans, &mut out, heading, &mut item_marker, quote);
                table = Some((Vec::new(), Vec::new(), Vec::new()));
            }
            Event::Start(Tag::TableCell) => spans.clear(),
            Event::End(TagEnd::TableCell) => {
                if let Some((_, _, row)) = &mut table {
                    row.push(std::mem::take(&mut spans));
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some((head, _, row)) = &mut table {
                    *head = std::mem::take(row);
                }
            }
            Event::End(TagEnd::TableRow) => {
                if let Some((_, rows, row)) = &mut table {
                    rows.push(std::mem::take(row));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some((head, rows, _)) = table.take() {
                    out.push(Block::Table { head, rows });
                }
            }
            Event::SoftBreak => push(&mut spans, if typed { "\n" } else { " " }, false, 0, 0, link.as_deref()),
            Event::HardBreak => push(&mut spans, "\n", false, 0, 0, link.as_deref()),
            Event::Rule => out.push(Block::Rule),
            _ => {}
        }
    }
    if let Some((lang, text)) = code.take() {
        // An unclosed fence while streaming.
        out.push(Block::Code { lang, text });
    }
    flush(&mut spans, &mut out, heading, &mut item_marker, quote);
    out
}

/// Bytes of tail re-parsed while streaming before falling back to plain text.
const MAX_TAIL: usize = 16 * 1024;

/// Parsed form of one streaming or completed item.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parsed {
    len: usize,
    stable_end: usize,
    stable: Vec<Block>,
    tail: Vec<Block>,
    exact: bool,
}

impl Parsed {
    pub(crate) fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.stable.iter().chain(self.tail.iter())
    }

    /// Bring up to date with `text`. Streaming: parse newly stable paragraphs once, re-parse
    /// only the tail. Complete: one exact parse.
    pub(crate) fn update(&mut self, text: &str, complete: bool) {
        if complete {
            if !self.exact || self.len != text.len() {
                *self = Parsed { len: text.len(), stable_end: text.len(), stable: parse(text), tail: Vec::new(), exact: true };
            }
            return;
        }
        if self.len == text.len() && !self.exact {
            return;
        }
        if text.len() < self.stable_end {
            *self = Parsed::default();
        }
        // Advance the stable prefix to the last blank line outside a code fence.
        let mut fence = false;
        let mut split = self.stable_end;
        let mut pos = self.stable_end;
        for line in text[self.stable_end..].split_inclusive('\n') {
            let start = pos;
            pos += line.len();
            if line.trim_start().starts_with("```") {
                fence = !fence;
            }
            if !fence && line.trim().is_empty() && line.ends_with('\n') && pos < text.len() {
                split = pos;
            }
            let _ = start;
        }
        if split > self.stable_end {
            self.stable.extend(parse(&text[self.stable_end..split]));
            self.stable_end = split;
        }
        let tail = &text[self.stable_end..];
        self.tail = if tail.len() > MAX_TAIL {
            vec![Block::Para(vec![Span { text: tail.to_owned(), bold: false, italic: false, code: false, link: None, link_start: false }])]
        } else {
            parse(tail)
        };
        self.len = text.len();
        self.exact = false;
    }
}

/// Parsed markdown per item.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    items: HashMap<ItemId, Parsed>,
}

impl Cache {
    pub(crate) fn get(&mut self, id: &ItemId, text: &str, complete: bool) -> &Parsed {
        let p = self.items.entry(id.clone()).or_default();
        p.update(text, complete);
        p
    }

    /// Text the user typed (D157): parsed once with every line break kept.
    pub(crate) fn get_typed(&mut self, id: &ItemId, text: &str) -> &Parsed {
        let p = self.items.entry(id.clone()).or_default();
        if !p.exact || p.len != text.len() {
            *p = Parsed { len: text.len(), stable_end: text.len(), stable: parse_typed(text), tail: Vec::new(), exact: true };
        }
        p
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }
}

fn job_for(spans: &[Span], font: &FontId, color: Color32, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let line = role_line(font.size);
    for s in spans {
        let font_id = if s.code {
            theme::mono(code_size(font.size))
        } else if s.bold {
            theme::bold(font.size)
        } else {
            font.clone()
        };
        let mut fmt = egui::TextFormat {
            font_id,
            color,
            italics: s.italic,
            // The surrounding text's line governs, inline code's too.
            line_height: Some(line),
            ..Default::default()
        };
        if s.code {
            // The ground is painted after layout ([`paint_code_grounds`]): rounded, and
            // adding nothing to the advance or the line. This marks the section for it.
            fmt.expand_bg = CODE_GROUND;
        }
        job.append(&s.text, 0.0, fmt);
    }
    job
}

/// Marks an inline code section of a layout job (its `expand_bg`, unused while the section has
/// no background of its own): [`paint_code_grounds`] paints its ground, this far beyond the run
/// on each side.
const CODE_GROUND: f32 = 2.0;

/// Inline code's ground (spec: paint only): a rounded rectangle (radius 4) under each line
/// fragment of each code run, 2 beyond it horizontally, as high as the code's own font box. It
/// adds nothing to the text's advance or line height, so wrapping is the plain text's.
pub(crate) fn paint_code_grounds(painter: &egui::Painter, pos: egui::Pos2, galley: &egui::Galley, fill: Color32) {
    use egui::Rect;
    use yaac_core::design::control::CHECK_RADIUS;
    let job = &galley.job;
    let code: Vec<std::ops::Range<usize>> = job
        .sections
        .iter()
        .filter(|sec| sec.format.background == Color32::TRANSPARENT && (sec.format.expand_bg - CODE_GROUND).abs() < f32::EPSILON)
        .map(|sec| {
            // Byte range to char range.
            let (a, b) = (sec.byte_range.start.0, sec.byte_range.end.0);
            let start = job.text[..a].chars().count();
            start..start + job.text[a..b].chars().count()
        })
        .collect();
    if code.is_empty() {
        return;
    }
    let run_of = |c: usize| code.iter().position(|r| r.contains(&c));
    let mut ch = 0;
    for placed in &galley.rows {
        let mut run: Option<(usize, Rect)> = None;
        let flush = |run: &mut Option<(usize, Rect)>| {
            if let Some((_, r)) = run.take() {
                let r = Rect::from_min_max(egui::pos2(r.left() - CODE_GROUND, r.top()), egui::pos2(r.right() + CODE_GROUND, r.bottom())).translate(pos.to_vec2());
                painter.rect_filled(r, CHECK_RADIUS, fill);
            }
        };
        for g in &placed.row.glyphs {
            // The code font's own box (its ascent and height), not the paragraph's line.
            let rect = Rect::from_min_size(g.pos - egui::vec2(0.0, g.font_ascent), egui::vec2(g.advance_width, g.font_height)).translate(placed.pos.to_vec2());
            match (run_of(ch), &mut run) {
                (Some(i), Some((j, r))) if i == *j => *r = r.union(rect),
                (Some(i), _) => {
                    flush(&mut run);
                    run = Some((i, rect));
                }
                (None, _) => flush(&mut run),
            }
            ch += 1;
        }
        flush(&mut run);
        if placed.ends_with_newline {
            ch += 1;
        }
    }
}

/// The line height of the type role at `size` (message 15/22, UI 14/20, caption 12/16, …).
fn role_line(size: f32) -> f32 {
    use yaac_core::design::text::{CAPTION, MESSAGE, MONO, SECTION, TITLE, UI};
    [CAPTION, UI, MESSAGE, SECTION, TITLE, MONO]
        .into_iter()
        .find(|t| (t.size - size).abs() < 0.01)
        .map_or((size * 1.45).round(), |t| t.line)
}

/// Inline code's size in text of `size`: the mono role (13), never larger than the text
/// around it and never under 12 (12 in caption text).
fn code_size(size: f32) -> f32 {
    use yaac_core::design::text::{CAPTION, MONO};
    MONO.size.min(size).max(CAPTION.size)
}

/// Draw a styled run beside an inline agent reference.
pub(crate) fn chat_span(ui: &mut egui::Ui, sc: &mut SelCx<'_>, span: &Span, text: &str, font: &FontId, p: &Palette) {
    if text.is_empty() {
        return;
    }
    let spans = [Span { text: text.to_owned(), ..span.clone() }];
    inline(ui, sc, job_for(&spans, font, p.text, ui.available_width()), &spans, 0, (p.text, true));
}

fn inline_spans(text: &str) -> Vec<Span> {
    parse(text)
        .into_iter()
        .flat_map(|b| match b {
            Block::Para(s) | Block::Heading(_, s) | Block::Quote(s) | Block::Item { spans: s, .. } => s,
            Block::Code { text, .. } => vec![Span { text, bold: false, italic: false, code: true, link: None, link_start: false }],
            Block::Rule => vec![],
            Block::Table { head, rows } => {
                let mut out = Vec::new();
                for cell in head.into_iter().chain(rows.into_iter().flatten()) {
                    if !out.is_empty() {
                        out.push(Span { text: " · ".into(), bold: false, italic: false, code: false, link: None, link_start: false });
                    }
                    out.extend(cell);
                }
                out
            }
        })
        .collect()
}

/// Selectable inline Markdown in a tool title or a mesh message.
pub(crate) fn show_inline(ui: &mut egui::Ui, sc: &mut SelCx<'_>, text: &str, font: &FontId, color: Color32, prose: bool) {
    let spans = inline_spans(text);
    inline(ui, sc, job_for(&spans, font, color, ui.available_width()), &spans, 0, (color, prose));
}

const KEYWORDS: &[&str] = &[
    "let", "mut", "fn", "if", "else", "return", "while", "for", "in", "match", "struct", "enum", "impl", "pub", "use",
    "as", "const", "async", "await", "def", "class", "import", "from", "function", "var", "true", "false", "None",
    "Some", "Ok", "Err", "self", "Self", "loop", "break", "continue", "type", "interface", "export",
    "then", "elif", "fi", "do", "done", "case", "esac", "local",
];

/// Languages recognized by the lightweight transcript highlighter and their line comments.
fn fence_syntax(lang: &str) -> Option<&'static [&'static str]> {
    let tag = lang.split_whitespace().next()?.to_ascii_lowercase();
    match tag.as_str() {
        "rust" | "rs" | "ts" | "typescript" | "tsx" | "js" | "javascript" | "jsx"
        | "c" | "cpp" | "c++" | "cs" | "csharp" | "java" | "go" | "swift" | "kotlin" => Some(&["//"]),
        "bash" | "sh" | "shell" | "zsh" | "fish" | "python" | "py" | "ruby" | "rb"
        | "powershell" | "ps1" | "toml" | "yaml" | "yml" => Some(&["#"]),
        "sql" | "lua" => Some(&["--"]),
        "json" | "css" | "html" | "xml" => Some(&[]),
        _ => None,
    }
}

fn quoted_end(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, ch) in text.char_indices().skip(1) {
        if !escaped && ch == quote {
            return i + ch.len_utf8();
        }
        escaped = !escaped && ch == '\\';
    }
    text.len()
}

/// Highlight a recognized fence with the regular code face and the active palette.
fn code_job(lang: &str, text: &str, p: &Palette) -> LayoutJob {
    let mono = yaac_core::design::text::MONO;
    let fmt = |color| egui::TextFormat { font_id: theme::mono(mono.size), color, line_height: Some(mono.line), ..Default::default() };
    let Some(comments) = fence_syntax(lang) else {
        return LayoutJob::single_section(text.to_owned(), fmt(p.text));
    };
    let mut job = LayoutJob::default();
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while let Some(ch) = rest.chars().next() {
            let (len, color) = if comments.iter().any(|prefix| rest.starts_with(*prefix)) {
                (rest.len(), p.code_comment)
            } else if matches!(ch, '"' | '\'') {
                (quoted_end(rest, ch), p.code_string)
            } else if ch.is_ascii_digit() {
                let end = rest.find(|ch| !unicode_ident::is_xid_continue(ch) && ch != '.').unwrap_or(rest.len());
                (end, p.code_number)
            } else if unicode_ident::is_xid_start(ch) || ch == '_' || ch == '$' {
                let end = rest.char_indices().skip(1)
                    .find(|(_, ch)| !unicode_ident::is_xid_continue(*ch) && *ch != '$')
                    .map_or(rest.len(), |(i, _)| i);
                let word = &rest[..end];
                let ink = if KEYWORDS.contains(&word) {
                    p.code_keyword
                } else if ch.is_uppercase() || ["u32", "usize", "i32", "u8", "str", "String"].contains(&word) {
                    p.code_type
                } else {
                    p.text
                };
                (end, ink)
            } else {
                (ch.len_utf8(), p.text)
            };
            job.append(&rest[..len], 0.0, fmt(color));
            rest = &rest[len..];
        }
    }
    job
}

fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// The text of each block as it is drawn (one entry per selectable part): what a selection
/// copies when the block was never on screen.
pub(crate) fn plain_parts(blocks: &[&Block]) -> Vec<String> {
    blocks
        .iter()
        .flat_map(|b| match b {
            Block::Para(s) | Block::Heading(_, s) | Block::Quote(s) => vec![spans_text(s)],
            Block::Item { marker, spans, .. } => vec![format!("{marker} {}", spans_text(spans))],
            Block::Code { text, .. } => vec![text.clone()],
            Block::Rule => vec![],
            // One part per cell, header first, as `show` draws them.
            Block::Table { head, rows } => head.iter().chain(rows.iter().flatten()).map(|c| spans_text(c)).collect(),
        })
        .collect()
}

/// A guess at the height [`show`] gives `text` at `width`, from the text alone (D163, P251):
/// its lines wrapped at `char_w` points a character, code lines unwrapped, the space between
/// blocks. For a transcript block not drawn yet, so the scroll bar and the content's height
/// are near the truth before it is measured. Cheap: one pass over the text, no parse.
pub(crate) fn guess_height(text: &str, width: f32, char_w: f32, font_size: f32, gap: f32) -> f32 {
    let line = font_size * 1.45;
    let code_line = yaac_core::design::text::MONO.line;
    let per = (width / char_w.max(1.0)).max(8.0);
    let (mut h, mut blocks, mut code, mut para) = (0.0_f32, 0_u16, false, false);
    for l in text.split('\n') {
        let s = l.trim();
        if s.starts_with("```") || s.starts_with("~~~") {
            // The code frame's margins, once per block.
            if !code {
                blocks = blocks.saturating_add(1);
                h += 16.0;
            }
            code = !code;
            para = false;
            continue;
        }
        if code {
            h += code_line;
            continue;
        }
        if s.is_empty() {
            para = false;
            continue;
        }
        let item = s.starts_with("- ") || s.starts_with("* ") || s.starts_with('#') || s.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if !para || item {
            blocks = blocks.saturating_add(1);
        }
        para = true;
        #[allow(clippy::cast_precision_loss, reason = "a line's length")]
        let rows = (l.chars().count() as f32 / per).ceil().max(1.0);
        h += rows * line;
    }
    h + f32::from(blocks.saturating_sub(1)) * (6.0 + gap)
}

/// Draw blocks. `color` is the prose colour (primary, or secondary for inherited history).
/// Text is drawn through `sc`, so it can be selected across items.
/// Lay out and register the text as a single selectable part.
fn inline(ui: &mut egui::Ui, sc: &mut SelCx<'_>, job: LayoutJob, spans: &[Span], leading: usize, ink: (Color32, bool)) {
    let (color, _) = ink;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let response = sc.label(ui, galley.clone(), color);
    inline_links(ui, sc, spans, leading, &galley, response.rect.min, ink);
}

/// A wrapped link has a separate hit for each line and one keyboard focus stop.
#[allow(clippy::too_many_arguments, reason = "the text already has a positioned galley")]
fn inline_links(ui: &egui::Ui, sc: &mut SelCx<'_>, spans: &[Span], leading: usize, galley: &Galley, at: Pos2, ink: (Color32, bool)) {
    if spans.iter().all(|span| span.link.is_none()) {
        return;
    }
    let mut offset = leading;
    let mut spans = spans.iter().peekable();
    while let Some(span) = spans.next() {
        let start = offset;
        offset += span.text.chars().count();
        let Some(url) = span.link.as_deref() else { continue };
        let mut label = span.text.clone();
        while let Some(next) = spans.peek().filter(|s| !s.link_start && s.link.as_deref() == Some(url)) {
            offset += next.text.chars().count();
            label.push_str(&next.text);
            spans.next();
        }
        let mut row_start = 0;
        let mut fragments = Vec::new();
        for row in &galley.rows {
            let a = start.saturating_sub(row_start);
            let b = offset.saturating_sub(row_start).min(row.glyphs.len());
            if a < b {
                let fragment = row.glyphs[a..b].iter().fold(Rect::NOTHING, |r, g| r.union(g.logical_rect()));
                let ink = fragment.translate(at.to_vec2() + row.pos.to_vec2());
                let baseline = at.y + row.pos.y + row.glyphs[a].pos.y;
                fragments.push((ink, baseline));
            }
            row_start += row.char_count_including_newline().0;
            if row_start >= offset {
                break;
            }
        }
        sc.inline_link(ui, start, url, &label, &fragments, ink);
    }
}

pub(crate) fn show(ui: &mut egui::Ui, sc: &mut SelCx<'_>, blocks: &[&Block], p: &Palette, color: Color32, font_size: f32) {
    let width = ui.available_width();
    let font = theme::ui(font_size);
    // The gaps between blocks are explicit (12, 4 in a list): nothing added between widgets.
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    show_blocks(ui, sc, blocks, p, color, font_size, width, &font);
    ui.spacing_mut().item_spacing.y = spacing;
}

#[allow(clippy::too_many_arguments, reason = "the drawing context of the blocks")]
fn show_blocks(ui: &mut egui::Ui, sc: &mut SelCx<'_>, blocks: &[&Block], p: &Palette, color: Color32, font_size: f32, width: f32, font: &FontId) {
    let font = font.clone();
    for (n, b) in blocks.iter().enumerate() {
        // Paragraphs and blocks 12 apart; the items of one list closer (spec-shell §4).
        if n > 0 {
            let list = matches!(b, Block::Item { .. }) && matches!(blocks[n - 1], Block::Item { .. });
            ui.add_space(if list { yaac_core::design::space::XS } else { yaac_core::design::space::M });
        }
        match b {
            Block::Para(s) => {
                inline(ui, sc, job_for(s, &font, color, width), s, 0, (color, color == p.text));
            }
            Block::Heading(level, s) => {
                let size = match level {
                    1 => font_size + 5.0,
                    2 => font_size + 3.0,
                    _ => font_size + 1.0,
                };
                let mut job = job_for(s, &theme::bold(size), color, width);
                for sec in &mut job.sections {
                    if !sec.format.font_id.family.eq(&egui::FontFamily::Monospace) {
                        sec.format.font_id = theme::bold(size);
                    }
                }
                inline(ui, sc, job, s, 0, (color, false));
            }
            Block::Item { depth, marker, spans } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(6.0 + f32::from(*depth) * 18.0);
                    // The marker is part of the item's text, so a copied list keeps its bullets
                    // and numbers.
                    let mut job = LayoutJob::default();
                    job.append(
                        &format!("{marker} "),
                        0.0,
                        egui::TextFormat { font_id: font.clone(), color: p.text2, line_height: Some(font.size * 1.45), ..Default::default() },
                    );
                    let rest = job_for(spans, &font, color, f32::INFINITY);
                    for sec in rest.sections {
                        job.append(&rest.text[sec.byte_range.start.0..sec.byte_range.end.0], 0.0, sec.format);
                    }
                    job.wrap.max_width = ui.available_width();
                    inline(ui, sc, job, spans, marker.chars().count() + 1, (color, color == p.text));
                });
            }
            Block::Quote(s) => {
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 0, top: 0, bottom: 0 }).show(ui, |ui| {
                    inline(ui, sc, job_for(s, &font, p.text2, width - 12.0), s, 0, (p.text2, false));
                });
            }
            Block::Rule => {
                ui.add_space(4.0);
            }
            Block::Code { lang, text } if crate::mermaid::language(lang) => {
                sc.diagram(text);
                crate::mermaid::show(ui, text, p.dark);
            }
            Block::Code { lang, text } => code_block(ui, sc, lang, text, p),
            Block::Table { head, rows } => table(ui, sc, head, rows, p, color, &font, width, n),
        }
    }
}

/// A markdown table (the table ruling, both renderers): every column but the last as wide as
/// its content (header or widest cell), capped at an equal share of the table's width (then
/// its cells wrap); the last column takes the remaining width and wraps there. Cells 8 x 12:
/// the first column flush on the column's left edge, 12 between columns and on the right,
/// 16 between rows. The header bold, one hairline under it across the table, no other lines.
/// Every cell is its own selectable part, in reading order (see [`plain_parts`]).
#[allow(clippy::too_many_arguments, reason = "the drawing context of one block")]
fn table(ui: &mut egui::Ui, sc: &mut SelCx<'_>, head: &[Vec<Span>], rows: &[Vec<Vec<Span>>], p: &Palette, color: Color32, font: &FontId, width: f32, _n: usize) {
    use yaac_core::design::{line, space};
    const GAP: f32 = space::M;
    const ROW_PAD: f32 = space::S;
    let cols = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
    let bold = theme::bold(font.size);
    fn cell(row: &[Vec<Span>], c: usize) -> &[Span] {
        row.get(c).map_or(&[][..], Vec::as_slice)
    }
    let header_job = |spans: &[Span], w: f32| {
        let mut job = job_for(spans, &bold, color, w);
        for sec in &mut job.sections {
            if !sec.format.font_id.family.eq(&egui::FontFamily::Monospace) {
                sec.format.font_id = bold.clone();
            }
        }
        job
    };
    // Column widths: content-sized, capped at an equal share; the last takes what remains.
    #[allow(clippy::cast_precision_loss, reason = "a handful of columns")]
    let share = ((width - GAP * cols as f32) / cols as f32).max(space::XXL);
    let natural = |c: usize| -> f32 {
        let mut w = 0.0_f32;
        if !head.is_empty() {
            w = w.max(ui.fonts_mut(|f| f.layout_job(header_job(cell(head, c), f32::INFINITY))).size().x);
        }
        for r in rows {
            w = w.max(ui.fonts_mut(|f| f.layout_job(job_for(cell(r, c), font, color, f32::INFINITY))).size().x);
        }
        w.ceil()
    };
    let mut widths: Vec<f32> = (0..cols.saturating_sub(1)).map(|c| natural(c).min(share)).collect();
    #[allow(clippy::cast_precision_loss, reason = "a handful of columns")]
    let used: f32 = widths.iter().sum::<f32>() + GAP * cols as f32;
    widths.push((width - used).max(space::XXL));
    // Lay every row out, then allocate the table and paint it.
    let lay_row = |ui: &egui::Ui, row: &[Vec<Span>], header: bool| -> Vec<std::sync::Arc<egui::Galley>> {
        (0..cols)
            .map(|c| {
                let job = if header { header_job(cell(row, c), widths[c]) } else { job_for(cell(row, c), font, color, widths[c]) };
                ui.fonts_mut(|f| f.layout_job(job))
            })
            .collect()
    };
    let mut laid: Vec<(Vec<std::sync::Arc<egui::Galley>>, bool)> = Vec::new();
    if !head.is_empty() {
        laid.push((lay_row(ui, head, true), true));
    }
    for r in rows {
        laid.push((lay_row(ui, r, false), false));
    }
    let heights: Vec<f32> = laid.iter().map(|(gs, _)| gs.iter().map(|g| g.size().y).fold(0.0_f32, f32::max)).collect();
    #[allow(clippy::cast_precision_loss, reason = "a table's rows")]
    let total = heights.iter().sum::<f32>() + 2.0 * ROW_PAD * heights.len().saturating_sub(1) as f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, total), egui::Sense::hover());
    resp.on_hover_cursor(egui::CursorIcon::Text);
    let mut y = rect.top();
    for (n, ((gs, header), h)) in laid.into_iter().zip(&heights).enumerate() {
        let mut x = rect.left();
        for (c, g) in gs.into_iter().enumerate() {
            let at = egui::pos2(x, y);
            sc.paint(ui, at, g.clone(), color);
            let spans = if header { cell(head, c) } else { cell(&rows[n - usize::from(!head.is_empty())], c) };
            inline_links(ui, sc, spans, 0, &g, at, (color, !header && color == p.text));
            x += widths[c] + GAP;
        }
        y += h;
        if header {
            // The hairline in the middle of the 16 under the header, across the table.
            ui.painter().hline(rect.x_range(), y + ROW_PAD, egui::Stroke::new(line::HAIRLINE, p.border));
        }
        if n + 1 < heights.len() {
            y += 2.0 * ROW_PAD;
        }
    }
}

/// A code block (spec-shell §4): the code fill, radius 8, padding 12, mono 13/20, line numbers
/// in caption secondary beside it (not part of the selectable or copied text), and `Copy` — a
/// small quiet button in a slot reserved at the top right, shown on hover or focus.
pub(crate) fn code_block(ui: &mut egui::Ui, sc: &mut SelCx<'_>, lang: &str, text: &str, p: &Palette) {
    use yaac_core::design::{radius, space, text as tx};
    let line_h = tx::MONO.line;
    let num_fmt = egui::TextFormat { font_id: theme::ui(tx::CAPTION.size), color: p.text2, line_height: Some(line_h), valign: egui::Align::Center, ..Default::default() };
    #[allow(clippy::cast_possible_truncation, reason = "a token")]
    let pad = space::M as i8;
    #[allow(clippy::cast_possible_truncation, reason = "a button's width")]
    let slot = (copy_width(ui) + space::S) as i8;
    let frame = egui::Frame::NONE.fill(p.code_bg).corner_radius(radius::CARD).inner_margin(egui::Margin { left: pad, right: pad + slot, top: pad, bottom: pad }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let digits = text.split('\n').count().to_string().len();
        let digit_width = ui.fonts_mut(|fonts| ('0'..='9')
            .map(|digit| fonts.glyph_width(&num_fmt.font_id, digit)).fold(0.0, f32::max));
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            let (gutter, _) = ui.allocate_exact_size(egui::vec2((digit_width * digits as f32).ceil(), line_h), egui::Sense::hover());
            let (code, galley) = sc.code(ui, code_job(lang, text, p), p.text);
            let mut starts_line = true;
            let mut number = 1;
            for row in &galley.rows {
                if starts_line {
                    let job = LayoutJob::single_section(number.to_string(), num_fmt.clone());
                    let label = ui.fonts_mut(|fonts| fonts.layout_job(job));
                    let at = egui::pos2(gutter.right() - label.size().x, code.rect.top() + row.pos.y);
                    ui.painter().galley(at, label, p.text2);
                    number += 1;
                }
                starts_line = row.ends_with_newline;
            }
        });
    });
    let id = ui.scope_id().with(("code-copy", sc.unit, text.len()));
    copy_button(ui, p, frame.response.rect, text, id);
}

/// Screenshots: draw every copy button as if the pointer were over its block.
pub(crate) const FORCE_COPY_BUTTONS: &str = "force-copy-buttons";

/// The width of the `Copy` button (a small quiet button, caption text).
pub(crate) fn copy_width(ui: &egui::Ui) -> f32 {
    let g = ui.fonts_mut(|f| f.layout_no_wrap("Copied".to_owned(), theme::ui(yaac_core::design::text::CAPTION.size), Color32::WHITE));
    g.size().x + yaac_core::design::control::PAD_X_SMALL * 2.0
}

/// `Copy` at the top right of `block`, 8 in from its corner: a small quiet button (24 high,
/// caption text, hover fill), shown while the pointer is over the block or while it has
/// keyboard focus (it is always in the focus order); reads "Copied" for a moment after use.
pub(crate) fn copy_button(ui: &mut egui::Ui, p: &Palette, block: egui::Rect, text: &str, id: egui::Id) {
    let _ = copy_button_box(ui, p, block, text, id);
}

pub(crate) fn copy_button_box(ui: &mut egui::Ui, p: &Palette, block: egui::Rect, text: &str, id: egui::Id) -> Option<crate::ux::Painted> {
    use yaac_core::design::{control, space, text as tx};
    const SHOWN_FOR: f64 = 1.5;
    let now = ui.input(|i| i.time);
    let copied_at: Option<f64> = ui.data(|d| d.get_temp(id));
    let copied = copied_at.is_some_and(|t| now - t < SHOWN_FOR);
    let label = if copied { "Copied" } else { "Copy" };
    let size = egui::vec2(copy_width(ui), control::HEIGHT_SMALL);
    let rect = egui::Rect::from_min_size(egui::pos2(block.right() - size.x - space::S, block.top() + space::S), size);
    let resp = crate::ux::interact(ui, rect, id, egui::Sense::click());
    let force = ui.data(|d| d.get_temp::<bool>(egui::Id::unique(FORCE_COPY_BUTTONS))).unwrap_or(false);
    let show = force || copied || resp.has_focus() || ui.rect_contains_pointer(block);
    if resp.clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now));
        // One repaint when "Copied" should read "Copy" again.
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(SHOWN_FOR));
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if !show {
        return None;
    }
    let st = crate::ux::interaction(&resp);
    let fill = if st.pressed { Some(p.pressed) } else if st.hovered { Some(p.hover) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, yaac_core::design::radius::CONTROL, f);
    }
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), theme::ui(tx::CAPTION.size), p.text2));
    let at = egui::pos2(rect.left() + control::PAD_X_SMALL, rect.center().y - g.size().y / 2.0);
    let ink = egui::Rect::from_min_size(at, g.size());
    ui.painter().galley(at, g, p.text2);
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect, p.focus);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    Some(crate::ux::Painted { visual: rect, hit: rect, text: Some(ink) })
}

/// The width paragraphs and headings take laid out on one line each, as [`show`] would draw
/// them; `None` when the blocks hold something drawn to the full width (code, a table, a list,
/// a quote). A user's bubble hugs a short message with it (D155).
pub(crate) fn natural_width(ui: &egui::Ui, blocks: &[&Block], p: &Palette, font_size: f32) -> Option<f32> {
    let font = theme::ui(font_size);
    let mut w: f32 = 0.0;
    for b in blocks {
        let job = match b {
            Block::Para(s) => job_for(s, &font, p.text, f32::INFINITY),
            Block::Heading(level, s) => {
                let size = match level {
                    1 => font_size + 5.0,
                    2 => font_size + 3.0,
                    _ => font_size + 1.0,
                };
                job_for(s, &theme::bold(size), p.text, f32::INFINITY)
            }
            Block::Rule => continue,
            _ => return None,
        };
        let g = ui.fonts_mut(|f| f.layout_job(job));
        w = w.max(g.size().x);
    }
    Some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_language_and_prose_fences_keep_regular_monospace_in_plain_ink() {
        let text = "Ações do aviso de budget (Edit budget, Review usage)\nConstrução\nNão iniciou";
        for p in [Palette::DARK, Palette::LIGHT] {
            for lang in ["", "quote", "text", "plaintext", "unknown-lexer"] {
                let code = code_job(lang, text, &p);
                assert_eq!(code.text, text);
                assert_eq!(code.sections.len(), 1, "{lang:?}");
                let format = &code.sections[0].format;
                assert_eq!(format.color, p.text);
                assert_eq!(format.font_id, theme::mono(yaac_core::design::text::MONO.size));
                assert!(!format.italics);
            }
        }
    }

    #[test]
    fn supported_fences_keep_unicode_identifiers_and_strings_intact() {
        // Also cover a decomposed accent and an escaped quote inside a string.
        let p = Palette::DARK;
        for (lang, line, expected) in [
            ("rust", "let Ações = \"construção\"; // Não", [("let", p.code_keyword), ("Ações", p.code_type), ("\"construção\"", p.code_string), ("// Não", p.code_comment)]),
            ("ts", "const Construc\u{327}ão = 'Não\\''; // revisão", [("const", p.code_keyword), ("Construc\u{327}ão", p.code_type), ("'Não\\''", p.code_string), ("// revisão", p.code_comment)]),
            ("bash", "if Ações=\"Não\" # revisão", [("if", p.code_keyword), ("Ações", p.code_type), ("\"Não\"", p.code_string), ("# revisão", p.code_comment)]),
        ] {
            let code = code_job(lang, line, &p);
            assert_eq!(code.text, line);
            for (token, ink) in expected {
                assert!(code.sections.iter().any(|s| s.format.color == ink
                    && &code.text[s.byte_range.start.0..s.byte_range.end.0] == token), "{lang}: {token:?}");
            }
        }
    }

    #[test]
    fn what_the_user_typed_keeps_its_line_breaks() {
        // One Enter is a line break in a user's message (D157); markdown would join the lines.
        let text = "first line\nsecond line\n\nnew paragraph\n- a\n- b";
        let typed = parse_typed(text);
        assert!(matches!(&typed[0], Block::Para(s) if spans_text(s) == "first line\nsecond line"));
        assert!(matches!(&typed[1], Block::Para(s) if spans_text(s) == "new paragraph"));
        assert!(matches!(&typed[2], Block::Item { .. }), "lists still work");
        // An agent's markdown still joins soft breaks into the paragraph.
        assert!(matches!(&parse(text)[0], Block::Para(s) if spans_text(s) == "first line second line"));
    }

    #[test]
    fn a_table_is_a_table_not_its_cells_run_together() {
        // The shape of the message that showed as one run-on paragraph.
        let md = "**Checked:**\n\n| Item | Status |\n|---|---|\n| Host C: | **40 GB free**. The compaction worked |\n| Git | healthy, origin at `df88f4aa31` |\n\nAfter the table.";
        let b = parse(md);
        assert!(matches!(&b[0], Block::Para(_)));
        let Block::Table { head, rows } = &b[1] else { panic!("a table, got {:?}", b[1]) };
        assert_eq!(head.iter().map(|c| spans_text(c)).collect::<Vec<_>>(), ["Item", "Status"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(spans_text(&rows[0][0]), "Host C:");
        assert_eq!(spans_text(&rows[0][1]), "40 GB free. The compaction worked");
        assert!(rows[0][1][0].bold, "inline formatting kept inside a cell");
        assert!(rows[1][1].iter().any(|s| s.code && s.text == "df88f4aa31"));
        assert!(matches!(&b[2], Block::Para(s) if spans_text(s) == "After the table."), "text after the table is its own paragraph");
        // One part per cell, header first, in reading order.
        let parts = plain_parts(&b.iter().collect::<Vec<_>>());
        assert_eq!(parts[1..7], ["Item", "Status", "Host C:", "40 GB free. The compaction worked", "Git", "healthy, origin at df88f4aa31"]);
    }

    #[test]
    fn parses_blocks() {
        let b = parse("# Title\n\nSome **bold** and `code`.\n\n1. one\n2. two\n\n```rust\nlet a = 1;\n```\n");
        assert!(matches!(&b[0], Block::Heading(1, _)));
        assert!(matches!(&b[1], Block::Para(s) if s.iter().any(|x| x.bold) && s.iter().any(|x| x.code)));
        assert!(matches!(&b[2], Block::Item { marker, .. } if marker == "1."));
        assert!(matches!(&b[3], Block::Item { marker, .. } if marker == "2."));
        assert!(matches!(&b[4], Block::Code { lang, text } if lang == "rust" && text == "let a = 1;"));
    }

    fn text_of(b: &[Block]) -> Vec<String> {
        b.iter()
            .map(|x| match x {
                Block::Para(s) => s.iter().map(|s| s.text.as_str()).collect::<String>(),
                Block::Code { text, .. } => format!("code:{text}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn text_with_angle_brackets_is_text_never_code_and_never_dropped() {
        // An HTML-like block (a harness tag left in a message) was dropped before; a paste
        // wrapper is not a code block.
        let b = parse("<task-notification>\n<task-id>x</task-id>\n</task-notification>\n\nafter");
        assert_eq!(text_of(&b), vec!["<task-notification>\n<task-id>x</task-id>\n</task-notification>".to_owned(), "after".to_owned()]);
        let b = parse("is a < b? use Vec<String> and <T> here");
        assert_eq!(text_of(&b), vec!["is a < b? use Vec<String> and <T> here".to_owned()]);
        let b = parse("<pasted_content id=\"6de6\">\nalpha\n</pasted_content id=\"6de6\">\n\nMy sentence");
        assert!(b.iter().all(|x| matches!(x, Block::Para(_))));
    }

    #[test]
    fn streaming_reparses_only_the_tail_and_matches_the_exact_parse() {
        let full = "First paragraph.\n\n```\nfn x() {}\n\nstill code\n```\n\nThird paragraph with **bold** text.";
        let mut p = Parsed::default();
        let mut stable_ends = Vec::new();
        for end in (1..=full.len()).filter(|&i| full.is_char_boundary(i)) {
            p.update(&full[..end], false);
            stable_ends.push(p.stable_end);
        }
        // The stable prefix only grows, and never splits inside the fence.
        assert!(stable_ends.windows(2).all(|w| w[0] <= w[1]));
        let fence_start = full.find("```").unwrap();
        let fence_end = full.rfind("```").unwrap();
        assert!(stable_ends.iter().all(|&s| s <= fence_start || s > fence_end));
        let streamed: Vec<Block> = p.blocks().cloned().collect();
        p.update(full, true);
        let exact: Vec<Block> = p.blocks().cloned().collect();
        assert_eq!(streamed, exact);
        assert_eq!(exact, parse(full));
    }
}
