//! The list that drops down from the filter and find boxes, of searches run
//! in them before: pinned ones first, then the latest, as a browser's address
//! bar lists pages it has been to. Each search has a pin button at its right
//! end, and Clear history ends the list.

use super::settings::SearchHistory;
use tv_ui::list_view::{ListItem, ListView, ROW_HEIGHT};
use tv_ui::{Canvas, Color, Event, Key, MouseButton, Point, Rect, Theme};

/// The most rows that show before the list scrolls.
const MAX_ROWS: usize = 12;
/// The pin button at each search's right end.
const PIN_WIDTH: f32 = 26.0;
/// Clear history's identifier. Searches are numbered from 0.
const CLEAR: u32 = u32::MAX;

/// What a choice in the list asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryAction {
    /// Puts a search in the box and runs it.
    Run(String),
    /// Pins a search, or unpins it.
    TogglePin(String),
    /// Opens a search's menu at a point, to pin or unpin it or remove it.
    Menu(String, Point),
    /// Forgets the recent searches, keeping the pinned ones.
    Clear,
}

/// What the list needs its owner to do after handling input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryResponse {
    pub redraw: bool,
    pub action: Option<HistoryAction>,
}

pub struct HistoryList {
    pub list: ListView,
    /// The searches listed, by entry identifier, pinned ones first.
    searches: Vec<String>,
    pinned: usize,
    /// Where the list is, below its box, from the last arrange.
    rect: Rect,
    /// Lists only searches with what's typed in them. It starts once typing
    /// does, so opening the list shows every search.
    narrowing: bool,
}

impl HistoryList {
    pub fn new(history: &SearchHistory) -> Self {
        let mut list = ListView::default();
        list.set_trailing(PIN_WIDTH);
        let mut opened = Self {
            list,
            searches: Vec::new(),
            pinned: 0,
            rect: Rect::default(),
            narrowing: false,
        };
        opened.refresh(history, "");
        opened
    }

    /// Lists the searches again, after the history changed or more was typed.
    /// The selected search stays selected while it's still listed.
    pub fn refresh(&mut self, history: &SearchHistory, typed: &str) {
        let selected = self.selected_search().map(str::to_string);
        let needle = typed.trim().to_lowercase();
        let narrowing = self.narrowing && !needle.is_empty();
        let keep = |search: &&String| !narrowing || search.to_lowercase().contains(&needle);
        let pinned: Vec<String> = history.pinned.iter().filter(keep).cloned().collect();
        let recent: Vec<String> = history.recent.iter().filter(keep).cloned().collect();
        let mut items = Vec::new();
        for (heading, searches, first) in
            [("PINNED", &pinned, 0), ("RECENT", &recent, pinned.len())]
        {
            if !searches.is_empty() {
                items.push(ListItem::heading(heading));
            }
            for (offset, search) in searches.iter().enumerate() {
                items.push(ListItem::entry(search, "", (first + offset) as u32));
            }
        }
        if items.is_empty() {
            let empty = if history.pinned.is_empty() && history.recent.is_empty() {
                "Searches you run show here"
            } else {
                "No searches with that in them"
            };
            items.push(ListItem::heading(empty));
        }
        if !history.recent.is_empty() {
            items.push(ListItem::entry("Clear history", "", CLEAR));
        }
        self.pinned = pinned.len();
        self.searches = pinned;
        self.searches.extend(recent);
        self.list.items = items;
        let id = selected.and_then(|text| self.searches.iter().position(|search| *search == text));
        self.list.select_id(id.map(|id| id as u32));
    }

    /// Narrows the list to searches with `typed` in them, from now on.
    pub fn narrow(&mut self, history: &SearchHistory, typed: &str) {
        self.narrowing = true;
        self.refresh(history, typed);
    }

    /// Places the list under its box, as wide as the box, and no lower
    /// than `bottom`.
    pub fn arrange(&mut self, anchor: Rect, bottom: f32) {
        let rows = self.list.items.len().clamp(1, MAX_ROWS) as f32;
        let top = anchor.bottom;
        let height = (rows * ROW_HEIGHT + 2.0)
            .min(bottom - top)
            .max(ROW_HEIGHT + 2.0);
        self.rect = Rect::new(anchor.left, top, anchor.right, top + height);
        self.list.arrange(Rect::new(
            self.rect.left + 1.0,
            self.rect.top + 1.0,
            self.rect.right - 1.0,
            self.rect.bottom - 1.0,
        ));
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub fn contains(&self, point: Point) -> bool {
        self.rect.contains(point)
    }

    /// The search selected with the keyboard, or last clicked.
    pub fn selected_search(&self) -> Option<&str> {
        let id = self.list.selected_id().filter(|id| *id != CLEAR)?;
        self.searches.get(id as usize).map(String::as_str)
    }

    /// The list index and search of the entry under a point.
    fn search_at(&self, point: Point) -> Option<(usize, &str)> {
        self.list.visible_items().find_map(|index| {
            let id = self.list.items[index].id().filter(|id| *id != CLEAR)?;
            let rect = self.list.item_rect(index)?;
            rect.contains(point)
                .then(|| (index, self.searches[id as usize].as_str()))
        })
    }

    /// A pin button's square, at the right end of an entry's row.
    fn pin_rect(row: Rect) -> Rect {
        Rect::new(row.right - PIN_WIDTH, row.top, row.right, row.bottom)
    }

    fn action_for(&self, id: Option<u32>) -> Option<HistoryAction> {
        match id? {
            CLEAR => Some(HistoryAction::Clear),
            id => self
                .searches
                .get(id as usize)
                .map(|search| HistoryAction::Run(search.clone())),
        }
    }

    /// Chooses an entry by its index in the list, as a screen reader does.
    pub fn activate(&self, index: usize) -> Option<HistoryAction> {
        self.action_for(self.list.items.get(index).and_then(ListItem::id))
    }

    /// Handles the mouse over the list, the wheel, and the keys that move
    /// through it: Up, Down, Page Up, Page Down, Enter and the menu keys.
    /// The box gets every other key.
    pub fn handle(&mut self, event: Event) -> HistoryResponse {
        match event {
            Event::MouseDown(point, MouseButton::Left, _) => {
                if let Some((_, search)) = self
                    .search_at(point)
                    .filter(|_| point.x >= self.list.body_rect().right - PIN_WIDTH)
                {
                    return HistoryResponse {
                        redraw: true,
                        action: Some(HistoryAction::TogglePin(search.to_string())),
                    };
                }
                let response = self.list.handle(event);
                HistoryResponse {
                    redraw: response.redraw,
                    action: self.action_for(response.activated),
                }
            }
            Event::MouseDown(point, MouseButton::Right, _) => {
                let Some((index, search)) = self.search_at(point) else {
                    return HistoryResponse::default();
                };
                let search = search.to_string();
                let id = self.list.items[index].id();
                self.list.select_id(id);
                HistoryResponse {
                    redraw: true,
                    action: Some(HistoryAction::Menu(search, point)),
                }
            }
            Event::KeyDown(Key::Menu, _)
            | Event::KeyDown(
                Key::F(10),
                tv_ui::Modifiers {
                    shift: true,
                    ctrl: false,
                    ..
                },
            ) => {
                let row = self
                    .list
                    .selected()
                    .and_then(|index| self.list.item_rect(index));
                match (self.selected_search(), row) {
                    (Some(search), Some(row)) => HistoryResponse {
                        redraw: true,
                        action: Some(HistoryAction::Menu(
                            search.to_string(),
                            Point::new(row.left + 40.0, row.bottom),
                        )),
                    },
                    _ => HistoryResponse::default(),
                }
            }
            Event::KeyDown(Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Enter, _)
            | Event::MouseMove(_)
            | Event::MouseUp(..)
            | Event::Wheel(_) => {
                let response = self.list.handle(event);
                HistoryResponse {
                    redraw: response.redraw,
                    action: self.action_for(response.activated),
                }
            }
            _ => HistoryResponse::default(),
        }
    }

    pub fn draw(&mut self, canvas: &mut dyn Canvas, theme: &Theme) {
        canvas.fill_rect(self.rect, theme.border);
        // On the menus' color, as it drops down like one.
        self.list.set_background(theme.panel_background);
        self.list.draw(canvas, theme, true);
        // Pinned searches always show their pin. Others show it while the
        // mouse is over them, or they're selected, ready to be pinned.
        for index in self.list.visible_items() {
            let (Some(id), Some(row)) = (self.list.items[index].id(), self.list.item_rect(index))
            else {
                continue;
            };
            if id == CLEAR {
                continue;
            }
            let selected = self.list.selected() == Some(index);
            let lit = selected || self.list.hovered() == Some(index);
            let pinned = (id as usize) < self.pinned;
            if !pinned && !lit {
                continue;
            }
            let color = match (selected, pinned) {
                (true, _) => theme.selected_text,
                (false, true) => theme.accent,
                (false, false) => theme.on_highlight(theme.secondary_text),
            };
            draw_pin(canvas, Self::pin_rect(row), color);
        }
    }
}

/// A pushpin, seen from the side and point down, drawn as rectangles so it's
/// crisp at any scale and needs no symbol font.
fn draw_pin(canvas: &mut dyn Canvas, rect: Rect, color: Color) {
    let middle = (rect.left + rect.width() / 2.0).round();
    let top = (rect.top + (rect.height() - 13.0) / 2.0).round();
    for (half_width, from, to) in [
        // The head, the body, the flange and the point.
        (3.0, 0.0, 2.0),
        (2.0, 2.0, 7.0),
        (5.0, 7.0, 9.0),
        (0.5, 9.0, 13.0),
    ] {
        canvas.fill_rect(
            Rect::new(
                middle - half_width,
                top + from,
                middle + half_width,
                top + to,
            ),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tv_ui::recording::{DrawOp, RecordingCanvas};
    use tv_ui::Modifiers;

    const BOX: Rect = Rect::new(10.0, 40.0, 410.0, 66.0);

    fn history(pinned: &[&str], recent: &[&str]) -> SearchHistory {
        SearchHistory {
            pinned: pinned.iter().map(|text| text.to_string()).collect(),
            recent: recent.iter().map(|text| text.to_string()).collect(),
        }
    }

    fn opened(history: &SearchHistory) -> HistoryList {
        let mut list = HistoryList::new(history);
        list.arrange(BOX, 800.0);
        list
    }

    fn labels(list: &HistoryList) -> Vec<String> {
        list.list
            .items
            .iter()
            .map(|item| match item {
                ListItem::Heading(text) => text.clone(),
                ListItem::Entry { label, .. } => label.clone(),
            })
            .collect()
    }

    fn key(list: &mut HistoryList, key: Key) -> HistoryResponse {
        list.handle(Event::KeyDown(key, Modifiers::default()))
    }

    /// The middle of the row showing a label.
    fn row_of(list: &HistoryList, label: &str) -> Rect {
        let index = labels(list).iter().position(|each| each == label).unwrap();
        list.list.item_rect(index).unwrap()
    }

    fn click(list: &mut HistoryList, point: Point) -> HistoryResponse {
        list.handle(Event::MouseDown(
            point,
            MouseButton::Left,
            Modifiers::default(),
        ))
    }

    #[test]
    fn pinned_searches_come_first_then_recent_ones_then_clear() {
        let list = opened(&history(&["level:error"], &["0x80070005", "download"]));
        assert_eq!(
            labels(&list),
            [
                "PINNED",
                "level:error",
                "RECENT",
                "0x80070005",
                "download",
                "Clear history"
            ]
        );
        assert_eq!(list.rect().top, BOX.bottom, "it hangs from the box");
        assert_eq!((list.rect().left, list.rect().right), (BOX.left, BOX.right));
    }

    #[test]
    fn an_empty_history_says_what_will_show() {
        let list = opened(&SearchHistory::default());
        assert_eq!(labels(&list), ["Searches you run show here"]);
        // Only pins: nothing to clear.
        let list = opened(&history(&["a"], &[]));
        assert_eq!(labels(&list), ["PINNED", "a"]);
    }

    #[test]
    fn typing_narrows_the_list_once_it_starts() {
        let searches = history(&["Download failed"], &["download", "0x80070005"]);
        let mut list = opened(&searches);
        list.refresh(&searches, "down");
        assert_eq!(labels(&list).len(), 6, "opening shows everything");
        list.narrow(&searches, "DOWN");
        assert_eq!(
            labels(&list),
            [
                "PINNED",
                "Download failed",
                "RECENT",
                "download",
                "Clear history"
            ]
        );
        list.narrow(&searches, "zzz");
        assert_eq!(
            labels(&list),
            ["No searches with that in them", "Clear history"]
        );
        list.narrow(&searches, "");
        assert_eq!(labels(&list).len(), 6, "an empty box lists everything");
    }

    #[test]
    fn keys_move_through_searches_and_enter_runs_one() {
        let mut list = opened(&history(&["a"], &["b", "c"]));
        assert_eq!(key(&mut list, Key::Enter).action, None, "nothing selected");
        key(&mut list, Key::Down);
        assert_eq!(list.selected_search(), Some("a"));
        key(&mut list, Key::Down);
        assert_eq!(list.selected_search(), Some("b"), "the heading is skipped");
        assert_eq!(
            key(&mut list, Key::Enter).action,
            Some(HistoryAction::Run("b".to_string()))
        );
        key(&mut list, Key::Down);
        key(&mut list, Key::Down);
        assert_eq!(list.selected_search(), None);
        assert_eq!(
            key(&mut list, Key::Enter).action,
            Some(HistoryAction::Clear)
        );
        // The menu key opens the selected search's menu.
        key(&mut list, Key::Up);
        let response = key(&mut list, Key::Menu);
        assert!(matches!(response.action, Some(HistoryAction::Menu(search, _)) if search == "c"));
    }

    #[test]
    fn clicking_runs_a_search_and_its_pin_toggles_it() {
        let mut list = opened(&history(&[], &["download", "0x1"]));
        let row = row_of(&list, "download");
        let middle = Point::new(row.left + 40.0, row.top + 5.0);
        assert_eq!(
            click(&mut list, middle).action,
            Some(HistoryAction::Run("download".to_string()))
        );
        let pin = Point::new(row.right - 5.0, row.top + 5.0);
        assert_eq!(
            click(&mut list, pin).action,
            Some(HistoryAction::TogglePin("download".to_string()))
        );
        let clear = row_of(&list, "Clear history");
        let at_right = Point::new(clear.right - 5.0, clear.top + 5.0);
        assert_eq!(
            click(&mut list, at_right).action,
            Some(HistoryAction::Clear),
            "Clear history has no pin"
        );
        let right_click = list.handle(Event::MouseDown(
            middle,
            MouseButton::Right,
            Modifiers::default(),
        ));
        assert_eq!(
            right_click.action,
            Some(HistoryAction::Menu("download".to_string(), middle))
        );
        assert_eq!(list.selected_search(), Some("download"), "it's selected");
    }

    #[test]
    fn a_selected_search_stays_selected_when_the_list_changes() {
        let mut searches = history(&[], &["a", "b"]);
        let mut list = opened(&searches);
        key(&mut list, Key::Down);
        key(&mut list, Key::Down);
        assert_eq!(list.selected_search(), Some("b"));
        searches.toggle_pin("b");
        list.refresh(&searches, "");
        assert_eq!(list.selected_search(), Some("b"));
        assert_eq!(labels(&list)[1], "b", "now pinned");
    }

    #[test]
    fn a_long_history_scrolls_and_stops_above_the_window_bottom() {
        let recent: Vec<String> = (0..20).map(|number| format!("search {number}")).collect();
        let recent: Vec<&str> = recent.iter().map(String::as_str).collect();
        let mut list = HistoryList::new(&history(&[], &recent));
        list.arrange(BOX, 800.0);
        assert_eq!(list.rect().height(), MAX_ROWS as f32 * ROW_HEIGHT + 2.0);
        list.arrange(BOX, BOX.bottom + 100.0);
        assert_eq!(list.rect().bottom, BOX.bottom + 100.0);
    }

    #[test]
    fn pins_draw_on_pinned_searches_and_the_one_under_the_mouse() {
        let mut list = opened(&history(&["a"], &["b", "c"]));
        let theme = Theme::CLASSIC;
        let pins = |list: &mut HistoryList| {
            let mut canvas = RecordingCanvas::new();
            list.draw(&mut canvas, &theme);
            assert!(canvas.clips_balance());
            canvas
                .ops
                .iter()
                .filter(|op| matches!(op, DrawOp::Fill(rect, _) if rect.width() == 1.0))
                .count()
        };
        assert_eq!(pins(&mut list), 1, "only the pinned one");
        let row = row_of(&list, "c");
        list.handle(Event::MouseMove(Point::new(row.left + 5.0, row.top + 5.0)));
        assert_eq!(pins(&mut list), 2, "and the hovered one");
    }
}
