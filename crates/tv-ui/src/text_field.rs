//! A single-line text field: typing, caret, selection, word jumps, clipboard
//! and undo. The caret doesn't blink, because blinking needs a timer, and the app
//! uses no CPU while idle.

use crate::canvas::{Align, Canvas, FontRole, TextStyle};
use crate::geometry::{Point, Rect};
use crate::input::{Event, Key, MouseButton};
use crate::theme::Theme;

const MAX_CHARS: usize = 2000;
const MAX_UNDO: usize = 100;
const PADDING: f32 = 6.0;
const STYLE: TextStyle = TextStyle::new(FontRole::Ui, Align::Left);

/// What a field needs its owner to do after handling input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldResponse {
    pub redraw: bool,
    pub changed: bool,
    /// Enter was pressed. `true` in the tuple means Shift was held.
    pub submitted: Option<bool>,
    pub cancelled: bool,
    /// Text to put on the clipboard.
    pub copy: Option<String>,
    /// The owner should read the clipboard and call [`TextField::insert`].
    pub wants_paste: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TextField {
    text: String,
    /// Byte offsets, always on character boundaries.
    cursor: usize,
    anchor: usize,
    undo: Vec<(String, usize)>,
    scroll: f32,
    dragging: bool,
    /// Room kept clear at the right end, for a button drawn in the box.
    trailing: f32,
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// What a double-click selects a run of: word characters, spaces, or anything
/// else, such as `--` or `/`.
#[derive(PartialEq)]
enum CharKind {
    Word,
    Space,
    Other,
}

fn char_kind(character: char) -> CharKind {
    if is_word_char(character) {
        CharKind::Word
    } else if character.is_whitespace() {
        CharKind::Space
    } else {
        CharKind::Other
    }
}

/// The run of characters of one kind that the character at byte `index` of
/// `text` is in, which a double-click selects.
pub fn run_around(text: &str, index: usize) -> std::ops::Range<usize> {
    let Some(kind) = text[index..].chars().next().map(char_kind) else {
        return index..index;
    };
    let mut start = index;
    while let Some(before) = text[..start].chars().next_back() {
        if char_kind(before) != kind {
            break;
        }
        start -= before.len_utf8();
    }
    let mut end = index;
    while let Some(after) = text[end..].chars().next() {
        if char_kind(after) != kind {
            break;
        }
        end += after.len_utf8();
    }
    start..end
}

impl TextField {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces all the text, leaving the caret at the end.
    pub fn set_text(&mut self, text: &str) {
        self.remember();
        self.text = clean(text);
        self.cursor = self.text.len();
        self.anchor = self.cursor;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Keeps `width` at the box's right end clear of text, for a button its
    /// owner draws there.
    pub fn set_trailing(&mut self, width: f32) {
        self.trailing = width.max(0.0);
    }

    pub fn selection(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    fn remember(&mut self) {
        if self.undo.last().map(|(text, _)| text) != Some(&self.text) {
            self.undo.push((self.text.clone(), self.cursor));
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
    }

    fn delete_selection(&mut self) -> bool {
        let range = self.selection();
        if range.is_empty() {
            return false;
        }
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = range.start;
        true
    }

    /// Inserts text at the caret, replacing any selection. Line breaks become
    /// spaces, because the field holds one line. Returns whether anything changed.
    pub fn insert(&mut self, text: &str) -> bool {
        let cleaned = clean(text);
        let selected_chars = self.selected_text().chars().count();
        let room = (MAX_CHARS + selected_chars).saturating_sub(self.text.chars().count());
        let allowed: String = cleaned.chars().take(room).collect();
        if allowed.is_empty() && selected_chars == 0 {
            return false;
        }
        self.remember();
        self.delete_selection();
        self.text.insert_str(self.cursor, &allowed);
        self.cursor += allowed.len();
        self.anchor = self.cursor;
        true
    }

    fn previous_boundary(&self, from: usize) -> usize {
        self.text[..from]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_boundary(&self, from: usize) -> usize {
        self.text[from..]
            .chars()
            .next()
            .map_or(from, |character| from + character.len_utf8())
    }

    /// Skips back over spaces, then over one word.
    fn previous_word(&self, from: usize) -> usize {
        let mut position = from;
        while position > 0 && !self.char_before(position).is_some_and(is_word_char) {
            position = self.previous_boundary(position);
        }
        while position > 0 && self.char_before(position).is_some_and(is_word_char) {
            position = self.previous_boundary(position);
        }
        position
    }

    /// Skips over one word, then over spaces, the way Windows text boxes do.
    fn next_word(&self, from: usize) -> usize {
        let mut position = from;
        while position < self.text.len() && self.char_at(position).is_some_and(is_word_char) {
            position = self.next_boundary(position);
        }
        while position < self.text.len() && !self.char_at(position).is_some_and(is_word_char) {
            position = self.next_boundary(position);
        }
        position
    }

    fn char_before(&self, position: usize) -> Option<char> {
        self.text[..position].chars().next_back()
    }

    fn char_at(&self, position: usize) -> Option<char> {
        self.text[position..].chars().next()
    }

    fn move_to(&mut self, position: usize, extend: bool) {
        self.cursor = position;
        if !extend {
            self.anchor = position;
        }
    }

    fn handle_key(&mut self, key: Key, ctrl: bool, shift: bool) -> FieldResponse {
        let mut response = FieldResponse {
            redraw: true,
            ..FieldResponse::default()
        };
        let collapsed = self.selection().is_empty();
        match key {
            Key::Left if !shift && !collapsed => {
                let start = self.selection().start;
                self.move_to(start, false);
            }
            Key::Right if !shift && !collapsed => {
                let end = self.selection().end;
                self.move_to(end, false);
            }
            Key::Left => {
                let target = if ctrl {
                    self.previous_word(self.cursor)
                } else {
                    self.previous_boundary(self.cursor)
                };
                self.move_to(target, shift);
            }
            Key::Right => {
                let target = if ctrl {
                    self.next_word(self.cursor)
                } else {
                    self.next_boundary(self.cursor)
                };
                self.move_to(target, shift);
            }
            Key::Home => self.move_to(0, shift),
            Key::End => self.move_to(self.text.len(), shift),
            Key::Backspace => {
                self.remember();
                if !self.delete_selection() && self.cursor > 0 {
                    let start = if ctrl {
                        self.previous_word(self.cursor)
                    } else {
                        self.previous_boundary(self.cursor)
                    };
                    self.text.replace_range(start..self.cursor, "");
                    self.move_to(start, false);
                }
                response.changed = true;
            }
            Key::Delete => {
                self.remember();
                if !self.delete_selection() && self.cursor < self.text.len() {
                    let end = if ctrl {
                        self.next_word(self.cursor)
                    } else {
                        self.next_boundary(self.cursor)
                    };
                    self.text.replace_range(self.cursor..end, "");
                }
                response.changed = true;
            }
            Key::Enter => response.submitted = Some(shift),
            Key::Escape => response.cancelled = true,
            Key::Char('A') if ctrl => self.select_all(),
            Key::Char('C') if ctrl => {
                if !collapsed {
                    response.copy = Some(self.selected_text().to_string());
                }
            }
            Key::Char('X') if ctrl => {
                if !collapsed {
                    response.copy = Some(self.selected_text().to_string());
                    self.remember();
                    self.delete_selection();
                    response.changed = true;
                }
            }
            Key::Char('V') if ctrl => response.wants_paste = true,
            Key::Char('Z') if ctrl => {
                if let Some((text, cursor)) = self.undo.pop() {
                    self.text = text;
                    self.cursor = cursor.min(self.text.len());
                    self.anchor = self.cursor;
                    response.changed = true;
                }
            }
            _ => return FieldResponse::default(),
        }
        response
    }

    /// Places the caret at the character boundary closest to `x`.
    fn position_at(&self, x: f32, canvas: &mut dyn Canvas, rect: Rect) -> usize {
        let target = x - rect.left - PADDING + self.scroll;
        let mut best = (0usize, f32::MAX);
        let mut boundaries: Vec<usize> = self.text.char_indices().map(|(index, _)| index).collect();
        boundaries.push(self.text.len());
        for boundary in boundaries {
            let distance = (canvas.text_width(&self.text[..boundary], FontRole::Ui) - target).abs();
            if distance < best.1 {
                best = (boundary, distance);
            }
        }
        best.0
    }

    /// Where the character under `x` starts. Past the end, that's the last one.
    fn char_under(&self, x: f32, canvas: &mut dyn Canvas, rect: Rect) -> usize {
        let target = x - rect.left - PADDING + self.scroll;
        let mut under = 0;
        for (index, _) in self.text.char_indices() {
            if canvas.text_width(&self.text[..index], FontRole::Ui) > target {
                break;
            }
            under = index;
        }
        under
    }

    fn run_around(&self, index: usize) -> std::ops::Range<usize> {
        run_around(&self.text, index)
    }

    /// Handles input. Mouse events need the canvas to measure text and the
    /// field's rectangle to know where it is.
    pub fn handle(&mut self, event: Event, canvas: &mut dyn Canvas, rect: Rect) -> FieldResponse {
        match event {
            Event::Char(character) if !character.is_control() => {
                let mut buffer = [0u8; 4];
                let changed = self.insert(character.encode_utf8(&mut buffer));
                FieldResponse {
                    redraw: changed,
                    changed,
                    ..FieldResponse::default()
                }
            }
            Event::KeyDown(key, modifiers) if !modifiers.alt => {
                self.handle_key(key, modifiers.ctrl, modifiers.shift)
            }
            Event::MouseDown(point, MouseButton::Left, modifiers) if rect.contains(point) => {
                let position = self.position_at(point.x, canvas, rect);
                self.move_to(position, modifiers.shift);
                self.dragging = true;
                FieldResponse {
                    redraw: true,
                    ..FieldResponse::default()
                }
            }
            // As in Windows' own text boxes, a double-click selects the word
            // under the pointer, or the spaces or punctuation it's on.
            Event::DoubleClick(point, _) if rect.contains(point) => {
                let range = self.run_around(self.char_under(point.x, canvas, rect));
                self.anchor = range.start;
                self.cursor = range.end;
                // A hand that moves a little while the button is down keeps it.
                self.dragging = false;
                FieldResponse {
                    redraw: true,
                    ..FieldResponse::default()
                }
            }
            Event::MouseMove(point) if self.dragging => {
                let position = self.position_at(point.x, canvas, rect);
                self.move_to(position, true);
                FieldResponse {
                    redraw: true,
                    ..FieldResponse::default()
                }
            }
            Event::MouseUp(..) => {
                self.dragging = false;
                FieldResponse::default()
            }
            _ => FieldResponse::default(),
        }
    }

    /// Draws the field and returns where the caret is, for placing an IME's
    /// composition window there.
    pub fn draw(
        &mut self,
        canvas: &mut dyn Canvas,
        rect: Rect,
        theme: &Theme,
        focused: bool,
        placeholder: &str,
    ) -> Point {
        canvas.fill_rect(rect, if focused { theme.accent } else { theme.border });
        let inner = Rect::new(
            rect.left + 1.0,
            rect.top + 1.0,
            rect.right - 1.0,
            rect.bottom - 1.0,
        );
        canvas.fill_rect(inner, theme.input_background);
        let content = Rect::new(
            inner.left + PADDING - 1.0,
            inner.top,
            (inner.right - PADDING - self.trailing).max(inner.left + PADDING - 1.0),
            inner.bottom,
        );

        // Keep the caret in view by scrolling the text sideways.
        let caret_offset = canvas.text_width(&self.text[..self.cursor], FontRole::Ui);
        if caret_offset - self.scroll > content.width() {
            self.scroll = caret_offset - content.width();
        } else if caret_offset < self.scroll {
            self.scroll = caret_offset;
        }
        let origin = content.left - self.scroll;

        canvas.push_clip(content);
        if self.text.is_empty() {
            if !focused {
                canvas.text(placeholder, content, STYLE, theme.placeholder_text);
            }
        } else {
            let range = self.selection();
            let selected = (focused && !range.is_empty()).then(|| {
                let start = canvas.text_width(&self.text[..range.start], FontRole::Ui);
                let end = canvas.text_width(&self.text[..range.end], FontRole::Ui);
                Rect::new(
                    origin + start,
                    inner.top + 3.0,
                    origin + end,
                    inner.bottom - 3.0,
                )
            });
            if let Some(selected) = selected {
                canvas.fill_rect(selected, theme.text_selection);
            }
            let line = Rect::new(
                origin,
                content.top,
                content.right.max(origin + caret_offset + 1000.0),
                content.bottom,
            );
            canvas.text(&self.text, line, STYLE, theme.primary_text);
            // Text on the selection takes its own color where the theme has one.
            let highlighted = theme.on_highlight(theme.primary_text);
            if let Some(selected) = selected.filter(|_| highlighted != theme.primary_text) {
                canvas.push_clip(selected);
                canvas.text(&self.text, line, STYLE, highlighted);
                canvas.pop_clip();
            }
        }
        let caret_x = (origin + caret_offset).round();
        if focused {
            canvas.fill_rect(
                Rect::new(caret_x, inner.top + 3.0, caret_x + 1.0, inner.bottom - 3.0),
                theme.primary_text,
            );
        }
        canvas.pop_clip();
        Point::new(caret_x, inner.top + 3.0)
    }
}

/// Keeps text to one line, with no control characters.
fn clean(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character == '\n' || character == '\r' || character == '\t' {
                ' '
            } else {
                character
            }
        })
        .filter(|character| !character.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;
    use crate::recording::RecordingCanvas;

    const RECT: Rect = Rect::new(0.0, 0.0, 300.0, 24.0);
    const NONE: Modifiers = Modifiers {
        ctrl: false,
        shift: false,
        alt: false,
    };
    const CTRL: Modifiers = Modifiers {
        ctrl: true,
        shift: false,
        alt: false,
    };
    const SHIFT: Modifiers = Modifiers {
        ctrl: false,
        shift: true,
        alt: false,
    };
    const CTRL_SHIFT: Modifiers = Modifiers {
        ctrl: true,
        shift: true,
        alt: false,
    };

    fn send(field: &mut TextField, event: Event) -> FieldResponse {
        field.handle(event, &mut RecordingCanvas::new(), RECT)
    }

    fn typed(text: &str) -> TextField {
        let mut field = TextField::default();
        for character in text.chars() {
            send(&mut field, Event::Char(character));
        }
        field
    }

    fn key(field: &mut TextField, key: Key, modifiers: Modifiers) -> FieldResponse {
        send(field, Event::KeyDown(key, modifiers))
    }

    #[test]
    fn typing_inserts_at_the_caret() {
        let mut field = typed("hllo");
        key(&mut field, Key::Home, NONE);
        key(&mut field, Key::Right, NONE);
        send(&mut field, Event::Char('e'));
        assert_eq!(field.text(), "hello");
    }

    #[test]
    fn control_characters_are_ignored() {
        let mut field = typed("ab");
        let response = send(&mut field, Event::Char('\u{1}'));
        assert!(!response.changed);
        assert_eq!(field.text(), "ab");
    }

    #[test]
    fn characters_outside_the_basic_plane_are_whole() {
        let mut field = typed("a\u{1F600}b");
        key(&mut field, Key::End, NONE);
        key(&mut field, Key::Left, NONE);
        key(&mut field, Key::Backspace, NONE);
        assert_eq!(field.text(), "ab");
    }

    #[test]
    fn backspace_and_delete_respect_words_with_ctrl() {
        let mut field = typed("error code here");
        key(&mut field, Key::Backspace, CTRL);
        assert_eq!(field.text(), "error code ");
        key(&mut field, Key::Home, NONE);
        key(&mut field, Key::Delete, CTRL);
        assert_eq!(
            field.text(),
            "code ",
            "Ctrl+Delete takes the word and its space"
        );
    }

    #[test]
    fn ctrl_arrows_jump_by_word_like_windows() {
        let mut field = typed("one two three");
        key(&mut field, Key::Home, NONE);
        key(&mut field, Key::Right, CTRL);
        assert_eq!(field.cursor, 4);
        key(&mut field, Key::Right, CTRL);
        assert_eq!(field.cursor, 8);
        key(&mut field, Key::Left, CTRL);
        assert_eq!(field.cursor, 4);
    }

    #[test]
    fn shift_selects_and_typing_replaces_the_selection() {
        let mut field = typed("hello world");
        key(&mut field, Key::Left, CTRL_SHIFT);
        assert_eq!(field.selected_text(), "world");
        send(&mut field, Event::Char('X'));
        assert_eq!(field.text(), "hello X");
    }

    #[test]
    fn arrows_collapse_a_selection_to_its_edge() {
        let mut field = typed("hello");
        field.select_all();
        key(&mut field, Key::Left, NONE);
        assert_eq!((field.cursor, field.anchor), (0, 0));
        field.select_all();
        key(&mut field, Key::Right, NONE);
        assert_eq!((field.cursor, field.anchor), (5, 5));
    }

    #[test]
    fn copy_cut_and_paste() {
        let mut field = typed("abc");
        assert_eq!(key(&mut field, Key::Char('C'), CTRL).copy, None);
        field.select_all();
        assert_eq!(
            key(&mut field, Key::Char('C'), CTRL).copy.as_deref(),
            Some("abc")
        );
        let cut = key(&mut field, Key::Char('X'), CTRL);
        assert_eq!(cut.copy.as_deref(), Some("abc"));
        assert_eq!(field.text(), "");
        assert!(key(&mut field, Key::Char('V'), CTRL).wants_paste);
        field.insert("pasted\r\ntext");
        assert_eq!(field.text(), "pasted  text");
    }

    #[test]
    fn undo_restores_earlier_text() {
        let mut field = typed("ab");
        key(&mut field, Key::Backspace, NONE);
        assert_eq!(field.text(), "a");
        key(&mut field, Key::Char('Z'), CTRL);
        assert_eq!(field.text(), "ab");
    }

    #[test]
    fn enter_submits_and_escape_cancels() {
        let mut field = typed("x");
        assert_eq!(key(&mut field, Key::Enter, NONE).submitted, Some(false));
        assert_eq!(key(&mut field, Key::Enter, SHIFT).submitted, Some(true));
        assert!(key(&mut field, Key::Escape, NONE).cancelled);
    }

    #[test]
    fn length_is_capped() {
        let mut field = TextField::default();
        field.insert(&"x".repeat(MAX_CHARS + 50));
        assert_eq!(field.text().chars().count(), MAX_CHARS);
        assert!(!field.insert("more"));
    }

    #[test]
    fn clicking_places_the_caret_between_characters() {
        let mut field = typed("abcdef");
        // The recording canvas makes each character 7 wide.
        send(
            &mut field,
            Event::MouseDown(
                Point::new(PADDING + 7.0 * 2.0 + 1.0, 10.0),
                MouseButton::Left,
                NONE,
            ),
        );
        assert_eq!(field.cursor, 2);
    }

    /// A double-click, with its press first as Windows sends them, over the
    /// character at `index`. The recording canvas makes each character 7 wide.
    fn double_click(field: &mut TextField, index: usize) -> FieldResponse {
        let point = Point::new(PADDING + 7.0 * index as f32 + 3.0, 10.0);
        send(field, Event::MouseDown(point, MouseButton::Left, NONE));
        send(field, Event::MouseUp(point, MouseButton::Left));
        let response = send(field, Event::DoubleClick(point, NONE));
        send(field, Event::MouseUp(point, MouseButton::Left));
        response
    }

    #[test]
    fn double_clicking_selects_the_word_under_the_pointer() {
        let mut field = typed("error 0x80070005 here");
        assert!(double_click(&mut field, 8).redraw);
        assert_eq!(field.selected_text(), "0x80070005");
        double_click(&mut field, 0);
        assert_eq!(field.selected_text(), "error");
        // Past the end is the last word, as in Windows' text boxes.
        double_click(&mut field, 40);
        assert_eq!(field.selected_text(), "here");
        // Typing replaces it.
        send(&mut field, Event::Char('X'));
        assert_eq!(field.text(), "error 0x80070005 X");
    }

    #[test]
    fn double_clicking_spaces_or_punctuation_selects_that_run() {
        let mut field = typed("a  --regex b");
        double_click(&mut field, 1);
        assert_eq!(field.selected_text(), "  ");
        double_click(&mut field, 3);
        assert_eq!(field.selected_text(), "--");
        let mut empty = TextField::default();
        double_click(&mut empty, 0);
        assert_eq!(empty.selected_text(), "");
    }

    #[test]
    fn moving_after_a_double_click_keeps_the_word() {
        let mut field = typed("one two three");
        let point = Point::new(PADDING + 7.0 * 5.0 + 3.0, 10.0);
        send(&mut field, Event::MouseDown(point, MouseButton::Left, NONE));
        send(&mut field, Event::DoubleClick(point, NONE));
        send(
            &mut field,
            Event::MouseMove(Point::new(point.x + 9.0, 10.0)),
        );
        assert_eq!(field.selected_text(), "two");
    }

    #[test]
    fn a_double_click_elsewhere_is_ignored() {
        let mut field = typed("one two");
        let outside = Point::new(RECT.right + 20.0, 10.0);
        assert_eq!(
            send(&mut field, Event::DoubleClick(outside, NONE)),
            FieldResponse::default()
        );
    }

    #[test]
    fn keys_the_field_does_not_use_pass_through() {
        let mut field = typed("x");
        assert_eq!(key(&mut field, Key::F(3), NONE), FieldResponse::default());
        assert_eq!(key(&mut field, Key::Down, NONE), FieldResponse::default());
    }

    #[test]
    fn drawing_keeps_the_caret_in_view() {
        let mut field = typed(&"x".repeat(200));
        let mut canvas = RecordingCanvas::new();
        let caret = field.draw(&mut canvas, RECT, &Theme::CLASSIC, true, "");
        assert!(caret.x <= RECT.right, "caret at {}", caret.x);
        assert!(canvas.clips_balance());
    }

    #[test]
    fn trailing_room_stays_clear_of_text() {
        let mut field = typed(&"x".repeat(200));
        field.set_trailing(22.0);
        let caret = field.draw(&mut RecordingCanvas::new(), RECT, &Theme::CLASSIC, true, "");
        let clear_from = RECT.right - 1.0 - PADDING - 22.0;
        assert!(caret.x <= clear_from, "caret at {}", caret.x);
        // Clicking still places the caret, measured from the left.
        let point = Point::new(RECT.left + PADDING + 7.0 * 2.0 + 1.0, 10.0);
        field.select_all();
        send(&mut field, Event::MouseDown(point, MouseButton::Left, NONE));
        send(&mut field, Event::MouseUp(point, MouseButton::Left));
        assert!(field.selection().is_empty());
    }

    #[test]
    fn placeholder_shows_only_when_empty_and_unfocused() {
        let mut field = TextField::default();
        let mut canvas = RecordingCanvas::new();
        field.draw(&mut canvas, RECT, &Theme::CLASSIC, false, "Filter rows");
        assert!(canvas.texts().contains(&"Filter rows"));
        let mut canvas = RecordingCanvas::new();
        field.draw(&mut canvas, RECT, &Theme::CLASSIC, true, "Filter rows");
        assert!(!canvas.texts().contains(&"Filter rows"));
    }

    #[test]
    fn selected_text_takes_a_contrast_themes_highlight_color() {
        use crate::geometry::Color;
        use crate::recording::DrawOp;
        use crate::theme::ContrastColors;
        let colors = ContrastColors {
            background: Color::rgb(0x000000),
            text: Color::rgb(0xFFFFFF),
            link: Color::rgb(0x8080FF),
            disabled: Color::rgb(0xA6A6A6),
            selected: Color::rgb(0xD6B4FD),
            selected_text: Color::rgb(0x2B2B2B),
        };
        let mut field = TextField::default();
        field.set_text("abc");
        field.select_all();
        let mut count = |theme: &Theme, color: Color| {
            let mut canvas = RecordingCanvas::new();
            field.draw(
                &mut canvas,
                Rect::new(0.0, 0.0, 200.0, 26.0),
                theme,
                true,
                "",
            );
            assert!(canvas.clips_balance());
            canvas
                .ops
                .iter()
                .filter(|op| matches!(op, DrawOp::Text(text, _, _, drawn) if text == "abc" && *drawn == color))
                .count()
        };
        let contrast = Theme::contrast(&colors);
        assert_eq!(
            count(&contrast, colors.selected_text),
            1,
            "again, over the selection"
        );
        assert_eq!(count(&contrast, colors.text), 1);
        assert_eq!(
            count(&Theme::CLASSIC, Theme::CLASSIC.primary_text),
            1,
            "other themes draw it once"
        );
    }
}
