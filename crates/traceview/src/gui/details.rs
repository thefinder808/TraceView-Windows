//! The details pane under the grid, as in CMTrace: the selected row's fields and
//! its whole message, which the grid cuts to one line. The row is read on a
//! background thread like every other read.
//!
//! The message wraps where the renderer would wrap it, and each line is drawn
//! on its own, so a point in the pane can be turned into a place in the text.
//! That lets the message be selected with the mouse and copied, and scrolled
//! when it's too long for the pane.

use super::log_view::level_name;
use super::row_cache::SharedLog;
use std::ops::Range;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use tv_engine::{encoding, Level};
use tv_ui::scrollbar::{self, Press, ScrollState};
use tv_ui::text_field::run_around;
use tv_ui::{Align, Canvas, Event, FontRole, MouseButton, Point, Rect, TextStyle, Theme};

pub const PANE_HEIGHT: f32 = 150.0;
/// Longer messages are cut here. The full row is always in the file.
const MAX_MESSAGE_CHARS: usize = 64 * 1024;
const PADDING: f32 = 10.0;
const LINE_HEIGHT: f32 = 20.0;
/// Room between the message and its scroll bar.
const BAR_GAP: f32 = 4.0;
const LABEL: TextStyle = TextStyle::new(FontRole::Ui, Align::Left);
const STRONG: TextStyle = TextStyle::new(FontRole::UiStrong, Align::Left);
const MESSAGE: TextStyle = TextStyle::new(FontRole::Grid, Align::Left);
/// Between the fields on the top line, and between a field's name and value.
const FIELD_GAP: f32 = 16.0;
const NAME_GAP: f32 = 4.0;
/// How far the level's tag reaches past its name.
const TAG_PADDING: f32 = 6.0;
/// A pane at least this wide shows error codes in a card beside the message.
/// A narrower one lists them above it.
const CARD_PANE_WIDTH: f32 = 640.0;
const CARD_WIDTH: f32 = 340.0;
/// Room between the message and the card, and inside the card.
const CARD_GAP: f32 = 12.0;
const CARD_PADDING: f32 = 10.0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowDetail {
    pub row: usize,
    pub time: String,
    pub level: Option<Level>,
    pub component: String,
    pub thread: String,
    pub source: String,
    pub message: String,
    /// What Windows says the error codes in the message mean.
    pub codes: Vec<String>,
    /// The file the row is from, shown in merged tabs.
    pub file: Option<String>,
}

pub fn read_detail(log: &tv_engine::LogFile, row: usize) -> Option<RowDetail> {
    let (mut buffer, mut scratch) = (Vec::new(), Vec::new());
    let mut detail = None;
    log.read_rows(row..row + 1, &mut buffer, |_, raw, _| {
        let fields = log.fields(log.text(raw, &mut scratch));
        let message = encoding::display(fields.message);
        detail = Some(RowDetail {
            row,
            time: fields
                .stamp
                .map(|stamp| stamp.to_string().replace('T', " "))
                .unwrap_or_default(),
            level: Some(log.level(row)),
            component: encoding::display(fields.component).into_owned(),
            thread: encoding::display(fields.thread).into_owned(),
            source: encoding::display(fields.source).into_owned(),
            message: message
                .chars()
                .take(MAX_MESSAGE_CHARS)
                .collect::<String>()
                .replace("\r\n", "\n"),
            codes: Vec::new(),
            file: None,
        });
    })
    .ok()?;
    detail
}

/// The row to show: which file it's in, and where.
pub struct DetailTarget {
    pub log: SharedLog,
    pub source: usize,
    pub row: usize,
    pub file: Option<String>,
}

/// What the pane needs its owner to do after handling input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DetailsResponse {
    pub redraw: bool,
    /// It was right-clicked here, so its menu should open.
    pub menu: Option<Point>,
}

impl DetailsResponse {
    const REDRAW: Self = Self {
        redraw: true,
        menu: None,
    };
}

/// What the mouse is dragging, from a press in the pane.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// The end of the selection.
    Text,
    /// The scroll bar's thumb, held this far below its top.
    Thumb { grab: f32 },
}

#[derive(Default)]
pub struct Details {
    /// The file and row asked for last.
    requested: Option<(usize, usize)>,
    loading: Option<Receiver<Option<RowDetail>>>,
    shown: Option<RowDetail>,
    /// The top line's fields, which stop short of the app's buttons there.
    fields: Rect,
    /// The error codes' card, empty when they're listed above the message.
    card: Rect,
    /// Where the message is drawn, from the last arrange.
    text_area: Rect,
    /// The message's scroll bar, empty while it fits.
    track: Rect,
    line_height: f32,
    /// Each line of the message as a byte range, and the width and font
    /// sizes it was wrapped for.
    lines: Vec<Range<usize>>,
    wrapped: Option<(f32, f32, f32)>,
    /// The first line on screen. Part of a line can be scrolled off.
    top: f32,
    /// The selection, as byte offsets in the message: where it started, and
    /// where it ends now.
    anchor: usize,
    cursor: usize,
    drag: Option<Drag>,
    /// The pane was clicked last, so Ctrl+A and Ctrl+C work on its text.
    active: bool,
}

impl Details {
    /// Asks for a row's details. Asking again for the same row does nothing.
    pub fn request(&mut self, target: Option<DetailTarget>, wake: impl Fn() + Send + 'static) {
        let key = target.as_ref().map(|target| (target.source, target.row));
        if key == self.requested {
            return;
        }
        self.requested = key;
        let Some(DetailTarget { log, row, file, .. }) = target else {
            self.show(None);
            self.loading = None;
            return;
        };
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let detail =
                log.read()
                    .ok()
                    .and_then(|log| read_detail(&log, row))
                    .map(|mut detail| {
                        // After the read lock is released, as Windows may load message tables.
                        detail.codes = super::lookup::code_lines(&detail.message);
                        detail.file = file;
                        detail
                    });
            let _ = sender.send(detail);
            wake();
        });
        self.loading = Some(receiver);
    }

    /// Forgets the shown row, so it's read again, for example after live tail
    /// added to it.
    pub fn refresh(&mut self) {
        self.requested = None;
    }

    #[cfg(test)]
    pub fn poll(&mut self) {
        self.poll_changed();
    }

    /// Picks up a finished read. Returns true if the pane changed.
    pub fn poll_changed(&mut self) -> bool {
        let Some(loading) = &self.loading else {
            return false;
        };
        match loading.try_recv() {
            Ok(detail) => {
                self.show(detail);
                self.loading = None;
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.loading = None;
                false
            }
        }
    }

    /// Shows a row's details. The same details read again, as after a
    /// refresh, keep their selection and scroll position.
    fn show(&mut self, detail: Option<RowDetail>) {
        if detail == self.shown {
            return;
        }
        self.shown = detail;
        self.lines.clear();
        self.wrapped = None;
        self.top = 0.0;
        self.anchor = 0;
        self.cursor = 0;
        self.drag = None;
        self.active = false;
    }

    pub fn shown(&self) -> Option<&RowDetail> {
        self.shown.as_ref()
    }

    fn message(&self) -> &str {
        self.shown
            .as_ref()
            .map_or("", |detail| detail.message.as_str())
    }

    /// Lays the pane out in `area`, wrapping the message to fit. A message
    /// too long for the pane gets a scroll bar, and wraps beside it. The top
    /// line's fields leave `reserved` free at its right end, for buttons.
    /// Error codes go in a card beside the message in a wide pane, and above
    /// it otherwise.
    pub fn arrange(&mut self, canvas: &mut dyn Canvas, area: Rect, reserved: f32) {
        let codes = self.shown.as_ref().map(|detail| detail.codes.len());
        let (Some(codes), true) = (codes, area.height() > 0.0) else {
            self.text_area = Rect::default();
            self.track = Rect::default();
            self.fields = Rect::default();
            self.card = Rect::default();
            return;
        };
        let inner = inner(area);
        self.fields = Rect::new(
            inner.left,
            inner.top,
            (inner.right - reserved).max(inner.left),
            inner.top + LINE_HEIGHT,
        );
        let below = self.fields.bottom + 2.0;
        let with_card = codes > 0 && inner.width() >= CARD_PANE_WIDTH;
        self.card = if with_card {
            Rect::new(
                inner.right - CARD_WIDTH,
                below + 2.0,
                inner.right,
                inner.bottom,
            )
        } else {
            Rect::default()
        };
        // Beside a card, the message and its bar stop short of it.
        let (top, right, bar_right) = if with_card {
            let right = self.card.left - CARD_GAP;
            (below + 2.0, right, right)
        } else {
            (
                below + codes as f32 * LINE_HEIGHT + 2.0,
                inner.right,
                area.right,
            )
        };
        let full = Rect::new(inner.left, top.min(inner.bottom), right, inner.bottom);
        let track = Rect::new(
            bar_right - scrollbar::WIDTH,
            full.top,
            bar_right,
            full.bottom,
        );
        let beside = Rect::new(
            full.left,
            full.top,
            (track.left - BAR_GAP).max(full.left),
            full.bottom,
        );
        self.line_height = canvas.line_height(FontRole::Grid).max(1.0);
        let char_width = canvas.char_width(FontRole::Grid);
        let overflows = |lines: usize, line_height: f32| lines as f32 * line_height > full.height();
        // Wrapped beside the bar last time, and still too long: it stays.
        let key = (beside.width(), char_width, self.line_height);
        let stays_beside =
            self.wrapped == Some(key) && overflows(self.lines.len(), self.line_height);
        if stays_beside {
            (self.text_area, self.track) = (beside, track);
        } else {
            self.wrap(canvas, full.width(), char_width);
            if overflows(self.lines.len(), self.line_height) {
                self.wrap(canvas, beside.width(), char_width);
                (self.text_area, self.track) = (beside, track);
            } else {
                (self.text_area, self.track) = (full, Rect::default());
            }
        }
        self.scroll_to(self.top);
    }

    fn wrap(&mut self, canvas: &mut dyn Canvas, width: f32, char_width: f32) {
        let key = (width, char_width, self.line_height);
        if self.wrapped != Some(key) {
            let message = self.shown.as_ref().map_or("", |detail| &detail.message);
            self.lines = canvas.wrap(message, width, FontRole::Grid);
            self.wrapped = Some(key);
        }
    }

    /// How many lines fit, counting only whole ones.
    fn visible_lines(&self) -> f32 {
        (self.text_area.height() / self.line_height)
            .floor()
            .max(1.0)
    }

    fn scroll_state(&self) -> ScrollState {
        ScrollState {
            total: self.lines.len() as f64,
            visible: f64::from(self.text_area.height() / self.line_height),
            top: f64::from(self.top),
        }
    }

    fn scroll_to(&mut self, top: f32) {
        let max = self.scroll_state().max_top() as f32;
        self.top = top.clamp(0.0, max);
    }

    /// The place in the message nearest a point: on the line the point is
    /// across from, at the character boundary closest to it. Above the first
    /// line is the start, and below the last is the end.
    fn position_at(&self, canvas: &mut dyn Canvas, point: Point) -> usize {
        let message = self.message();
        let line = (self.top + (point.y - self.text_area.top) / self.line_height).floor();
        if line < 0.0 {
            return 0;
        }
        let Some(range) = self.lines.get(line as usize) else {
            return message.len();
        };
        let text = &message[range.clone()];
        let x = point.x - self.text_area.left;
        let (boundaries, at) = boundary_at(canvas, text, x);
        let before = boundaries[at];
        let nearest = match boundaries.get(at + 1) {
            Some(&after)
                if canvas.text_width(&text[..after], FontRole::Grid) - x
                    < x - canvas.text_width(&text[..before], FontRole::Grid) =>
            {
                after
            }
            _ => before,
        };
        range.start + nearest
    }

    /// The character under a point, for a double-click to select its word.
    fn char_under(&self, canvas: &mut dyn Canvas, point: Point) -> usize {
        let line = (self.top + (point.y - self.text_area.top) / self.line_height).floor();
        let index = (line.max(0.0) as usize).min(self.lines.len().saturating_sub(1));
        let Some(range) = self.lines.get(index) else {
            return 0;
        };
        let text = &self.message()[range.clone()];
        let (boundaries, at) = boundary_at(canvas, text, point.x - self.text_area.left);
        // Past the end of the line is its last character.
        let at = if at + 1 == boundaries.len() {
            at.saturating_sub(1)
        } else {
            at
        };
        range.start + boundaries[at]
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    /// The selected text, with Windows line breaks, if any is selected.
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection();
        (!selection.is_empty()).then(|| self.message()[selection].replace('\n', "\r\n"))
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.message().len();
        self.active = true;
    }

    /// Whether the pane was clicked last, so its text takes Ctrl+A and Ctrl+C.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether a drag that started in the pane is going on.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether a point is on the message, whose text can be selected. The
    /// lines above it and the scroll bar aren't.
    pub fn on_text(&self, point: Point) -> bool {
        self.text_area.contains(point)
    }

    /// Ends the pane's turn with the keyboard, and drops its selection, as a
    /// click elsewhere does. Returns true if that changed anything.
    pub fn deactivate(&mut self) -> bool {
        let changed = self.active || self.anchor != self.cursor;
        self.active = false;
        self.anchor = self.cursor;
        self.drag = None;
        changed
    }

    /// Where the menu opens from the keyboard: by the start of the message.
    pub fn menu_point(&self) -> Point {
        Point::new(
            self.text_area.left + 40.0,
            self.text_area.top + self.line_height,
        )
    }

    /// Handles the mouse in the pane, and the wheel over it.
    pub fn handle(&mut self, event: Event, canvas: &mut dyn Canvas) -> DetailsResponse {
        match event {
            Event::MouseDown(point, MouseButton::Left, modifiers) => {
                self.active = true;
                if self.track.contains(point) {
                    let page = self.visible_lines();
                    match scrollbar::press_at(&self.track, &self.scroll_state(), point) {
                        Press::Thumb { grab } => self.drag = Some(Drag::Thumb { grab }),
                        Press::Before => self.scroll_to(self.top - page),
                        Press::After => self.scroll_to(self.top + page),
                    }
                } else if self.shown.is_some() {
                    self.cursor = self.position_at(canvas, point);
                    if !modifiers.shift {
                        self.anchor = self.cursor;
                    }
                    self.drag = Some(Drag::Text);
                }
                DetailsResponse::REDRAW
            }
            // A right-click keeps the selection, for the menu's Copy.
            Event::MouseDown(point, MouseButton::Right, _) => {
                self.active = true;
                DetailsResponse {
                    redraw: true,
                    menu: Some(point),
                }
            }
            // As in Windows' own text boxes, a double-click selects the word
            // under the pointer, or the spaces or punctuation it's on.
            Event::DoubleClick(point, _) if !self.track.contains(point) => {
                let run = run_around(self.message(), self.char_under(canvas, point));
                (self.anchor, self.cursor) = (run.start, run.end);
                self.active = true;
                self.drag = None;
                DetailsResponse::REDRAW
            }
            Event::MouseMove(point) => match self.drag {
                Some(Drag::Text) => {
                    // Dragging past the top or bottom scrolls on, a line at a time.
                    if point.y < self.text_area.top {
                        self.scroll_to(self.top - 1.0);
                    } else if point.y >= self.text_area.bottom {
                        self.scroll_to(self.top + 1.0);
                    }
                    self.cursor = self.position_at(canvas, point);
                    DetailsResponse::REDRAW
                }
                Some(Drag::Thumb { grab }) => {
                    let top =
                        scrollbar::drag_position(&self.track, &self.scroll_state(), point.y, grab);
                    self.scroll_to(top as f32);
                    DetailsResponse::REDRAW
                }
                None => DetailsResponse::default(),
            },
            Event::MouseUp(..) => DetailsResponse {
                redraw: self.drag.take().is_some(),
                menu: None,
            },
            Event::Wheel(rows) => {
                let before = self.top;
                self.scroll_to(self.top - rows);
                DetailsResponse {
                    redraw: self.top != before,
                    menu: None,
                }
            }
            _ => DetailsResponse::default(),
        }
    }

    /// Draws the pane in `area`, as last arranged.
    pub fn draw(&self, canvas: &mut dyn Canvas, area: Rect, theme: &Theme) {
        canvas.fill_rect(area, theme.panel_background);
        canvas.fill_rect(
            Rect::new(area.left, area.top, area.right, area.top + 1.0),
            theme.border,
        );
        let inner = inner(area);
        canvas.push_clip(inner);
        let Some(detail) = &self.shown else {
            canvas.text(
                "Select a row to see its details",
                Rect::new(inner.left, inner.top, inner.right, inner.top + LINE_HEIGHT),
                LABEL,
                theme.secondary_text,
            );
            canvas.pop_clip();
            return;
        };
        canvas.push_clip(self.fields);
        draw_fields(canvas, self.fields, detail, theme);
        canvas.pop_clip();
        if self.card.width() > 0.0 {
            draw_card(canvas, self.card, &detail.codes, theme);
        } else {
            let mut top = self.fields.bottom + 2.0;
            for line in &detail.codes {
                canvas.text(
                    line,
                    Rect::new(inner.left, top, inner.right, top + LINE_HEIGHT),
                    LABEL,
                    theme.accent,
                );
                top += LINE_HEIGHT;
            }
        }
        canvas.pop_clip();
        self.draw_message(canvas, &detail.message, theme);
    }

    fn draw_message(&self, canvas: &mut dyn Canvas, message: &str, theme: &Theme) {
        let area = self.text_area;
        if area.height() <= 0.0 {
            return;
        }
        canvas.push_clip(area);
        let selection = self.selection();
        let highlighted = theme.on_highlight(theme.primary_text);
        let first = self.top.floor() as usize;
        for (index, range) in self.lines.iter().enumerate().skip(first) {
            let y = area.top + (index as f32 - self.top) * self.line_height;
            if y >= area.bottom {
                break;
            }
            let rect = Rect::new(area.left, y, area.right, y + self.line_height);
            let text = &message[range.clone()];
            let start = selection.start.clamp(range.start, range.end);
            let end = selection.end.clamp(range.start, range.end);
            // A selected line break shows as a little space at the line's end.
            let breaks = message[range.end..].starts_with('\n');
            let past_end = breaks && selection.start <= range.end && selection.end > range.end;
            let selected = (end > start || past_end).then(|| {
                let left = canvas.text_width(&message[range.start..start], FontRole::Grid);
                let mut right = canvas.text_width(&message[range.start..end], FontRole::Grid);
                if past_end {
                    right += canvas.char_width(FontRole::Grid) / 2.0;
                }
                Rect::new(area.left + left, y, area.left + right, y + self.line_height)
            });
            if let Some(selected) = selected {
                canvas.fill_rect(selected, theme.text_selection);
            }
            canvas.text(text, rect, MESSAGE, theme.primary_text);
            // Text on the selection takes its own color where the theme has one.
            if let Some(selected) = selected.filter(|_| highlighted != theme.primary_text) {
                canvas.push_clip(selected);
                canvas.text(text, rect, MESSAGE, highlighted);
                canvas.pop_clip();
            }
        }
        canvas.pop_clip();
        if self.track.height() > 0.0 {
            canvas.fill_rect(self.track, theme.scrollbar_track);
            let thumb = scrollbar::thumb_rect(&self.track, &self.scroll_state());
            canvas.fill_rect(thumb, theme.scrollbar_thumb);
        }
    }
}

/// The top line: the level, as a tag for errors and warnings in the grid's
/// tag colors, then each field's name, dimmer, and its value. Fields that
/// don't fit are cut off at `rect`'s edge.
fn draw_fields(canvas: &mut dyn Canvas, rect: Rect, detail: &RowDetail, theme: &Theme) {
    let line = |left: f32| Rect::new(left, rect.top, rect.right, rect.bottom);
    let mut left = rect.left;
    if let Some(level) = detail.level {
        let name = level_name(level);
        let width = canvas.text_width(name, FontRole::UiStrong);
        let tag = match level {
            _ if theme.contrast => None,
            Level::Error => Some((theme.error_label, theme.error_text)),
            Level::Warning => Some((theme.warning_label, theme.warning_text)),
            _ => None,
        };
        match tag {
            Some((fill, color)) => {
                let tag = Rect::new(
                    left,
                    rect.top + 2.0,
                    left + width + 2.0 * TAG_PADDING,
                    rect.bottom - 2.0,
                );
                canvas.fill_rounded(tag, 4.0, fill);
                canvas.text(name, line(left + TAG_PADDING), STRONG, color);
                left = tag.right + FIELD_GAP;
            }
            None => {
                canvas.text(name, line(left), STRONG, theme.primary_text);
                left += width + FIELD_GAP;
            }
        }
    }
    let row = (detail.row + 1).to_string();
    let file = detail.file.as_deref().unwrap_or_default();
    for (name, value) in [
        ("File", file),
        ("Row", row.as_str()),
        ("Time", detail.time.as_str()),
        ("Component", detail.component.as_str()),
        ("Thread", detail.thread.as_str()),
        ("Source", detail.source.as_str()),
    ] {
        if value.is_empty() {
            continue;
        }
        if left >= rect.right {
            break;
        }
        canvas.text(name, line(left), LABEL, theme.secondary_text);
        left += canvas.text_width(name, FontRole::Ui) + NAME_GAP;
        canvas.text(value, line(left), LABEL, theme.primary_text);
        left += canvas.text_width(value, FontRole::Ui) + FIELD_GAP;
    }
}

/// Error codes in a card beside the message: each code in the accent color,
/// and what it means under it, wrapped. The card is an outline on the pane's
/// own color, so its text pairs are the pane's.
fn draw_card(canvas: &mut dyn Canvas, card: Rect, codes: &[String], theme: &Theme) {
    canvas.fill_rounded(card, 8.0, theme.border);
    canvas.fill_rounded(
        Rect::new(
            card.left + 1.0,
            card.top + 1.0,
            card.right - 1.0,
            card.bottom - 1.0,
        ),
        7.0,
        theme.panel_background,
    );
    let inner = Rect::new(
        card.left + CARD_PADDING,
        card.top + 6.0,
        card.right - CARD_PADDING,
        card.bottom - 6.0,
    );
    canvas.push_clip(inner);
    let line_height = canvas.line_height(FontRole::Ui);
    let mut top = inner.top;
    for code in codes {
        if top >= inner.bottom {
            break;
        }
        let (code, meaning) = code.split_once(": ").unwrap_or((code, ""));
        let line = Rect::new(inner.left, top, inner.right, top + LINE_HEIGHT);
        canvas.text(code, line, STRONG, theme.accent);
        top += LINE_HEIGHT;
        if !meaning.is_empty() {
            let lines = canvas
                .wrap(meaning, inner.width(), FontRole::Ui)
                .len()
                .max(1);
            let bottom = top + lines as f32 * line_height;
            let block = Rect::new(inner.left, top, inner.right, bottom);
            canvas.text_block(meaning, block, FontRole::Ui, theme.primary_text);
            top = bottom + 6.0;
        }
    }
    canvas.pop_clip();
}

/// The pane's top line, where the row's fields are, inside its padding.
pub fn top_line(area: Rect) -> Rect {
    let inner = inner(area);
    Rect::new(inner.left, inner.top, inner.right, inner.top + LINE_HEIGHT)
}

/// The pane's area inside its padding.
fn inner(area: Rect) -> Rect {
    Rect::new(
        area.left + PADDING,
        area.top + 6.0,
        area.right - PADDING,
        area.bottom - 4.0,
    )
}

/// Each character boundary in `text`, and which of them is the last at or
/// before `x` from the text's start. Found by halving, as widths only grow.
fn boundary_at(canvas: &mut dyn Canvas, text: &str, x: f32) -> (Vec<usize>, usize) {
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let (mut low, mut high) = (0, boundaries.len() - 1);
    while low < high {
        let middle = (low + high).div_ceil(2);
        if canvas.text_width(&text[..boundaries[middle]], FontRole::Grid) <= x {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    (boundaries, low)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};
    use tv_engine::LogFile;
    use tv_ui::recording::{DrawOp, RecordingCanvas};
    use tv_ui::Modifiers;

    /// The pane as the tests lay it out: 400 wide, so with the recording
    /// canvas's 7-wide characters a line holds 54 of them, or 53 beside a
    /// scroll bar. The message starts 30 down, and 7 of its 15-high lines
    /// fit whole.
    const AREA: Rect = Rect::new(0.0, 0.0, 400.0, PANE_HEIGHT);
    const SHIFT: Modifiers = Modifiers {
        ctrl: false,
        shift: true,
        alt: false,
    };

    fn open(text: &str) -> (tempfile::TempDir, SharedLog) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        std::fs::write(&path, text).unwrap();
        let (log, _) = LogFile::open_with_cache(&path, None, &AtomicU64::new(0)).unwrap();
        (dir, Arc::new(RwLock::new(log)))
    }

    fn wait(details: &mut Details) -> RowDetail {
        let started = Instant::now();
        loop {
            details.poll();
            if let Some(shown) = details.shown() {
                return shown.clone();
            }
            assert!(started.elapsed() < Duration::from_secs(5), "never loaded");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A pane showing a message, laid out in [`AREA`].
    fn showing(message: &str) -> Details {
        let mut details = Details::default();
        details.show(Some(RowDetail {
            message: message.to_string(),
            ..RowDetail::default()
        }));
        details.arrange(&mut RecordingCanvas::new(), AREA, 0.0);
        details
    }

    /// Where character `column` of message line `line` starts on screen,
    /// halfway down the line.
    fn at(details: &Details, line: usize, column: usize) -> Point {
        Point::new(
            details.text_area.left + column as f32 * 7.0,
            details.text_area.top + (line as f32 - details.top + 0.5) * 15.0,
        )
    }

    fn send(details: &mut Details, event: Event) -> DetailsResponse {
        details.handle(event, &mut RecordingCanvas::new())
    }

    fn press(point: Point) -> Event {
        Event::MouseDown(point, MouseButton::Left, Modifiers::default())
    }

    #[test]
    fn shows_every_field_and_the_whole_multi_line_message() {
        let (_dir, log) = open(
            "<![LOG[first line\r\nsecond line]LOG]!><time=\"10:23:01.442+000\" date=\"04-06-2026\" component=\"PolicyAgent\" context=\"\" type=\"3\" thread=\"5240\" file=\"policy.cpp\">\r\n",
        );
        let mut details = Details::default();
        details.request(
            Some(DetailTarget {
                log: log.clone(),
                source: 0,
                row: 0,
                file: None,
            }),
            || {},
        );
        let shown = wait(&mut details);
        assert_eq!(shown.message, "first line\nsecond line");
        assert_eq!(shown.component, "PolicyAgent");
        assert_eq!(shown.thread, "5240");
        assert_eq!(shown.source, "policy.cpp");
        assert_eq!(shown.level, Some(Level::Error));
        assert_eq!(shown.time, "2026-04-06 10:23:01.442");
    }

    #[test]
    fn clearing_the_selection_clears_the_pane() {
        let (_dir, log) = open("a\n");
        let mut details = Details::default();
        details.request(
            Some(DetailTarget {
                log: log.clone(),
                source: 0,
                row: 0,
                file: None,
            }),
            || {},
        );
        wait(&mut details);
        details.request(None, || {});
        assert!(details.shown().is_none());
    }

    #[test]
    fn draws_a_prompt_with_no_selection_and_balances_clips() {
        let mut canvas = RecordingCanvas::new();
        Details::default().draw(
            &mut canvas,
            Rect::new(0.0, 0.0, 800.0, PANE_HEIGHT),
            &Theme::CLASSIC,
        );
        assert!(canvas.texts()[0].contains("Select a row"));
        assert!(canvas.clips_balance());
    }

    #[test]
    fn a_wide_pane_puts_error_codes_in_a_card_beside_the_message() {
        let detail = RowDetail {
            message: "Failed with 0x80004005".to_string(),
            codes: vec!["0x80004005: Unspecified error".to_string()],
            ..RowDetail::default()
        };
        let wide = Rect::new(0.0, 0.0, 900.0, PANE_HEIGHT);
        let mut details = Details::default();
        details.show(Some(detail.clone()));
        details.arrange(&mut RecordingCanvas::new(), wide, 0.0);
        assert_eq!(details.card.width(), CARD_WIDTH);
        assert_eq!(details.card.right, inner(wide).right);
        assert!(details.text_area.right <= details.card.left - CARD_GAP);
        assert_eq!(
            details.text_area.top, details.card.top,
            "no lines above the message"
        );
        let theme = Theme::CLASSIC;
        let mut canvas = RecordingCanvas::new();
        details.draw(&mut canvas, wide, &theme);
        let drawn = |text: &str| {
            canvas.ops.iter().find_map(|op| match op {
                DrawOp::Text(drawn, rect, style, color) if drawn == text => {
                    Some((*rect, *style, *color))
                }
                _ => None,
            })
        };
        let (code, style, color) = drawn("0x80004005").expect("the code");
        assert!(details.card.contains(Point::new(code.left, code.top)));
        assert_eq!((style, color), (STRONG, theme.accent));
        let (meaning, _, color) = drawn("Unspecified error").expect("what it means");
        assert!(meaning.top >= code.bottom && color == theme.primary_text);
        assert!(canvas.clips_balance());

        // A narrow pane lists it above the message, as one line.
        let mut details = Details::default();
        details.show(Some(detail));
        details.arrange(&mut RecordingCanvas::new(), AREA, 0.0);
        assert_eq!(details.card, Rect::default());
        let mut canvas = RecordingCanvas::new();
        details.draw(&mut canvas, AREA, &theme);
        assert!(canvas.texts().contains(&"0x80004005: Unspecified error"));
    }

    #[test]
    fn the_top_line_names_each_field_and_tags_an_error() {
        let theme = Theme::GRAPHITE;
        let wide = Rect::new(0.0, 0.0, 900.0, PANE_HEIGHT);
        let mut details = Details::default();
        details.show(Some(RowDetail {
            row: 9,
            level: Some(Level::Error),
            component: "PolicyAgent".to_string(),
            message: "m".to_string(),
            ..RowDetail::default()
        }));
        // Buttons take 300 at the line's end.
        details.arrange(&mut RecordingCanvas::new(), wide, 300.0);
        assert_eq!(details.fields.right, inner(wide).right - 300.0);
        let mut canvas = RecordingCanvas::new();
        details.draw(&mut canvas, wide, &theme);
        let color = |text: &str| {
            canvas.ops.iter().find_map(|op| match op {
                DrawOp::Text(drawn, _, _, color) if drawn == text => Some(*color),
                _ => None,
            })
        };
        assert!(canvas
            .ops
            .iter()
            .any(|op| matches!(op, DrawOp::Rounded(_, _, fill) if *fill == theme.error_label)));
        assert_eq!(color("Error"), Some(theme.error_text));
        assert_eq!(color("Row"), Some(theme.secondary_text), "names are dimmer");
        assert_eq!(color("10"), Some(theme.primary_text));
        assert_eq!(color("Component"), Some(theme.secondary_text));
        assert_eq!(color("PolicyAgent"), Some(theme.primary_text));
        assert_eq!(color("Thread"), None, "an empty field is left out");
        assert!(canvas.ops.contains(&DrawOp::PushClip(details.fields)));
    }

    #[test]
    fn the_message_wraps_and_each_line_draws_on_its_own() {
        let message = format!("{}end\nnext", "word ".repeat(12));
        let details = showing(&message);
        assert_eq!(details.lines.len(), 3, "63 characters wrap at 54");
        assert!(details.track.height() == 0.0, "it fits, so there's no bar");
        let mut canvas = RecordingCanvas::new();
        details.draw(&mut canvas, AREA, &Theme::CLASSIC);
        let texts = canvas.texts();
        assert!(texts.contains(&"word ".repeat(11).as_str()), "{texts:?}");
        assert!(texts.contains(&"word end"), "a whole word moves down");
        assert!(texts.contains(&"next"));
        assert!(canvas.clips_balance());
    }

    #[test]
    fn a_long_message_scrolls_with_the_wheel_and_its_bar() {
        let message: Vec<String> = (0..40).map(|line| format!("line {line}")).collect();
        let mut details = showing(&message.join("\n"));
        assert_eq!(details.lines.len(), 40);
        assert!(details.track.height() > 0.0, "it doesn't fit");
        assert_eq!(
            details.text_area.right,
            AREA.right - scrollbar::WIDTH - BAR_GAP
        );

        assert!(send(&mut details, Event::Wheel(-3.0)).redraw);
        assert_eq!(details.top, 3.0);
        send(&mut details, Event::Wheel(10.0));
        assert_eq!(details.top, 0.0, "it stops at the start");
        assert!(!send(&mut details, Event::Wheel(1.0)).redraw);
        send(&mut details, Event::Wheel(-1_000.0));
        let last = details.lines.len() as f32 - details.text_area.height() / 15.0;
        assert!(
            (details.top - last).abs() < 0.001,
            "the last line ends at the bottom"
        );

        // The bar pages, and its thumb drags.
        details.top = 0.0;
        let below_thumb = Point::new(details.track.left + 5.0, details.track.bottom - 2.0);
        send(&mut details, press(below_thumb));
        assert_eq!(details.top, 7.0, "a page is the lines that fit whole");
        details.top = 0.0;
        let thumb = scrollbar::thumb_rect(&details.track, &details.scroll_state());
        let grab = Point::new(thumb.left + 2.0, thumb.top + 2.0);
        send(&mut details, press(grab));
        assert!(details.is_dragging());
        let below = Point::new(grab.x, details.track.bottom + 50.0);
        send(&mut details, Event::MouseMove(below));
        assert_eq!(details.top, last.round());
        send(&mut details, Event::MouseUp(grab, MouseButton::Left));
        assert!(!details.is_dragging());
        assert!(details.selected_text().is_none(), "the bar selects nothing");
    }

    #[test]
    fn dragging_selects_text_to_copy() {
        let mut details = showing("alpha beta gamma\nsecond line");
        let at_0_6 = at(&details, 0, 6);
        send(&mut details, press(at_0_6));
        assert!(details.is_active());
        let at_0_10 = at(&details, 0, 10);
        send(&mut details, Event::MouseMove(at_0_10));
        assert_eq!(details.selected_text().as_deref(), Some("beta"));
        // On into the next line, which copies with a Windows line break.
        let at_1_6 = at(&details, 1, 6);
        send(&mut details, Event::MouseMove(at_1_6));
        assert_eq!(
            details.selected_text().as_deref(),
            Some("beta gamma\r\nsecond")
        );
        let at_1_6 = at(&details, 1, 6);
        send(&mut details, Event::MouseUp(at_1_6, MouseButton::Left));
        // Shift and a click moves the end, and past the last line is the end.
        let at_3_0 = at(&details, 3, 0);
        send(
            &mut details,
            Event::MouseDown(at_3_0, MouseButton::Left, SHIFT),
        );
        assert_eq!(
            details.selected_text().as_deref(),
            Some("beta gamma\r\nsecond line")
        );
        // A click nearer a character's end goes after it.
        let at_0_4 = at(&details, 0, 4);
        send(&mut details, press(Point::new(at_0_4.x + 5.0, at_0_4.y)));
        assert_eq!(details.cursor, 5);
    }

    #[test]
    fn a_double_click_selects_a_word_and_select_all_takes_everything() {
        let mut details = showing("alpha beta-gamma\nnext");
        let at_0_7 = at(&details, 0, 7);
        send(
            &mut details,
            Event::DoubleClick(at_0_7, Modifiers::default()),
        );
        assert_eq!(details.selected_text().as_deref(), Some("beta"));
        assert!(
            !details.is_dragging(),
            "moving a little after it keeps the word"
        );
        // Past the end of a line is its last word.
        let at_1_30 = at(&details, 1, 30);
        send(
            &mut details,
            Event::DoubleClick(at_1_30, Modifiers::default()),
        );
        assert_eq!(details.selected_text().as_deref(), Some("next"));
        details.select_all();
        assert_eq!(
            details.selected_text().as_deref(),
            Some("alpha beta-gamma\r\nnext")
        );
        assert!(details.deactivate());
        assert!(!details.is_active() && details.selected_text().is_none());
    }

    #[test]
    fn the_selection_is_drawn_behind_its_text() {
        let mut details = showing("alpha beta gamma\nnext");
        let at_0_6 = at(&details, 0, 6);
        send(&mut details, press(at_0_6));
        let at_1_2 = at(&details, 1, 2);
        send(&mut details, Event::MouseMove(at_1_2));
        let mut canvas = RecordingCanvas::new();
        let theme = Theme::CLASSIC;
        details.draw(&mut canvas, AREA, &theme);
        let highlights: Vec<Rect> = canvas
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Fill(rect, color) if *color == theme.text_selection => Some(*rect),
                _ => None,
            })
            .collect();
        let left = details.text_area.left;
        assert_eq!(highlights.len(), 2);
        assert_eq!(
            (highlights[0].left, highlights[0].right),
            (left + 42.0, left + 112.0 + 3.5),
            "from beta to the end, and its line break"
        );
        assert_eq!(
            (highlights[1].left, highlights[1].right),
            (left, left + 14.0)
        );
        assert!(canvas.clips_balance());
    }

    #[test]
    fn a_new_row_drops_the_selection_and_the_same_one_keeps_it() {
        let mut details = showing("alpha beta");
        details.select_all();
        let same = details.shown.clone();
        details.show(same);
        assert!(details.is_active());
        assert_eq!(details.selected_text().as_deref(), Some("alpha beta"));
        details.show(Some(RowDetail {
            message: "other".to_string(),
            ..RowDetail::default()
        }));
        assert!(!details.is_active());
        assert!(details.selected_text().is_none());
        assert!(details.lines.is_empty(), "it wraps again");
    }

    /// Log text is untrusted, so any message, and any clicks on it, must leave
    /// the selection on character boundaries and never panic.
    #[test]
    fn random_messages_and_clicks_stay_on_character_boundaries() {
        let pool = ['a', 'Z', ' ', '\n', '\t', '-', 'é', '\u{301}', '😀', '中'];
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move |below: u64| {
            // xorshift64, seeded so a failure repeats.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below.max(1)
        };
        for _ in 0..300 {
            let message: String = (0..next(200))
                .map(|_| pool[next(pool.len() as u64) as usize])
                .collect();
            let mut details = showing(&message);
            for _ in 0..20 {
                let point = Point::new(next(440) as f32 - 20.0, next(200) as f32 - 20.0);
                let event = match next(6) {
                    0 => press(point),
                    1 => Event::MouseDown(point, MouseButton::Left, SHIFT),
                    2 => Event::MouseMove(point),
                    3 => Event::DoubleClick(point, Modifiers::default()),
                    4 => Event::Wheel(next(7) as f32 - 3.0),
                    _ => Event::MouseUp(point, MouseButton::Left),
                };
                send(&mut details, event);
                let selection = details.selection();
                assert!(message.is_char_boundary(selection.start), "{message:?}");
                assert!(message.is_char_boundary(selection.end), "{message:?}");
                let _ = details.selected_text();
            }
            for line in &details.lines {
                assert!(message.is_char_boundary(line.start) && message.is_char_boundary(line.end));
            }
            let mut canvas = RecordingCanvas::new();
            details.draw(&mut canvas, AREA, &Theme::CLASSIC);
            assert!(canvas.clips_balance());
        }
    }

    #[test]
    fn a_right_click_asks_for_the_menu_and_keeps_the_selection() {
        let mut details = showing("alpha beta");
        details.select_all();
        let point = at(&details, 0, 2);
        let response = send(
            &mut details,
            Event::MouseDown(point, MouseButton::Right, Modifiers::default()),
        );
        assert_eq!(response.menu, Some(point));
        assert_eq!(details.selected_text().as_deref(), Some("alpha beta"));
    }
}
