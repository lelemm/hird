//! A text selection that runs across the transcript (docs/design/screens.md, "Text can be
//! selected and copied").
//!
//! The transcript is a sequence of **units** in reading order — one per message, activity
//! line, file diff, or card — and each unit is drawn as one or more **parts** (a paragraph, a
//! list item, a code block, a diff line). A position is a unit, a part, and a character offset
//! in that part's text. Because units are identified by the transcript's own item order, not
//! by what happens to be on screen, a selection survives scrolling the virtualised list: a unit
//! that scrolled out of view still contributes its text when the selection is copied.
//!
//! Copying joins parts of one unit with a newline and units with a blank line; a code block is
//! one part, kept verbatim.

use std::collections::BTreeMap;

/// A unit's place in reading order: the transcript item's index, then a sub-index (a file of
/// a file change; [`Unit::END_OF_TURN`] for the summary line after a turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Unit {
    /// Index of the item in the transcript.
    pub item: usize,
    /// Sub-index within the item.
    pub sub: usize,
}

impl Unit {
    /// The sub-index of the summary line that ends a turn.
    pub const END_OF_TURN: usize = usize::MAX;

    /// A unit.
    pub fn new(item: usize, sub: usize) -> Self {
        Self { item, sub }
    }
}

/// A position: unit, part, character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextPos {
    /// The unit.
    pub unit: Unit,
    /// The part within the unit.
    pub part: usize,
    /// Character offset in the part's text (not bytes).
    pub ch: usize,
}

impl TextPos {
    /// A position.
    pub fn new(unit: Unit, part: usize, ch: usize) -> Self {
        Self { unit, part, ch }
    }
}

/// A selection: where the drag started, and where it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// Where it started.
    pub anchor: TextPos,
    /// Where it ends (follows the pointer).
    pub focus: TextPos,
}

impl Selection {
    /// A caret at `p` (nothing selected yet).
    pub fn at(p: TextPos) -> Self {
        Self { anchor: p, focus: p }
    }

    /// Start and end in reading order.
    pub fn ordered(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.focus { (self.anchor, self.focus) } else { (self.focus, self.anchor) }
    }

    /// Nothing selected.
    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    /// Whether the selection covers part of `unit`.
    pub fn touches(&self, unit: Unit) -> bool {
        let (a, b) = self.ordered();
        !self.is_empty() && a.unit <= unit && unit <= b.unit
    }

    /// The selected characters of one part whose text is `len` characters long, as a
    /// half-open range, or `None` when none of it is selected.
    pub fn range_in(&self, unit: Unit, part: usize, len: usize) -> Option<(usize, usize)> {
        if self.is_empty() {
            return None;
        }
        let (a, b) = self.ordered();
        let here = (unit, part);
        if here < (a.unit, a.part) || here > (b.unit, b.part) {
            return None;
        }
        let start = if here == (a.unit, a.part) { a.ch.min(len) } else { 0 };
        let end = if here == (b.unit, b.part) { b.ch.min(len) } else { len };
        // A part between the ends with no characters still counts (an empty line).
        (start < end || (start == end && here != (a.unit, a.part) && here != (b.unit, b.part))).then_some((start, end))
    }
}

/// The text of the units a selection may cover, in reading order: each unit's parts.
pub type Texts = BTreeMap<Unit, Vec<String>>;

fn slice_chars(s: &str, start: usize, end: usize) -> String {
    s.chars().skip(start).take(end.saturating_sub(start)).collect()
}

/// The selection as plain text: parts of a unit joined by a newline, units by a blank line.
/// `texts` must hold every unit between the ends (more is fine).
pub fn copy_text(sel: &Selection, texts: &Texts) -> String {
    if sel.is_empty() {
        return String::new();
    }
    let (a, b) = sel.ordered();
    let mut units = Vec::new();
    for (unit, parts) in texts.range(a.unit..=b.unit) {
        let mut out = Vec::new();
        for (i, text) in parts.iter().enumerate() {
            let len = text.chars().count();
            if let Some((s, e)) = sel.range_in(*unit, i, len) {
                out.push(slice_chars(text, s, e));
            }
        }
        if !out.is_empty() {
            units.push(out.join("\n"));
        }
    }
    units.join("\n\n")
}

/// Whether `c` belongs to a word for double-click selection: letters and digits of any script,
/// combining marks (an accent typed as its own code point), and `_`, so an identifier is one
/// word, as in a code editor.
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_combining_mark(c)
}

fn is_combining_mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

#[derive(PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Newline,
    Other,
}

fn class(c: char) -> Class {
    if c == '\n' || c == '\r' {
        Class::Newline
    } else if is_word_char(c) {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Other
    }
}

/// The word under the character at `at` (a character index, not a caret), as a half-open
/// character range: the run of word characters around it, or the run of spaces or of other
/// punctuation when that is what was clicked. Past the end of a line it takes the line's last
/// run; on an empty line it is empty.
pub fn word_at(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let mut i = at.min(chars.len() - 1);
    if class(chars[i]) == Class::Newline {
        if i > 0 && class(chars[i - 1]) != Class::Newline {
            i -= 1;
        } else {
            return (i, i);
        }
    }
    let k = class(chars[i]);
    let mut start = i;
    while start > 0 && class(chars[start - 1]) == k {
        start -= 1;
    }
    let mut end = i + 1;
    while end < chars.len() && class(chars[end]) == k {
        end += 1;
    }
    (start, end)
}

/// What a triple click selects in one part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// Prose, a list item, a table cell: the paragraph — the lines around the click up to a
    /// blank line or the part's ends. A markdown paragraph or list item is a whole part.
    Paragraph,
    /// A code block: the one line.
    Line,
}

/// The paragraph or line around the character at `at`, as a half-open character range
/// without the line breaks that bound it.
pub fn block_at(text: &str, at: usize, block: Block) -> (usize, usize) {
    // Lines as character ranges.
    let mut lines = Vec::new();
    let mut start = 0;
    let mut n = 0;
    for c in text.chars() {
        if c == '\n' {
            lines.push((start, n));
            start = n + 1;
        }
        n += 1;
    }
    lines.push((start, n));
    let at = at.min(n);
    let i = lines.iter().position(|&(_, e)| at <= e).unwrap_or(lines.len() - 1);
    let blank = |l: usize| {
        let (s, e) = lines[l];
        text.chars().skip(s).take(e - s).all(char::is_whitespace)
    };
    let (first, last) = match block {
        Block::Line => (i, i),
        Block::Paragraph if blank(i) => (i, i),
        Block::Paragraph => {
            let mut first = i;
            while first > 0 && !blank(first - 1) {
                first -= 1;
            }
            let mut last = i;
            while last + 1 < lines.len() && !blank(last + 1) {
                last += 1;
            }
            (first, last)
        }
    };
    // Without a trailing carriage return.
    let end = lines[last].1;
    let end = if end > lines[first].0 && text.chars().nth(end - 1) == Some('\r') { end - 1 } else { end };
    (lines[first].0, end)
}

/// Counts the presses of a double or triple click, at the press (so a double click can go on
/// into a drag by words). A press counts on from the previous one when it comes within `delay`
/// seconds of the previous click's release and within `slop` points of it; a drag in between
/// starts over.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clicks {
    count: u32,
    last: Option<(f64, [f32; 2])>,
}

impl Clicks {
    /// A press at time `t` and position `p`: 1, 2 (double) or 3 (triple, and on).
    pub fn press(&mut self, t: f64, p: [f32; 2], delay: f64, slop: f32) -> u32 {
        let near = self.last.is_some_and(|(lt, lp)| t - lt < delay && (lp[0] - p[0]).hypot(lp[1] - p[1]) <= slop);
        self.count = if near { (self.count + 1).min(3) } else { 1 };
        self.last = None;
        self.count
    }

    /// The button was released at `t`, `p`; `click` is false when the press became a drag.
    pub fn release(&mut self, t: f64, p: [f32; 2], click: bool) {
        self.last = click.then_some((t, p));
        if !click {
            self.count = 0;
        }
    }
}

/// The drag that makes a selection, independent of any toolkit: a press on text starts it,
/// moving extends it, and a press that never moved is a click (it selects nothing and leaves
/// the click to whatever is under it — a link, an activity line, a button). A double or triple
/// click selects a word or paragraph at once ([`Drag::press_unit`]); dragging on from there
/// extends by whole words or paragraphs. Shift and a press extend the selection there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drag {
    /// The selection, if any.
    pub selection: Option<Selection>,
    dragging: bool,
    /// The word or paragraph a double or triple click selected, while its drag lasts.
    unit: Option<(TextPos, TextPos)>,
}

impl Drag {
    /// The transcript items (positions) this drag refers to.
    pub fn items(&self) -> impl Iterator<Item = usize> {
        let s = self.selection.map(|s| [s.anchor.unit.item, s.focus.unit.item]);
        let u = self.unit.map(|(a, b)| [a.unit.item, b.unit.item]);
        s.into_iter().chain(u).flatten()
    }

    /// Preserve the selected text positions when the transcript's items move.
    pub fn remap_items(&mut self, index: impl Fn(usize) -> Option<usize>) {
        let remap = |mut pos: TextPos| {
            pos.unit.item = index(pos.unit.item)?;
            Some(pos)
        };
        self.selection = self.selection.and_then(|s| Some(Selection {
            anchor: remap(s.anchor)?,
            focus: remap(s.focus)?,
        }));
        self.unit = self.unit.and_then(|(start, end)| Some((remap(start)?, remap(end)?)));
        if self.selection.is_none() {
            self.dragging = false;
        }
    }

    /// A press. `on_text` is the position under the pointer, if it is over selectable text.
    /// A press elsewhere clears the selection.
    pub fn press(&mut self, on_text: Option<TextPos>) {
        self.selection = on_text.map(Selection::at);
        self.dragging = on_text.is_some();
        self.unit = None;
    }

    /// A double or triple click on text: select `start..end` (a word or a paragraph) and keep
    /// it while the drag goes on by the same units.
    pub fn press_unit(&mut self, start: TextPos, end: TextPos) {
        self.selection = Some(Selection { anchor: start, focus: end });
        self.dragging = true;
        self.unit = Some((start, end));
    }

    /// Shift and a press at `p`: the selection now ends at `p`, its anchor kept, and a drag
    /// goes on from there. Without a selection it is an ordinary press.
    pub fn shift_press(&mut self, p: TextPos) {
        match &mut self.selection {
            Some(s) => {
                s.focus = p;
                self.dragging = true;
                self.unit = None;
            }
            None => self.press(Some(p)),
        }
    }

    /// The pointer moved to `p` (the nearest text position) while pressed.
    pub fn moved(&mut self, p: TextPos) {
        self.moved_by(p, (p, p));
    }

    /// [`Drag::moved`] with the word or paragraph under the pointer, `start..end` around `p`.
    pub fn moved_by(&mut self, p: TextPos, (start, end): (TextPos, TextPos)) {
        if !self.dragging {
            return;
        }
        let Some(s) = &mut self.selection else { return };
        match self.unit {
            None => s.focus = p,
            Some((a, b)) => {
                *s = if start < a {
                    Selection { anchor: b, focus: start }
                } else if end > b {
                    Selection { anchor: a, focus: end }
                } else {
                    Selection { anchor: a, focus: b }
                };
            }
        }
    }

    /// Whether the drag goes by words or paragraphs.
    pub fn by_units(&self) -> bool {
        self.dragging && self.unit.is_some()
    }

    /// The button was released.
    pub fn release(&mut self) {
        self.dragging = false;
        self.unit = None;
        if self.selection.is_some_and(|s| s.is_empty()) {
            self.selection = None;
        }
    }

    /// A drag is under way.
    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// Select everything in `first..=last`.
    pub fn select(&mut self, from: TextPos, to: TextPos) {
        self.selection = Some(Selection { anchor: from, focus: to });
        self.dragging = false;
        self.unit = None;
    }

    /// Forget the selection (the thread changed, Escape).
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts() -> Texts {
        let mut t = Texts::new();
        // A user message (two paragraphs), an activity line, a code-bearing prose item, a diff.
        t.insert(Unit::new(0, 0), vec!["Why does decode() drop the last frame?".into(), "It happens on every run.".into()]);
        t.insert(Unit::new(1, 0), vec!["Ran cargo test -p hird-protocol · passed".into()]);
        t.insert(Unit::new(2, 0), vec!["The length prefix counts the kind byte.".into(), "let kind = buf[0];\n    let len = 4;".into(), "That is the fix.".into()]);
        t.insert(Unit::new(3, 1), vec!["Edited src/frame.rs".into()]);
        t
    }

    fn pos(item: usize, part: usize, ch: usize) -> TextPos {
        TextPos::new(Unit::new(item, 0), part, ch)
    }

    #[test]
    fn copy_table() {
        let cases: &[(&str, TextPos, TextPos, &str)] = &[
            ("inside one part", pos(0, 0, 4), pos(0, 0, 8), "does"),
            ("backwards drag is the same", pos(0, 0, 8), pos(0, 0, 4), "does"),
            ("across two parts of one unit", pos(0, 0, 30), pos(0, 1, 2), "t frame?\nIt"),
            (
                "middle of one message to the middle of another two items down",
                pos(0, 1, 11),
                pos(2, 0, 10),
                "on every run.\n\nRan cargo test -p hird-protocol · passed\n\nThe length",
            ),
            ("a code block in the middle is kept verbatim", pos(2, 0, 29), pos(2, 2, 4), "kind byte.\nlet kind = buf[0];\n    let len = 4;\nThat"),
            ("to the end of the transcript", TextPos::new(Unit::new(2, 0), 2, 12), TextPos::new(Unit::new(3, 1), 0, 6), "fix.\n\nEdited"),
            ("nothing", pos(1, 0, 3), pos(1, 0, 3), ""),
        ];
        for (name, a, b, want) in cases {
            let s = Selection { anchor: *a, focus: *b };
            assert_eq!(copy_text(&s, &texts()), *want, "{name}");
        }
    }

    #[test]
    fn ranges_for_painting() {
        let s = Selection { anchor: pos(0, 1, 3), focus: pos(2, 1, 5) };
        assert_eq!(s.range_in(Unit::new(0, 0), 0, 10), None, "before the start");
        assert_eq!(s.range_in(Unit::new(0, 0), 1, 10), Some((3, 10)));
        assert_eq!(s.range_in(Unit::new(1, 0), 0, 7), Some((0, 7)), "whole unit between the ends");
        assert_eq!(s.range_in(Unit::new(2, 0), 1, 9), Some((0, 5)));
        assert_eq!(s.range_in(Unit::new(2, 0), 2, 9), None, "after the end");
        assert!(s.touches(Unit::new(1, 0)) && !s.touches(Unit::new(3, 1)));
        assert_eq!(s.range_in(Unit::new(1, 0), 3, 0), Some((0, 0)), "an empty line between the ends is kept");
    }

    #[test]
    fn units_scrolled_out_of_view_still_copy() {
        // The texts come from the transcript's items, not from what is drawn: a unit that is
        // not on screen is just another entry.
        let mut t = texts();
        for i in 10..200 {
            t.insert(Unit::new(i, 0), vec![format!("line {i}")]);
        }
        let s = Selection { anchor: pos(0, 0, 0), focus: TextPos::new(Unit::new(199, 0), 0, 8) };
        let c = copy_text(&s, &t);
        assert!(c.starts_with("Why does"));
        assert!(c.contains("\n\nline 100\n\n"));
        assert!(c.ends_with("line 199"));
    }

    #[test]
    fn a_press_without_a_move_is_a_click_not_a_selection() {
        let mut d = Drag::default();
        d.press(Some(pos(1, 0, 4)));
        d.release();
        assert_eq!(d.selection, None);
        d.press(Some(pos(0, 0, 4)));
        d.moved(pos(0, 0, 6));
        d.moved(pos(2, 0, 3));
        d.release();
        assert_eq!(d.selection, Some(Selection { anchor: pos(0, 0, 4), focus: pos(2, 0, 3) }));
        // Moving after release does nothing; a press elsewhere clears.
        d.moved(pos(3, 0, 0));
        assert_eq!(d.selection.unwrap().focus, pos(2, 0, 3));
        d.press(None);
        assert_eq!(d.selection, None);
    }

    #[test]
    fn word_table() {
        // (text, character under the pointer, the word)
        let cases: &[(&str, usize, &str)] = &[
            ("let frame_len = 4;", 6, "frame_len"),
            ("let frame_len = 4;", 4, "frame_len"),
            ("let frame_len = 4;", 12, "frame_len"),
            ("décodé à la main", 2, "décodé"),
            ("cafe\u{301} ouvert", 4, "cafe\u{301}"),
            ("Привет мир", 8, "мир"),
            ("call foo.bar() now", 8, "."),
            ("a  b", 2, "  "),
            ("x == y", 3, "=="),
            ("end of line\nnext", 11, "line"),
            ("one\n\ntwo", 4, ""),
            ("tail", 99, "tail"),
            ("", 0, ""),
        ];
        for (text, at, want) in cases {
            let (s, e) = word_at(text, *at);
            assert_eq!(slice_chars(text, s, e), *want, "{text:?} at {at}");
        }
    }

    #[test]
    fn paragraph_and_line_table() {
        let prose = "First para line one\nline two.\n\nSecond para.\n\n\nThird.";
        let code = "fn main() {\n    let x = 1;\n}";
        let cases: &[(&str, usize, Block, &str)] = &[
            (prose, 3, Block::Paragraph, "First para line one\nline two."),
            (prose, 22, Block::Paragraph, "First para line one\nline two."),
            (prose, 33, Block::Paragraph, "Second para."),
            (prose, 999, Block::Paragraph, "Third."),
            (prose, 30, Block::Paragraph, ""),
            ("- an item that wraps onto many lines", 10, Block::Paragraph, "- an item that wraps onto many lines"),
            (code, 15, Block::Line, "    let x = 1;"),
            (code, 0, Block::Line, "fn main() {"),
            (code, 27, Block::Line, "}"),
            (code, 26, Block::Line, "    let x = 1;"),
            ("a\r\nb", 0, Block::Line, "a"),
            (code, 15, Block::Paragraph, code),
        ];
        for (text, at, block, want) in cases {
            let (s, e) = block_at(text, *at, *block);
            assert_eq!(slice_chars(text, s, e), *want, "{text:?} at {at} by {block:?}");
        }
    }

    #[test]
    fn presses_count_double_and_triple_clicks() {
        let mut c = Clicks::default();
        let (d, slop) = (0.3, 6.0);
        assert_eq!(c.press(0.0, [10.0, 10.0], d, slop), 1);
        c.release(0.05, [10.0, 10.0], true);
        assert_eq!(c.press(0.2, [11.0, 10.0], d, slop), 2);
        c.release(0.25, [11.0, 10.0], true);
        assert_eq!(c.press(0.4, [11.0, 11.0], d, slop), 3);
        c.release(0.45, [11.0, 11.0], true);
        assert_eq!(c.press(0.5, [11.0, 11.0], d, slop), 3, "and on");
        c.release(0.55, [11.0, 11.0], true);
        assert_eq!(c.press(1.5, [11.0, 11.0], d, slop), 1, "too slow");
        c.release(1.55, [11.0, 11.0], true);
        assert_eq!(c.press(1.6, [40.0, 11.0], d, slop), 1, "too far");
        c.release(1.7, [80.0, 11.0], false);
        assert_eq!(c.press(1.75, [80.0, 11.0], d, slop), 1, "after a drag");
    }

    #[test]
    fn a_double_click_drag_goes_by_words_and_keeps_the_first() {
        let mut d = Drag::default();
        let w = (pos(0, 0, 4), pos(0, 0, 8));
        d.press_unit(w.0, w.1);
        assert_eq!(d.selection, Some(Selection { anchor: w.0, focus: w.1 }));
        // Forward into a later word: from the clicked word's start to that word's end.
        d.moved_by(pos(0, 0, 15), (pos(0, 0, 13), pos(0, 0, 18)));
        assert_eq!(d.selection, Some(Selection { anchor: w.0, focus: pos(0, 0, 18) }));
        // Back before it: from the clicked word's end to the earlier word's start.
        d.moved_by(pos(0, 0, 1), (pos(0, 0, 0), pos(0, 0, 3)));
        assert_eq!(d.selection, Some(Selection { anchor: w.1, focus: pos(0, 0, 0) }));
        // Inside it again: just the word.
        d.moved_by(pos(0, 0, 5), w);
        assert_eq!(d.selection, Some(Selection { anchor: w.0, focus: w.1 }));
        d.release();
        assert_eq!(d.selection, Some(Selection { anchor: w.0, focus: w.1 }), "kept after release");
        // Shift and a press extends from the anchor, by characters.
        d.shift_press(pos(2, 0, 3));
        d.release();
        assert_eq!(d.selection, Some(Selection { anchor: w.0, focus: pos(2, 0, 3) }));
        // Shift-press with nothing selected is a plain press.
        d.clear();
        d.shift_press(pos(1, 0, 2));
        d.moved(pos(1, 0, 5));
        assert_eq!(d.selection, Some(Selection { anchor: pos(1, 0, 2), focus: pos(1, 0, 5) }));
    }
}
