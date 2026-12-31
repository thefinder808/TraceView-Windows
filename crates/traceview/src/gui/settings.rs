//! Saved settings: theme, layout and named layouts, recent files, filter
//! presets, search history and highlight rules, in one TOML file a person can also edit by hand. It lives in `%APPDATA%\TraceView`, or
//! beside the EXE when a `traceview.toml` is already there, which makes a copy
//! portable.
//!
//! The file is read at launch, before the first frame, so the window opens in
//! the right theme, and again whenever it's edited elsewhere (see `reload`).
//! Saving happens on a background thread, because `%APPDATA%` can be
//! redirected to a network share, and never writes over an edit it hasn't
//! seen.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

pub const FILE_NAME: &str = "traceview.toml";
/// Lists are capped so a hand-edited or shared file can't make menus unusable.
const MOST_RECENT: usize = 20;
const MOST_PRESETS: usize = 100;
const MOST_BOOKMARKED_LOGS: usize = 200;
const MOST_BOOKMARKS_PER_LOG: usize = 10_000;
pub const MOST_RULES: usize = 100;
const MOST_COLUMN_LAYOUTS: usize = 20;
const MOST_COLUMNS: usize = 20;
const MOST_KEYS: usize = 200;
pub const MOST_FORMATS: usize = 50;
pub const MOST_LAYOUTS: usize = 50;
/// Each box keeps this many recent searches, and this many pinned ones.
const MOST_SEARCHES: usize = 20;
pub const MOST_PINNED: usize = 50;
/// Longer searches aren't kept. It's the boxes' own limit.
const LONGEST_SEARCH: usize = 2000;
const MOST_NOISY_LOGS: usize = 200;
pub const MOST_HIDDEN_PER_LOG: usize = 1000;
/// A kind ending in `*`, for rows that start a certain way, needs at least
/// this many characters before it, so a word or two can't hide too much.
pub const SHORTEST_START: usize = 8;
const HEADER: &str = "# TraceView settings. A running TraceView loads changes saved here within a\n# second. If a line has a mistake, it says so and saves nothing until it's fixed.\n\n";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "System", to follow Windows' light or dark setting, or a theme's name.
    pub theme: String,
    pub details_pane: bool,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub chips: bool,
    pub histogram: bool,
    /// Logs opened lately, newest first.
    pub recent: Vec<String>,
    /// Folders opened lately, newest first.
    pub recent_folders: Vec<String>,
    /// Other PCs whose logs were opened by name lately, newest first.
    pub recent_computers: Vec<String>,
    pub presets: Vec<Preset>,
    /// Bookmarked rows, by log path in lower case. Rows count from 0.
    pub bookmarks: BTreeMap<String, Vec<u32>>,
    /// Turns every highlight rule on or off at once.
    pub highlighting: bool,
    /// Highlight rules, first match first.
    pub rules: Vec<Rule>,
    /// The grid's columns for each log format, by format name, such as `sccm`.
    pub columns: BTreeMap<String, Vec<ColumnSetting>>,
    pub fonts: FontSettings,
    /// Shortcuts changed from the defaults, by command name, such as
    /// `find = "Ctrl+J"`. An empty one means no shortcut.
    pub keys: BTreeMap<String, String>,
    /// Log formats defined by a pattern, tried in order.
    pub formats: Vec<FormatSetting>,
    /// Arrangements of panes saved under a name, after the built-in ones.
    pub layouts: Vec<LayoutSetting>,
    /// Checks GitHub once a day for a newer version, and installs it over
    /// the copy `traceview setup` installed.
    pub check_for_updates: bool,
    /// Opens a log in a tab of the window already open, rather than in a
    /// window of its own.
    pub open_in_tabs: bool,
    /// Searches run in the filter box, which its history list offers again.
    pub filter_history: SearchHistory,
    /// Searches run in the find box.
    pub find_history: SearchHistory,
    /// Kinds of row hidden as noise, by log name in lower case, such as
    /// `wuahandler.log`. Each kind is a row's template: its message with the
    /// numbers, codes and IDs that vary written as `<n>`, `<hex>` or `<guid>`.
    pub noise: BTreeMap<String, Vec<String>>,
    /// Kinds of row an AI agent hid, with `traceview noise add`, by log name
    /// as in `noise`. Kept apart, so the window can say who hid them.
    pub agent_noise: BTreeMap<String, Vec<String>>,
}

/// Searches run in a box, for its history list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHistory {
    /// Kept at the top of the list, in the order they were pinned.
    pub pinned: Vec<String>,
    /// The latest searches that aren't pinned, newest first.
    pub recent: Vec<String>,
}

impl SearchHistory {
    /// Puts a search first among the recent ones. A pinned search stays where
    /// it is. Returns true if anything changed, so repeating the latest
    /// search, as F3 does, saves nothing.
    pub fn add(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty()
            || text.chars().count() > LONGEST_SEARCH
            || self.is_pinned(text)
            || self.recent.first().is_some_and(|first| first == text)
        {
            return false;
        }
        self.recent.retain(|recent| recent != text);
        self.recent.insert(0, text.to_string());
        self.recent.truncate(MOST_SEARCHES);
        true
    }

    pub fn is_pinned(&self, text: &str) -> bool {
        self.pinned.iter().any(|pinned| pinned == text)
    }

    /// Pins a search, or unpins it back to the top of the recent ones.
    /// Returns false if it can't be pinned, as [`MOST_PINNED`] already are.
    pub fn toggle_pin(&mut self, text: &str) -> bool {
        if let Some(at) = self.pinned.iter().position(|pinned| pinned == text) {
            self.pinned.remove(at);
            self.recent.insert(0, text.to_string());
            self.recent.truncate(MOST_SEARCHES);
            return true;
        }
        if self.pinned.len() >= MOST_PINNED {
            return false;
        }
        self.recent.retain(|recent| recent != text);
        self.pinned.push(text.to_string());
        true
    }

    /// Forgets a search, pinned or not.
    pub fn remove(&mut self, text: &str) {
        self.pinned.retain(|pinned| pinned != text);
        self.recent.retain(|recent| recent != text);
    }

    /// Forgets the recent searches, keeping the pinned ones.
    pub fn clear_recent(&mut self) {
        self.recent.clear();
    }

    /// Keeps a hand-edited list to the rules: no blanks, repeats or searches
    /// longer than a box takes, nothing both pinned and recent, and no more
    /// than the most of each.
    fn tidy(&mut self) {
        let mut seen = BTreeSet::new();
        let mut keep = |search: &String| {
            !search.trim().is_empty()
                && search.chars().count() <= LONGEST_SEARCH
                && seen.insert(search.clone())
        };
        self.pinned.retain(&mut keep);
        self.pinned.truncate(MOST_PINNED);
        self.recent.retain(&mut keep);
        self.recent.truncate(MOST_SEARCHES);
    }
}

/// Which panes show, saved under a name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSetting {
    pub name: String,
    pub sidebar: bool,
    /// In pixels at 100% display scale, or none to leave the width as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    pub chips: bool,
    pub histogram: bool,
    pub details_pane: bool,
}

/// A log format defined by a pattern. Named groups say where each part of a
/// line is: `time`, `level`, `component`, `thread`, `source` and `message`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormatSetting {
    pub name: String,
    pub pattern: String,
    /// File names it's for, separated by `;`, with `*` and `?` wildcards.
    /// Logs with other names still use it when most of their lines match.
    pub files: String,
    /// Reads dates such as `31/01/2026` day first.
    pub day_first: bool,
}

impl FormatSetting {
    pub fn compile(&self) -> Result<tv_engine::CustomFormat, String> {
        tv_engine::CustomFormat::new(&self.name, &self.pattern, &self.files, self.day_first)
    }
}

/// The formats in settings that can be used, ready to read logs with. One
/// with a mistake is left out until it's fixed.
pub fn compile_formats(formats: &[FormatSetting]) -> Vec<std::sync::Arc<tv_engine::CustomFormat>> {
    formats
        .iter()
        .filter_map(|format| format.compile().ok())
        .map(std::sync::Arc::new)
        .collect()
}

/// Fonts by the names Windows lists them under, with sizes in pixels at 100%
/// display scale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontSettings {
    pub log_font: String,
    pub log_size: f32,
    /// `compact`, `normal` or `roomy`.
    pub row_spacing: String,
    pub window_font: String,
    pub window_size: f32,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            log_font: "Consolas".to_string(),
            log_size: 13.0,
            row_spacing: "normal".to_string(),
            window_font: "Segoe UI".to_string(),
            window_size: 12.0,
        }
    }
}

/// One grid column, as saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnSetting {
    /// Such as `time`, `thread` or `message`.
    pub name: String,
    /// In characters of the grid font.
    pub width: f32,
    pub shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "System".to_string(),
            details_pane: true,
            sidebar: false,
            sidebar_width: super::sidebar::DEFAULT_WIDTH,
            chips: true,
            histogram: true,
            recent: Vec::new(),
            recent_folders: Vec::new(),
            recent_computers: Vec::new(),
            presets: Vec::new(),
            bookmarks: BTreeMap::new(),
            highlighting: true,
            rules: Vec::new(),
            columns: BTreeMap::new(),
            fonts: FontSettings::default(),
            keys: BTreeMap::new(),
            formats: Vec::new(),
            layouts: Vec::new(),
            check_for_updates: true,
            open_in_tabs: true,
            filter_history: SearchHistory::default(),
            find_history: SearchHistory::default(),
            noise: BTreeMap::new(),
            agent_noise: BTreeMap::new(),
        }
    }
}

/// A highlight rule. The first turned-on rule that matches a row decides how
/// it's drawn. Names are kept as text, so a file from a newer version with a
/// color this one doesn't know still loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    /// Filter box text, such as `download failed level:error`.
    pub pattern: String,
    /// A color's name, such as `blue`.
    pub color: String,
    /// `row` colors the whole row, and `marker` puts a mark by its number.
    pub style: String,
    pub enabled: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            color: "yellow".to_string(),
            style: "row".to_string(),
            enabled: true,
        }
    }
}

/// A saved filter, recalled by name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    /// Filter box text, such as `failed level:warning`.
    pub filter: String,
    /// The severity chip that was on, such as `error`, or empty for none.
    pub level: String,
}

fn bookmark_key(log: &Path) -> String {
    log.to_string_lossy().to_lowercase()
}

/// The name a log's noise list is kept under: its file name in lower case,
/// with any rotation left out, so `WUAHandler.lo_` shares the list of
/// `WUAHandler.log`, from any PC.
pub fn noise_key(log: &Path) -> String {
    noise_name(log).to_lowercase()
}

/// The log name a noise list is for, as people read it, such as
/// `WUAHandler.log` for `WUAHandler.lo_`.
pub fn noise_name(log: &Path) -> String {
    let name = log
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    super::places::current_name(&name).unwrap_or(name)
}

/// The name a log's noise list is kept under, from a log's name as typed,
/// such as `WUAHandler`, `WUAHandler.log` or `WUAHandler.lo_`.
pub fn noise_key_for_name(name: &str) -> String {
    noise_key(Path::new(&super::places::typed_log_name(name)))
}

/// Checks a kind ending in `*`, which takes in every row that starts with
/// the text before it, isn't too short.
fn check_start(template: &str) -> Result<(), String> {
    match template.strip_suffix('*') {
        Some(start) if start.trim().chars().count() < SHORTEST_START => Err(format!(
            "rows starting with fewer than {SHORTEST_START} characters can't be hidden, so a word or two can't hide too much"
        )),
        _ => Ok(()),
    }
}

/// Adds a kind of row to one of the noise lists, unless it's there already.
/// Returns false if it was.
fn add_kind(
    lists: &mut BTreeMap<String, Vec<String>>,
    key: String,
    template: &str,
) -> Result<bool, String> {
    if !lists.contains_key(&key) && lists.len() >= MOST_NOISY_LOGS {
        return Err(format!(
            "Rows are hidden in {MOST_NOISY_LOGS} kinds of log already, so show some again first"
        ));
    }
    let list = lists.entry(key).or_default();
    if list.iter().any(|hidden| hidden == template) {
        return Ok(false);
    }
    if list.len() >= MOST_HIDDEN_PER_LOG {
        return Err(format!(
            "{MOST_HIDDEN_PER_LOG} kinds of row are hidden in this log already, so show some again first"
        ));
    }
    list.push(template.to_string());
    Ok(true)
}

/// Takes a kind of row out of one of the noise lists. Returns false if it
/// wasn't there.
fn remove_kind(lists: &mut BTreeMap<String, Vec<String>>, key: &str, template: &str) -> bool {
    let Some(list) = lists.get_mut(key) else {
        return false;
    };
    let before = list.len();
    list.retain(|hidden| hidden != template);
    let removed = list.len() < before;
    if list.is_empty() {
        lists.remove(key);
    }
    removed
}

/// Keeps hand-edited noise lists to the rules: no blanks or repeats, and no
/// more than the most of each.
fn tidy_lists(lists: &mut BTreeMap<String, Vec<String>>) {
    for hidden in lists.values_mut() {
        let mut seen = BTreeSet::new();
        hidden.retain(|template| !template.trim().is_empty() && seen.insert(template.clone()));
        hidden.truncate(MOST_HIDDEN_PER_LOG);
    }
    lists.retain(|_, hidden| !hidden.is_empty());
    while lists.len() > MOST_NOISY_LOGS {
        lists.pop_last();
    }
}

/// The kinds of row the noise lists hide in any of these logs.
pub fn hidden_in(noise: &BTreeMap<String, Vec<String>>, logs: &[PathBuf]) -> Vec<String> {
    let mut hidden: Vec<String> = logs
        .iter()
        .filter_map(|log| noise.get(&noise_key(log)))
        .flatten()
        .cloned()
        .collect();
    hidden.sort();
    hidden.dedup();
    hidden
}

/// Windows paths ignore case.
fn same_path(first: &str, second: &str) -> bool {
    first.eq_ignore_ascii_case(second) || first.to_lowercase() == second.to_lowercase()
}

impl Settings {
    /// Puts a log first in the recent list.
    pub fn add_recent(&mut self, path: &Path) {
        // A path that isn't valid Unicode can't be saved as text, so it isn't kept.
        let Some(path) = path.to_str() else { return };
        self.recent.retain(|recent| !same_path(recent, path));
        self.recent.insert(0, path.to_string());
        self.recent.truncate(MOST_RECENT);
    }

    pub fn add_recent_folder(&mut self, folder: &Path) {
        let Some(folder) = folder.to_str() else {
            return;
        };
        self.recent_folders
            .retain(|recent| !same_path(recent, folder));
        self.recent_folders.insert(0, folder.to_string());
        self.recent_folders.truncate(MOST_RECENT);
    }

    /// Puts a PC first in the recent list.
    pub fn add_recent_computer(&mut self, name: &str) {
        self.forget_computer(name);
        self.recent_computers.insert(0, name.to_string());
        self.recent_computers.truncate(MOST_RECENT);
    }

    pub fn forget_computer(&mut self, name: &str) {
        self.recent_computers
            .retain(|recent| !recent.eq_ignore_ascii_case(name));
    }

    pub fn bookmarks_for(&self, log: &Path) -> BTreeSet<u32> {
        self.bookmarks
            .get(&bookmark_key(log))
            .map_or_else(BTreeSet::new, |rows| rows.iter().copied().collect())
    }

    /// Saves a log's bookmarks, forgetting the log when it has none.
    pub fn set_bookmarks(&mut self, log: &Path, rows: &BTreeSet<u32>) {
        let key = bookmark_key(log);
        if rows.is_empty() {
            self.bookmarks.remove(&key);
        } else if self.bookmarks.contains_key(&key) || self.bookmarks.len() < MOST_BOOKMARKED_LOGS {
            self.bookmarks.insert(
                key,
                rows.iter().copied().take(MOST_BOOKMARKS_PER_LOG).collect(),
            );
        }
    }

    /// The kinds of row hidden in any of these logs, as a merged tab hides
    /// what each of its logs' lists names.
    pub fn hidden_for(&self, logs: &[PathBuf]) -> Vec<String> {
        let mut hidden = hidden_in(&self.noise, logs);
        hidden.extend(hidden_in(&self.agent_noise, logs));
        hidden.sort();
        hidden.dedup();
        hidden
    }

    /// Hides a kind of row in every log with this one's name. Returns false
    /// if it was hidden already. One an agent hid becomes the window's own.
    pub fn hide(&mut self, log: &Path, template: &str) -> Result<bool, String> {
        if template.trim().is_empty() {
            return Err(
                "This row has no message, so there's nothing to tell its kind by".to_string(),
            );
        }
        check_start(template)?;
        let key = noise_key(log);
        // Added before it's taken from the agent's list, so a full list
        // leaves it where it was.
        let added = add_kind(&mut self.noise, key.clone(), template)?;
        let was_agents = remove_kind(&mut self.agent_noise, &key, template);
        Ok(added || was_agents)
    }

    /// Hides a kind of row in logs of this name for an AI agent, as
    /// `traceview noise add` does, marked as the agent's. Returns false if it
    /// was hidden already, by the window or an agent.
    pub fn hide_by_agent(&mut self, log_name: &str, template: &str) -> Result<bool, String> {
        if template.trim().is_empty() {
            return Err("the template is empty".to_string());
        }
        check_start(template)?;
        let key = noise_key_for_name(log_name);
        if key == ".log" {
            return Err("the log's name is empty".to_string());
        }
        if self
            .noise
            .get(&key)
            .is_some_and(|list| list.iter().any(|hidden| hidden == template))
        {
            return Ok(false);
        }
        add_kind(&mut self.agent_noise, key, template)
    }

    /// Shows again a kind of row an AI agent hid. Returns false if no agent
    /// hid it, as kinds hidden in the window are shown again there.
    pub fn unhide_by_agent(&mut self, log_name: &str, template: &str) -> bool {
        remove_kind(
            &mut self.agent_noise,
            &noise_key_for_name(log_name),
            template,
        )
    }

    /// Whether an AI agent hid this kind of row, rather than the window.
    pub fn agent_hid(&self, key: &str, template: &str) -> bool {
        self.agent_noise
            .get(key)
            .is_some_and(|list| list.iter().any(|hidden| hidden == template))
    }

    /// Shows a kind of row again in logs whose list is kept under `key`,
    /// whoever hid it.
    pub fn unhide(&mut self, key: &str, template: &str) {
        remove_kind(&mut self.noise, key, template);
        remove_kind(&mut self.agent_noise, key, template);
    }

    fn tidy(&mut self) {
        self.recent.truncate(MOST_RECENT);
        self.recent_computers.truncate(MOST_RECENT);
        self.presets.truncate(MOST_PRESETS);
        self.rules.truncate(MOST_RULES);
        while self.columns.len() > MOST_COLUMN_LAYOUTS {
            self.columns.pop_last();
        }
        for columns in self.columns.values_mut() {
            columns.truncate(MOST_COLUMNS);
        }
        while self.keys.len() > MOST_KEYS {
            self.keys.pop_last();
        }
        self.formats.truncate(MOST_FORMATS);
        self.layouts.truncate(MOST_LAYOUTS);
        self.filter_history.tidy();
        self.find_history.tidy();
        while self.bookmarks.len() > MOST_BOOKMARKED_LOGS {
            self.bookmarks.pop_last();
        }
        for rows in self.bookmarks.values_mut() {
            rows.truncate(MOST_BOOKMARKS_PER_LOG);
        }
        tidy_lists(&mut self.noise);
        // A kind in both lists is the window's.
        for (key, hidden) in &mut self.agent_noise {
            if let Some(own) = self.noise.get(key) {
                hidden.retain(|template| !own.contains(template));
            }
        }
        tidy_lists(&mut self.agent_noise);
    }
}

/// Reads settings text. Missing entries take their defaults, and unknown ones
/// are ignored, so files from older and newer versions both load.
pub fn parse(text: &str) -> Result<Settings, String> {
    let mut settings: Settings = toml::from_str(text).map_err(|error| {
        let line = error.span().map_or(0, |span| {
            text[..span.start.min(text.len())].lines().count().max(1)
        });
        format!("line {line}: {}", error.message().trim())
    })?;
    settings.tidy();
    Ok(settings)
}

/// The saved settings, as the command line reads them. A missing file gives
/// the defaults, and one with a mistake is an error.
pub fn read_saved() -> Result<Settings, String> {
    let path =
        location().ok_or("TraceView's settings folder isn't known, as %APPDATA% isn't set")?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            parse(&text).map_err(|error| format!("{} has a mistake: {error}", path.display()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(format!("couldn't read {}: {error}", path.display())),
    }
}

/// Changes the saved settings from outside the window, as the command line
/// does, through the same store, so an edit made elsewhere is never written
/// over. Reads the file back to say whether the change was saved.
pub fn change_saved<T>(
    change: impl FnOnce(&mut Settings) -> Result<T, String>,
) -> Result<T, String> {
    let path =
        location().ok_or("TraceView's settings folder isn't known, as %APPDATA% isn't set")?;
    let (store, mut settings, problem) = Store::open(Some(path.clone()));
    if let Some(problem) = problem {
        return Err(problem);
    }
    let outcome = change(&mut settings)?;
    store.save(&settings);
    // Waits for the save.
    drop(store);
    let saved = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse(&text).ok());
    if saved.as_ref() != Some(&settings) {
        return Err(format!(
            "{} changed while this was saved, so nothing was. Try again",
            path.display()
        ));
    }
    Ok(outcome)
}

/// Where settings live: beside the EXE if a settings file is there, which
/// makes that copy portable, otherwise `%APPDATA%\TraceView`.
pub fn location() -> Option<PathBuf> {
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|folder| folder.join(FILE_NAME)));
    if let Some(path) = beside_exe.filter(|path| path.is_file()) {
        return Some(path);
    }
    let app_data = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(app_data).join("TraceView").join(FILE_NAME))
}

/// What the file holds as far as TraceView knows: the text it last read or
/// wrote there. A file that doesn't match was changed elsewhere, so it's
/// loaded rather than written over. `None` until a good file has been read.
pub type Known = Arc<Mutex<Option<String>>>;

pub fn lock(known: &Known) -> MutexGuard<'_, Option<String>> {
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Write {
    Save(String),
    /// The window took in this text from the file, so saving over it is safe.
    Loaded(Option<String>),
}

/// Saves settings in the background, newest first, and never over an edit
/// made elsewhere that hasn't been loaded yet.
pub struct Store {
    writes: Option<Sender<Write>>,
    writer: Option<JoinHandle<()>>,
    /// The settings file, so files that go with it, such as themes, sit beside it.
    path: Option<PathBuf>,
    known: Known,
}

impl Store {
    /// A store that never writes, for tests, and for a settings file that
    /// can't be read at all.
    pub fn disabled() -> Self {
        Self {
            writes: None,
            writer: None,
            path: None,
            known: Known::default(),
        }
    }

    fn writing_to(path: PathBuf, text: Option<String>) -> Self {
        let (writes, receiver) = channel();
        let known: Known = Arc::new(Mutex::new(text));
        let (target, shared) = (path.clone(), known.clone());
        let writer = std::thread::spawn(move || write_settings(&target, &receiver, &shared));
        Self {
            writes: Some(writes),
            writer: Some(writer),
            path: Some(path),
            known,
        }
    }

    /// The folder the settings file is in, which files that go with it share.
    /// `None` for a store that doesn't write.
    pub fn folder(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// What the file holds as far as this store knows, for live reload to
    /// tell its own saves from edits made elsewhere.
    pub fn known(&self) -> Known {
        self.known.clone()
    }

    /// Reads the settings file. A missing file gives the defaults. A file with
    /// a mistake also gives the defaults, plus a message saying what's wrong,
    /// and nothing is saved over it until it's fixed and loaded.
    pub fn open(path: Option<PathBuf>) -> (Self, Settings, Option<String>) {
        let Some(path) = path else {
            return (Self::disabled(), Settings::default(), None);
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => match parse(&text) {
                Ok(settings) => (Self::writing_to(path, Some(text)), settings, None),
                Err(error) => {
                    let message = format!(
                        "Settings weren't loaded ({error}). Fix {}, and they'll load. Until then nothing is saved",
                        path.display()
                    );
                    (
                        Self::writing_to(path, None),
                        Settings::default(),
                        Some(message),
                    )
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (Self::writing_to(path, None), Settings::default(), None)
            }
            Err(error) => {
                let message = format!("Settings weren't loaded: {error}");
                (Self::disabled(), Settings::default(), Some(message))
            }
        }
    }

    pub fn save(&self, settings: &Settings) {
        if let (Some(writes), Ok(text)) = (&self.writes, toml::to_string_pretty(settings)) {
            let _ = writes.send(Write::Save(format!("{HEADER}{text}")));
        }
    }

    /// Says the window took in this text from the file, so later saves may
    /// replace it. It goes through the writer, after any save sent before it,
    /// so the window never waits for the file.
    pub fn loaded(&self, text: String) {
        if let Some(writes) = &self.writes {
            let _ = writes.send(Write::Loaded(Some(text)));
        }
    }
}

impl Drop for Store {
    /// Waits for the last save, so closing the window never loses a change.
    fn drop(&mut self) {
        self.writes = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn write_settings(path: &Path, writes: &Receiver<Write>, known: &Known) {
    while let Ok(first) = writes.recv() {
        let batch: Vec<Write> = std::iter::once(first).chain(writes.try_iter()).collect();
        // Only the newest save matters, but loads before it come first.
        let newest = batch
            .iter()
            .rposition(|write| matches!(write, Write::Save(_)));
        for (index, write) in batch.into_iter().enumerate() {
            match write {
                Write::Loaded(text) => *lock(known) = text,
                Write::Save(text) if Some(index) == newest => {
                    save_unless_changed(path, &text, known)
                }
                Write::Save(_) => {}
            }
        }
    }
}

/// Writes the settings, unless the file holds something other than what was
/// last read or written, which means it was edited elsewhere. That edit wins:
/// live reload loads it, and this save is dropped. The new text is written
/// beside the file first, so the check comes just before the swap. An edit
/// saved in the instant between them would still be replaced.
fn save_unless_changed(path: &Path, text: &str, known: &Known) {
    let mut known = lock(known);
    let temporary = path.with_extension("toml.tmp");
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&temporary, text));
    if written.is_err() {
        return;
    }
    let free = match std::fs::read_to_string(path) {
        Ok(current) => known.as_deref() == Some(current.as_str()),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    if free && std::fs::rename(&temporary, path).is_ok() {
        *known = Some(text.to_string());
    } else {
        let _ = std::fs::remove_file(&temporary);
    }
}

/// Writes beside the file, then swaps it in, so a crash mid-write never leaves
/// half a file.
pub(super) fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings").join(FILE_NAME);
        let mut settings = Settings {
            theme: "Console".to_string(),
            details_pane: false,
            ..Settings::default()
        };
        settings.add_recent(Path::new("C:\\Windows\\CCM\\Logs\\PolicyAgent.log"));
        settings.presets.push(Preset {
            name: "Download errors".to_string(),
            filter: "download".to_string(),
            level: "error".to_string(),
        });
        settings.rules.push(Rule {
            pattern: "/0x8007[0-9a-f]{4}/ level:warning".to_string(),
            color: "blue".to_string(),
            style: "marker".to_string(),
            enabled: false,
        });
        settings.filter_history.add("component:WUAHandler");
        settings.filter_history.toggle_pin("component:WUAHandler");
        settings.find_history.add("0x80070005");
        settings
            .hide(Path::new(r"C:\Logs\WUAHandler.log"), "Its a \"<n>\" source")
            .unwrap();
        let (store, _, problem) = Store::open(Some(path.clone()));
        assert_eq!(problem, None);
        store.save(&settings);
        drop(store);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# TraceView settings."));
        let (_, loaded, problem) = Store::open(Some(path));
        assert_eq!((loaded, problem), (settings, None));
    }

    #[test]
    fn an_agents_kinds_are_kept_apart_and_marked() {
        let mut settings = Settings::default();
        for name in [
            "WUAHandler",
            "WUAHandler.log",
            " wuahandler.LO_ ",
            "WUAHandler-20261130-101500",
        ] {
            assert_eq!(noise_key_for_name(name), "wuahandler.log", "{name}");
        }
        // A dot in a name isn't taken for an extension.
        assert_eq!(noise_key_for_name("setupapi.dev"), "setupapi.dev.log");
        assert_eq!(noise_key_for_name("setupapi.dev.log"), "setupapi.dev.log");
        assert_eq!(
            settings.hide_by_agent("WUAHandler", "Scan started"),
            Ok(true)
        );
        assert_eq!(
            settings.hide_by_agent("WUAHandler.log", "Scan started"),
            Ok(false)
        );
        assert!(settings.hide_by_agent("WUAHandler", " ").is_err());
        assert!(settings.hide_by_agent("", "Scan started").is_err());
        assert!(settings.agent_hid("wuahandler.log", "Scan started"));
        let log = PathBuf::from(r"D:\PC1\WUAHandler.lo_");
        assert_eq!(
            settings.hidden_for(std::slice::from_ref(&log)),
            ["Scan started"]
        );

        // One the window hid already isn't the agent's to add.
        settings.hide(&log, "Source added").unwrap();
        assert_eq!(
            settings.hide_by_agent("WUAHandler", "Source added"),
            Ok(false)
        );
        assert!(!settings.agent_hid("wuahandler.log", "Source added"));
        assert_eq!(
            settings.hidden_for(std::slice::from_ref(&log)),
            ["Scan started", "Source added"]
        );

        // An agent shows only its own again.
        assert!(!settings.unhide_by_agent("WUAHandler", "Source added"));
        assert!(settings.unhide_by_agent("WUAHandler", "Scan started"));
        assert!(settings.agent_noise.is_empty(), "an empty list goes");

        // Hiding an agent's kind in the window makes it the window's.
        settings.hide_by_agent("WUAHandler", "Retrying").unwrap();
        assert_eq!(settings.hide(&log, "Retrying"), Ok(true));
        assert!(!settings.agent_hid("wuahandler.log", "Retrying"));
        assert!(settings.noise["wuahandler.log"].contains(&"Retrying".to_string()));
        // The window shows any again, whoever hid it.
        settings.hide_by_agent("WUAHandler", "Done").unwrap();
        settings.unhide("wuahandler.log", "Done");
        assert!(settings.agent_noise.is_empty());

        // A full list leaves an agent's kind as it was.
        let full = Path::new(r"D:\Full.log");
        for number in 0..MOST_HIDDEN_PER_LOG {
            settings.hide(full, &format!("Kind {number:04}")).unwrap();
        }
        settings.hide_by_agent("Full", "The agent's").unwrap();
        assert!(settings.hide(full, "The agent's").is_err());
        assert!(
            settings.agent_hid("full.log", "The agent's"),
            "still hidden"
        );

        // Rows that start a certain way, but not with a word or two.
        assert_eq!(
            settings.hide_by_agent("WUAHandler", "Scan started for*"),
            Ok(true)
        );
        assert!(settings.hide_by_agent("WUAHandler", "Scan*").is_err());
        assert!(settings.hide(&log, "Failed  *").is_err());
        assert_eq!(settings.hide(&log, "Download of <n> failed*"), Ok(true));

        // A hand-edited file with a kind in both lists keeps it the window's.
        let edited = parse(
            "[noise]
\"a.log\" = [\"x\"]
[agent_noise]
\"a.log\" = [\"x\", \"y\"]
",
        )
        .unwrap();
        assert_eq!(edited.agent_noise["a.log"], ["y"]);
    }

    #[test]
    fn noise_lists_go_by_log_name_from_any_folder_or_rotation() {
        let mut settings = Settings::default();
        let log = Path::new(r"\\PC01\c$\Windows\CCM\Logs\WUAHandler.log");
        assert_eq!(settings.hide(log, "Scan started for <n> sources"), Ok(true));
        assert_eq!(
            settings.hide(log, "Scan started for <n> sources"),
            Ok(false)
        );
        assert!(settings.hide(log, "  ").is_err());
        assert_eq!(noise_key(log), "wuahandler.log");
        for other in [
            r"D:\PC02\WUAHANDLER.LOG",
            r"D:\PC02\WUAHandler.lo_",
            r"D:\PC02\WUAHandler-20261130-101500.log",
        ] {
            assert_eq!(
                settings.hidden_for(&[PathBuf::from(other)]),
                ["Scan started for <n> sources"],
                "{other}"
            );
        }
        assert!(settings
            .hidden_for(&[PathBuf::from(r"D:\UpdatesDeployment.log")])
            .is_empty());

        // A merged tab hides what each of its logs' lists names.
        let deployment = Path::new(r"D:\UpdatesDeployment.log");
        settings.hide(deployment, "Job error <hex>").unwrap();
        settings
            .hide(deployment, "Scan started for <n> sources")
            .unwrap();
        let merged = [log.to_path_buf(), deployment.to_path_buf()];
        assert_eq!(
            settings.hidden_for(&merged),
            ["Job error <hex>", "Scan started for <n> sources"]
        );

        settings.unhide("wuahandler.log", "Scan started for <n> sources");
        assert!(
            !settings.noise.contains_key("wuahandler.log"),
            "an empty list goes"
        );
        assert_eq!(settings.hidden_for(&merged).len(), 2);

        let edited =
            parse("[noise]\n\"a.log\" = [\"x\", \"\", \"x\", \"y\"]\n\"b.log\" = []\n").unwrap();
        assert_eq!(edited.noise.len(), 1);
        assert_eq!(edited.noise["a.log"], ["x", "y"]);
    }

    #[test]
    fn missing_and_unknown_entries_are_fine() {
        let settings = parse("theme = \"Classic\"\nsomething_newer = 3\n").unwrap();
        assert_eq!(settings.theme, "Classic");
        assert!(settings.details_pane);
        assert_eq!(parse("").unwrap(), Settings::default());
    }

    #[test]
    fn a_mistake_gives_defaults_and_leaves_the_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let broken = "theme = \"Console\"\ndetails_pane = maybe\n";
        std::fs::write(&path, broken).unwrap();
        let (store, settings, problem) = Store::open(Some(path.clone()));
        assert_eq!(settings, Settings::default());
        let problem = problem.unwrap();
        assert!(problem.contains("line 2"), "{problem}");
        store.save(&Settings::default());
        drop(store);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn recent_logs_are_newest_first_without_repeats() {
        let mut settings = Settings::default();
        for name in ["a.log", "b.log", "A.LOG"] {
            settings.add_recent(Path::new(name));
        }
        assert_eq!(settings.recent, ["A.LOG", "b.log"]);
        for number in 0..50 {
            settings.add_recent(Path::new(&format!("{number}.log")));
        }
        assert_eq!(settings.recent.len(), MOST_RECENT);
        assert_eq!(settings.recent[0], "49.log");
    }

    #[test]
    fn searches_are_newest_first_and_pins_stay_put() {
        let mut history = SearchHistory::default();
        assert!(history.add("error"));
        assert!(history.add(" 0x80070005 "), "it's trimmed");
        assert!(
            !history.add("0x80070005"),
            "repeating the latest changes nothing"
        );
        assert!(!history.add("   "));
        assert!(!history.add(&"x".repeat(LONGEST_SEARCH + 1)));
        assert!(history.add("error"));
        assert_eq!(history.recent, ["error", "0x80070005"]);

        assert!(history.toggle_pin("0x80070005"));
        assert_eq!(history.pinned, ["0x80070005"]);
        assert_eq!(
            history.recent,
            ["error"],
            "a pinned search isn't recent too"
        );
        assert!(!history.add("0x80070005"), "it stays pinned");
        // Unpinned, it goes back to the top of the recent ones.
        assert!(history.toggle_pin("0x80070005"));
        assert_eq!(history.recent, ["0x80070005", "error"]);
        assert!(history.pinned.is_empty());

        for number in 0..50 {
            history.add(&format!("search {number}"));
        }
        assert_eq!(history.recent.len(), MOST_SEARCHES);
        assert_eq!(history.recent[0], "search 49");
        history.toggle_pin("search 49");
        history.clear_recent();
        assert_eq!(
            (history.pinned.len(), history.recent.len()),
            (1, 0),
            "clearing keeps pins"
        );
        history.remove("search 49");
        assert_eq!(history, SearchHistory::default());
    }

    #[test]
    fn pins_stop_at_the_most() {
        let mut history = SearchHistory::default();
        for number in 0..MOST_PINNED {
            assert!(history.toggle_pin(&format!("pin {number}")));
        }
        history.add("one more");
        assert!(!history.toggle_pin("one more"));
        assert_eq!(history.recent, ["one more"], "it stays recent");
    }

    #[test]
    fn hand_edited_search_lists_are_tidied() {
        let text = "[filter_history]\n\
                    pinned = [\"a\", \"a\", \"\"]\n\
                    recent = [\"b\", \"a\", \"b\", \" \"]\n";
        let settings = parse(text).unwrap();
        assert_eq!(settings.filter_history.pinned, ["a"]);
        assert_eq!(settings.filter_history.recent, ["b"]);
        assert_eq!(settings.find_history, SearchHistory::default());
        let huge = format!(
            "[find_history]\nrecent = [\"{}\", \"ok\"]\n",
            "x".repeat(LONGEST_SEARCH + 1)
        );
        assert_eq!(parse(&huge).unwrap().find_history.recent, ["ok"]);
    }

    #[test]
    fn huge_lists_are_cut_to_size() {
        let text: String = (0..500)
            .map(|number| format!("[[presets]]\nname = \"{number}\"\nfilter = \"x\"\n"))
            .collect();
        assert_eq!(parse(&text).unwrap().presets.len(), MOST_PRESETS);
    }

    #[test]
    fn many_quick_saves_end_with_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let (store, mut settings, _) = Store::open(Some(path.clone()));
        for number in 0..100 {
            settings.theme = format!("Theme {number}");
            store.save(&settings);
        }
        drop(store);
        assert_eq!(
            parse(&std::fs::read_to_string(&path).unwrap())
                .unwrap()
                .theme,
            "Theme 99"
        );
    }

    #[test]
    fn a_disabled_store_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        Store::disabled().save(&Settings::default());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
