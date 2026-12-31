//! The command palette (Ctrl+K): every menu command, open tab, recent log and
//! filter preset in one searchable list. Typing ":" and a number goes to that
//! row, which is what Ctrl+G opens it for. It also asks for a preset's or a
//! layout's name, and lists installed fonts to choose from.

use super::computer::{self, Offer};
use super::fonts::Target;
use super::layouts;
use super::settings::SHORTEST_START;
use super::tab::with_commas;
use std::path::PathBuf;
use std::sync::Arc;
use tv_ui::palette::{Palette, PaletteItem};
use tv_ui::{Canvas, Event, Point, Rect, Theme};

/// What choosing an entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Command(u32),
    Tab(usize),
    Open(PathBuf),
    /// A row of the tab, counting from 0.
    GoToRow(usize),
    ApplyPreset(usize),
    DeletePreset(usize),
    SavePreset(String),
    /// A saved layout, counting from 0 after the built-in ones.
    DeleteLayout(usize),
    SaveLayout(String),
    /// A font family, by name.
    SetFont(Target, String),
    /// Asks for a command's new shortcut.
    Rebind(u32),
    /// Puts every shortcut back to its default.
    ResetKeys,
    /// Watches the tab for new rows matching this.
    Watch(String),
    /// Shows a kind of row again: the name its log's noise list is kept
    /// under, and the row's template.
    Unhide(String, String),
    /// Hides every row whose template starts with this.
    HideStarting(String),
    /// Opens something on another PC, by the PC's name.
    OnComputer(String, Offer),
    /// Opens a path typed or pasted that's on the PC named.
    SharePath(String, PathBuf),
    /// Asks what to open on a PC.
    Computer(String),
    /// Takes a PC off the recent ones.
    ForgetComputer(String),
    /// A hint that does nothing when chosen.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Everything,
    /// Asks for the name to save the current filter under.
    SavePreset,
    /// Asks for the name to save the panes shown now under.
    SaveLayout,
    /// Lists installed fonts for the log or the window.
    Font(Target),
    /// Lists commands with their shortcuts, to change one.
    Keys,
    /// Lists this PC's event logs, to open one.
    EventLogs,
    /// Asks what to watch the tab for, offering the boxes' searches.
    Watch,
    /// Lists the kinds of row hidden in the tab's logs, to show one again.
    Hidden,
    /// Asks how the rows to hide start, starting from a row's template.
    HideStarting,
    /// Asks for a PC's name, then what to open there.
    Computer,
}

/// A log's kinds of row starting as a row does, counted for Hide rows
/// starting with..., and how many rows of each.
#[derive(Debug, Default)]
pub struct Counted {
    pub kinds: Vec<(String, usize)>,
    /// Some kinds weren't counted, as a log had too many.
    pub partial: bool,
    /// How every kind counted starts: the row's first few characters.
    pub from: String,
}

/// What happened, for the workspace to act on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub redraw: bool,
    pub chosen: Option<Action>,
    pub cancelled: bool,
    pub copy: Option<String>,
    pub wants_paste: bool,
}

pub struct CommandPalette {
    /// For [`Mode::HideStarting`], how many rows of each kind the log has,
    /// once counted, to say how many would be hidden.
    kinds: Option<Arc<Counted>>,
    pub palette: Palette,
    mode: Mode,
    /// What each listed item does, by its id.
    actions: Vec<Action>,
    /// What's listed when the text isn't a row number.
    everything: Vec<(PaletteItem, Action)>,
    rows: usize,
    query: String,
}

impl CommandPalette {
    /// Opens the palette. `everything` is what it lists, and `rows` is how many
    /// rows the active tab has, for going to one.
    pub fn open(
        mode: Mode,
        everything: Vec<(PaletteItem, Action)>,
        rows: usize,
        query: &str,
    ) -> Self {
        let mut palette = Self {
            palette: Palette::new(Vec::new()),
            mode,
            actions: Vec::new(),
            everything,
            rows,
            query: String::new(),
            kinds: None,
        };
        // Every palette but the everyday one says what it's for, in a tag.
        if mode != Mode::Everything {
            palette.palette.set_title(Some(palette.title()));
        }
        if mode == Mode::Computer {
            palette.palette.keep_order();
        }
        palette.palette.set_query(query);
        palette.refresh();
        palette
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Takes in the log's kinds of row once they're counted, to say how many
    /// rows start with what's typed.
    pub fn set_kinds(&mut self, kinds: Arc<Counted>) {
        self.kinds = Some(kinds);
        self.refresh();
    }

    /// What the match at `index` does.
    pub fn action_at(&self, index: usize) -> Option<Action> {
        let item = self.palette.matched_item(index)?;
        self.actions.get(item.id as usize).cloned()
    }

    pub fn placeholder(&self) -> &'static str {
        match self.mode {
            Mode::Everything => "Type a command, a log, a preset, or : and a row number",
            Mode::SavePreset => "Name for this filter preset",
            Mode::SaveLayout => "Name for this layout",
            Mode::Font(Target::Log) => "Type to find a font. Fixed-width fonts line logs up best",
            Mode::Font(Target::Window) => "Type to find a font",
            Mode::Keys => "Type to find a command, then press Enter to change its shortcut",
            Mode::EventLogs => "Type to find an event log, such as System or TaskScheduler",
            Mode::Watch => {
                "Watch for new rows matching, as in the filter box: exit code level:error"
            }
            Mode::Hidden => "Type to find a kind of hidden row, then press Enter to show it again",
            Mode::Computer => "Type a PC's name, or paste a path such as \\\\PC1\\c$\\Logs",
            Mode::HideStarting => {
                "Delete the end that varies, then press Enter to hide every row starting with what's left"
            }
        }
    }

    /// The palette's name, for screen readers.
    pub fn title(&self) -> &'static str {
        match self.mode {
            Mode::Everything => "Command palette",
            Mode::SavePreset => "Save filter preset",
            Mode::SaveLayout => "Save layout",
            Mode::Font(Target::Log) => "Choose the log font",
            Mode::Font(Target::Window) => "Choose the window font",
            Mode::Keys => "Keyboard shortcuts",
            Mode::EventLogs => "Open an event log",
            Mode::Watch => "Watch for matches",
            Mode::Hidden => "Hidden rows",
            Mode::HideStarting => "Hide rows starting with",
            Mode::Computer => "Open computer",
        }
    }

    /// Lists what fits the text typed so far.
    fn refresh(&mut self) {
        let query = self.palette.query().to_string();
        let listed: Vec<(PaletteItem, Action)> = match self.mode {
            Mode::SavePreset => {
                let name = query.trim();
                if name.is_empty() {
                    Vec::new()
                } else {
                    vec![(
                        PaletteItem::new(&format!("Save filter preset: {name}"), "", "Enter", 0),
                        Action::SavePreset(name.to_string()),
                    )]
                }
            }
            Mode::SaveLayout => {
                let name = query.trim();
                if name.is_empty() {
                    Vec::new()
                } else if layouts::is_built_in(name) {
                    vec![(
                        PaletteItem::new(
                            &format!("{name}: a built-in layout has this name, so choose another"),
                            "",
                            "",
                            0,
                        ),
                        Action::Nothing,
                    )]
                } else {
                    vec![(
                        PaletteItem::new(&format!("Save layout: {name}"), "", "Enter", 0),
                        Action::SaveLayout(name.to_string()),
                    )]
                }
            }
            Mode::Everything => match query.strip_prefix(':') {
                Some(number) => {
                    let row = number
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|row| (1..=self.rows).contains(row));
                    let item = match row {
                        // The label starts with what was typed, so it matches.
                        Some(row) => (
                            PaletteItem::new(
                                &format!(":{number}  Go to row {row}"),
                                "",
                                "Enter",
                                0,
                            ),
                            Action::GoToRow(row - 1),
                        ),
                        None => (
                            PaletteItem::new(
                                &format!(":{number}  Type a row number from 1 to {}", self.rows),
                                "",
                                "",
                                0,
                            ),
                            Action::Nothing,
                        ),
                    };
                    vec![item]
                }
                None => self.everything.clone(),
            },
            Mode::Watch => {
                // What's typed comes first, then searches from the boxes.
                let text = query.trim();
                let mut listed = Vec::new();
                if !text.is_empty() {
                    listed.push(match super::search::parse(text) {
                        Ok(_) => (
                            PaletteItem::new(&format!("Watch for {text}"), "", "Enter", 0),
                            Action::Watch(text.to_string()),
                        ),
                        Err(error) => (
                            PaletteItem::new(&format!("{text}: {error}"), "", "", 0),
                            Action::Nothing,
                        ),
                    });
                }
                listed.extend(self.everything.iter().cloned());
                listed
            }
            Mode::Computer => computer_entries(&query, &self.everything),
            Mode::HideStarting => {
                let start = query.trim().trim_end_matches('*').trim_end();
                // Labels show what's typed as it is, as the palette lists
                // only lines whose label matches it.
                if start.chars().count() < SHORTEST_START {
                    vec![(
                        PaletteItem::new(
                            &format!("{query}: type at least {SHORTEST_START} characters"),
                            "",
                            "",
                            0,
                        ),
                        Action::Nothing,
                    )]
                } else {
                    let rows = match &self.kinds {
                        None => "Counting this log's rows...".to_string(),
                        // Only kinds starting as the row does were counted.
                        Some(counted) if !start.starts_with(counted.from.as_str()) => {
                            "Not counted, as it doesn't start as the row does".to_string()
                        }
                        Some(counted) => {
                            let rows: usize = counted
                                .kinds
                                .iter()
                                .filter(|(kind, _)| kind.starts_with(start))
                                .map(|(_, count)| count)
                                .sum();
                            let at_least = if counted.partial { "At least " } else { "" };
                            match rows {
                                1 => format!("{at_least}1 row in this log starts this way"),
                                rows => format!(
                                    "{at_least}{} rows in this log start this way",
                                    with_commas(rows)
                                ),
                            }
                        }
                    };
                    vec![(
                        PaletteItem::new(
                            &format!("Hide rows starting with: {query}"),
                            &rows,
                            "Enter",
                            0,
                        ),
                        Action::HideStarting(start.to_string()),
                    )]
                }
            }
            Mode::Font(_) | Mode::Keys | Mode::EventLogs | Mode::Hidden => self.everything.clone(),
        };
        let (mut items, actions): (Vec<PaletteItem>, Vec<Action>) = listed.into_iter().unzip();
        for (id, item) in items.iter_mut().enumerate() {
            item.id = id as u32;
        }
        self.palette.set_items(items);
        self.actions = actions;
        self.query = query;
    }

    pub fn arrange(&mut self, area: Rect) {
        self.palette.arrange(area);
    }

    pub fn handle(&mut self, event: Event, canvas: &mut dyn Canvas) -> Outcome {
        let response = self.palette.handle(event, canvas);
        if self.palette.query() != self.query {
            self.refresh();
        }
        Outcome {
            redraw: response.redraw,
            chosen: response
                .chosen
                .and_then(|id| self.actions.get(id as usize).cloned()),
            cancelled: response.cancelled,
            copy: response.copy,
            wants_paste: response.wants_paste,
        }
    }

    /// Adds pasted text to what's typed.
    pub fn paste(&mut self, text: &str) {
        if self.palette.paste(text) {
            self.refresh();
        }
    }

    /// Draws the palette and returns its caret, for the IME.
    pub fn draw(&mut self, canvas: &mut dyn Canvas, theme: &Theme) -> Point {
        let placeholder = self.placeholder();
        self.palette.draw(canvas, theme, placeholder)
    }
}

/// What Open computer lists for what's typed: with nothing, the recent PCs,
/// and otherwise what a PC of that name can have, then recent PCs like it.
/// Labels start with what's typed, as only those matching it are listed. A
/// word after the name narrows the list, as in `PC1 updates`.
fn computer_entries(query: &str, recent: &[(PaletteItem, Action)]) -> Vec<(PaletteItem, Action)> {
    let typed = query.trim();
    if typed.is_empty() {
        return recent.to_vec();
    }
    if let Some((name, path)) = computer::share_path(typed) {
        return vec![(
            PaletteItem::new(&format!("Open {typed}"), "", "Enter", 0),
            Action::SharePath(name, path),
        )];
    }
    let first = typed.split_whitespace().next().unwrap_or_default();
    let Some(name) = computer::name_in(first) else {
        return vec![(
            PaletteItem::new(&format!("{typed}: this isn't a PC's name"), "", "", 0),
            Action::Nothing,
        )];
    };
    let mut listed: Vec<(PaletteItem, Action)> = computer::offers(name)
        .into_iter()
        .map(|(label, detail, offer)| {
            (
                PaletteItem::new(&format!("{first}: {label}"), &detail, "", 0),
                Action::OnComputer(name.to_string(), offer),
            )
        })
        .collect();
    let like = |recent: &str| {
        recent.to_lowercase().contains(&name.to_lowercase()) && !recent.eq_ignore_ascii_case(name)
    };
    // One being typed again comes before what the part typed so far would open.
    let recent = recent
        .iter()
        .filter(|(_, action)| matches!(action, Action::Computer(recent) if like(recent)));
    listed.splice(0..0, recent.cloned());
    listed
}

#[cfg(test)]
mod tests {
    use super::*;
    use tv_ui::recording::RecordingCanvas;
    use tv_ui::{Key, Modifiers};

    fn type_text(palette: &mut CommandPalette, text: &str) -> Outcome {
        let mut canvas = RecordingCanvas::new();
        palette.arrange(Rect::new(0.0, 0.0, 800.0, 600.0));
        let mut outcome = Outcome::default();
        for character in text.chars() {
            outcome = palette.handle(Event::Char(character), &mut canvas);
        }
        outcome
    }

    fn enter(palette: &mut CommandPalette) -> Option<Action> {
        palette
            .handle(
                Event::KeyDown(Key::Enter, Modifiers::default()),
                &mut RecordingCanvas::new(),
            )
            .chosen
    }

    fn everything() -> Vec<(PaletteItem, Action)> {
        vec![
            (
                PaletteItem::new("Open...", "", "Ctrl+O", 0),
                Action::Command(1),
            ),
            (
                PaletteItem::new("Toggle bookmark", "", "Ctrl+D", 0),
                Action::Command(32),
            ),
            (
                PaletteItem::new("PolicyAgent.log", "Open tab", "", 0),
                Action::Tab(0),
            ),
        ]
    }

    #[test]
    fn every_palette_but_the_everyday_one_names_itself() {
        let everyday = CommandPalette::open(Mode::Everything, everything(), 100, "");
        assert_eq!(everyday.palette.title(), None);
        for mode in [
            Mode::HideStarting,
            Mode::Computer,
            Mode::EventLogs,
            Mode::Hidden,
            Mode::SavePreset,
        ] {
            let palette = CommandPalette::open(mode, Vec::new(), 100, "");
            assert_eq!(palette.palette.title(), Some(palette.title()), "{mode:?}");
        }
    }

    #[test]
    fn a_pcs_name_lists_what_it_can_have() {
        let recent = vec![(
            PaletteItem::new("PC-1842", "Recent PC", "", 0),
            Action::Computer("PC-1842".to_string()),
        )];
        let mut palette = CommandPalette::open(Mode::Computer, recent, 0, "");
        assert_eq!(palette.palette.match_count(), 1, "the recent PCs");
        type_text(&mut palette, "PC-18");
        assert_eq!(
            palette.action_at(0),
            Some(Action::Computer("PC-1842".to_string())),
            "one like it comes first"
        );
        type_text(&mut palette, "42");
        let Some(Action::OnComputer(name, Offer::Folder(folder))) = enter(&mut palette) else {
            panic!("the client's folder comes first");
        };
        assert_eq!(name, "PC-1842");
        assert_eq!(folder, PathBuf::from(r"\\PC-1842\c$\Windows\CCM\Logs"));
        type_text(&mut palette, " updates logs");
        assert_eq!(
            palette.action_at(0),
            Some(Action::OnComputer("PC-1842".to_string(), Offer::Set(0)))
        );
    }

    #[test]
    fn a_pasted_path_opens_as_it_is_and_other_text_opens_nothing() {
        let path = r"\\PC1\c$\Temp\my logs";
        let palette = CommandPalette::open(Mode::Computer, Vec::new(), 0, path);
        assert_eq!(
            palette.action_at(0),
            Some(Action::SharePath("PC1".to_string(), PathBuf::from(path)))
        );
        let palette = CommandPalette::open(Mode::Computer, Vec::new(), 0, "pc?");
        assert_eq!(palette.action_at(0), Some(Action::Nothing));
    }

    #[test]
    fn typing_narrows_the_list_and_enter_chooses() {
        let mut palette = CommandPalette::open(Mode::Everything, everything(), 100, "");
        assert_eq!(palette.palette.match_count(), 3);
        type_text(&mut palette, "bkmk");
        assert_eq!(palette.palette.match_count(), 1);
        assert_eq!(enter(&mut palette), Some(Action::Command(32)));
    }

    #[test]
    fn a_colon_and_a_number_goes_to_that_row() {
        let mut palette = CommandPalette::open(Mode::Everything, everything(), 100, ":");
        assert_eq!(
            enter(&mut palette),
            Some(Action::Nothing),
            "a hint until a number is typed"
        );
        type_text(&mut palette, "42");
        assert_eq!(enter(&mut palette), Some(Action::GoToRow(41)));
        type_text(&mut palette, "0");
        assert_eq!(
            enter(&mut palette),
            Some(Action::Nothing),
            "row 420 is past the end"
        );
    }

    #[test]
    fn saving_a_preset_asks_for_its_name() {
        let mut palette = CommandPalette::open(Mode::SavePreset, Vec::new(), 100, "");
        assert_eq!(palette.palette.match_count(), 0);
        type_text(&mut palette, "Download errors");
        assert_eq!(
            enter(&mut palette),
            Some(Action::SavePreset("Download errors".to_string()))
        );
    }

    #[test]
    fn saving_a_layout_refuses_built_in_names() {
        let mut palette = CommandPalette::open(Mode::SaveLayout, Vec::new(), 100, "");
        type_text(&mut palette, "cmtrace");
        assert_eq!(enter(&mut palette), Some(Action::Nothing));
        assert!(palette
            .palette
            .matched_item(0)
            .is_some_and(|item| item.label.contains("a built-in layout has this name")));
        type_text(&mut palette, " wide");
        assert_eq!(
            enter(&mut palette),
            Some(Action::SaveLayout("cmtrace wide".to_string()))
        );
    }

    #[test]
    fn escape_cancels() {
        let mut palette = CommandPalette::open(Mode::Everything, everything(), 100, "");
        let outcome = palette.handle(
            Event::KeyDown(Key::Escape, Modifiers::default()),
            &mut RecordingCanvas::new(),
        );
        assert!(outcome.cancelled);
    }
}
