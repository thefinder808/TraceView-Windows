//! The start page. With no log open, it offers buttons to open a log or a
//! folder, then recent folders and logs, then this PC's usual log folders with
//! their key logs, each one click away.
//!
//! Opening a folder, such as one of logs copied from another PC, lists its
//! logs here instead, newest first. Each is marked with how many errors and
//! warnings it has, counted in the background, so the logs worth reading
//! stand out before any is opened. A zip is listed like a folder, with the
//! logs in all its folders, and a folder's zips are listed among its logs.

use super::app::readable_size;
use super::places::{FolderJob, Listing, LogEntry, Place};
use super::settings::Settings;
use super::tab::{display_name, file_name, with_commas};
use crate::zipped;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tv_engine::time::Stamp;
use tv_engine::{CustomFormat, Level, LogFile};
use tv_platform::Waker;
use tv_ui::list_view::{elide, Cell, ListItem, ListView, COLUMN_GAP};
use tv_ui::{
    Align, Canvas, Color, Event, FontRole, Key, MouseButton, Point, Rect, TextStyle, Theme,
};

/// The page keeps to this width, so its lines stay easy to follow on a wide screen.
const MAX_WIDTH: f32 = 760.0;
const PADDING: f32 = 24.0;
const BUTTON_HEIGHT: f32 = 32.0;
/// Room inside the list's card, around the list.
const CARD_PADDING: f32 = 8.0;
const TITLE: TextStyle = TextStyle::new(FontRole::Title, Align::Left);
const HEADING_RIGHT: TextStyle = TextStyle::new(FontRole::UiStrong, Align::Right);
const BUTTON_PADDING: f32 = 14.0;
const BUTTON_GAP: f32 = 8.0;
const SHORTCUT_GAP: f32 = 10.0;
/// The list draws headings this far in, so it starts this far left of the
/// title for the two to line up.
const LIST_INDENT: f32 = 10.0;
/// Recent folders and logs listed at most. Settings keep more, for the palette.
const MOST_RECENT: usize = 10;
/// Logs larger than this aren't counted, so a huge one can't keep the disk busy.
const MOST_COUNTED_BYTES: u64 = 256 * 1024 * 1024;
const UI_LEFT: TextStyle = TextStyle::new(FontRole::Ui, Align::Left);
const KEY_LOG_INDENT: &str = "    ";
const INTRODUCTION: &str =
    "Open a log, or drop logs, a folder or a zip of logs anywhere in this window.";

/// What choosing something on the page does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Shows the Open dialog.
    OpenLog,
    /// Shows the dialog for choosing a folder.
    OpenFolder,
    /// Lists this PC's event logs to open one, as File > Open event log does.
    OpenEventLog,
    Open(PathBuf),
    Folder(PathBuf),
    /// Asks what to open on a PC whose logs were opened before.
    Computer(String),
    /// Leaves the folder, or the page when it's shown over open logs.
    Back,
    /// Installs this copy, which runs from somewhere else.
    Install,
    /// Lists a folder's logs in this order.
    Sort(Sort),
}

/// The order a folder's logs are listed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// Last written first, as they're listed.
    #[default]
    Newest,
    /// The most errors first, then the most warnings, then the newest.
    MostErrors,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Errors and critical rows.
    pub errors: u64,
    pub warnings: u64,
    pub rows: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Count {
    Waiting,
    Counted(Counts),
    /// Too large to count, or it couldn't be read.
    NotCounted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeResponse {
    pub redraw: bool,
    pub chosen: Option<Choice>,
}

pub struct Button {
    pub label: &'static str,
    pub shortcut: String,
    pub choice: Choice,
    pub rect: Rect,
    /// Whether a toggle, such as a folder's sort, is on. `None` for a button
    /// that only acts.
    pub pressed: Option<bool>,
}

/// Counts each log's errors and warnings on another thread, one log at a
/// time, and stops when dropped.
struct CountJob {
    results: Receiver<(usize, Option<Counts>)>,
    stop: Arc<AtomicBool>,
}

impl CountJob {
    fn start(logs: &[LogEntry], formats: Vec<Arc<CustomFormat>>, waker: &Waker) -> Self {
        let (sender, results) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let logs: Vec<(PathBuf, u64)> = logs
            .iter()
            .map(|log| (log.path.clone(), log.size))
            .collect();
        let (waker, stopped) = (waker.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut zips = zipped::Reader::default();
            for (index, (path, size)) in logs.into_iter().enumerate() {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let counts = (size <= MOST_COUNTED_BYTES)
                    .then(|| count(&path, &formats, &mut zips))
                    .flatten();
                if sender.send((index, counts)).is_err() {
                    return;
                }
                waker.wake();
            }
        });
        Self { results, stop }
    }
}

impl Drop for CountJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Reads a log's errors and warnings from its index, as its severity chips do.
/// A zip in a folder isn't counted, as its logs would all have to be read.
fn count(path: &Path, formats: &[Arc<CustomFormat>], zips: &mut zipped::Reader) -> Option<Counts> {
    if zipped::is_zip(path) {
        return None;
    }
    let (log, _) = match zipped::inside(path) {
        Some(inside) => zips.open(&inside, path, formats, MOST_COUNTED_BYTES),
        None => LogFile::open_with_formats(path, formats, &AtomicU64::new(0)),
    }
    .ok()?;
    let mut counts = Counts {
        rows: log.rows() as u64,
        ..Counts::default()
    };
    for row in 0..log.rows() {
        match log.level(row) {
            Level::Error | Level::Critical => counts.errors += 1,
            Level::Warning => counts.warnings += 1,
            _ => {}
        }
    }
    Some(counts)
}

fn plural(count: u64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

fn counts_text(count: Count) -> Option<String> {
    match count {
        Count::Waiting => Some("counting".to_string()),
        Count::NotCounted => None,
        Count::Counted(Counts {
            errors: 0,
            warnings: 0,
            ..
        }) => Some("no errors or warnings".to_string()),
        Count::Counted(Counts {
            errors: 0,
            warnings,
            ..
        }) => Some(plural(warnings, "warning", "warnings")),
        Count::Counted(Counts {
            errors,
            warnings: 0,
            ..
        }) => Some(plural(errors, "error", "errors")),
        Count::Counted(Counts {
            errors, warnings, ..
        }) => Some(format!(
            "{}, {}",
            plural(errors, "error", "errors"),
            plural(warnings, "warning", "warnings")
        )),
    }
}

fn folder_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

fn parent_label(path: &Path) -> String {
    if crate::events::log_name(path).is_some() {
        return "Event log on this PC".to_string();
    }
    path.parent()
        .map_or_else(String::new, |folder| folder.display().to_string())
}

struct Folder {
    path: PathBuf,
    /// For a zip opened from a folder shown here, that folder, to go back to.
    from: Option<PathBuf>,
    listing: Option<FolderJob>,
    logs: Vec<LogEntry>,
    counts: Vec<Count>,
    counting: Option<CountJob>,
    formats: Vec<Arc<CustomFormat>>,
    /// Logs in a zip that can't be unpacked.
    unreadable: usize,
    problem: Option<String>,
}

impl Folder {
    fn summary(&self) -> String {
        let path = self.path.display();
        if self.listing.is_some() {
            return format!("{path} · listing its logs");
        }
        if let Some(problem) = &self.problem {
            return format!("{path} · couldn't list it: {problem}");
        }
        let zips = self
            .logs
            .iter()
            .filter(|log| zipped::is_zip(&log.path))
            .count();
        let mut more = String::new();
        if zips > 0 {
            more = format!(" · {}", plural(zips as u64, "zip", "zips"));
        }
        if self.unreadable > 0 {
            more.push_str(&format!(
                " · {} encrypted or compressed in a way TraceView can't read",
                plural(self.unreadable as u64, "log is", "logs are")
            ));
        }
        let logs = self.logs.len() - zips;
        if logs == 0 {
            return if zips > 0 {
                format!("{path}{more}")
            } else {
                format!("{path} · no .log, .lo_ or .txt files to read here{more}")
            };
        }
        let of_logs = logs;
        let logs = plural(logs as u64, "log", "logs");
        let waiting = self
            .counts
            .iter()
            .filter(|count| **count == Count::Waiting)
            .count();
        if waiting > 0 {
            let done = of_logs - waiting;
            return format!("{path} · {logs}, counting errors in {done} of them so far{more}");
        }
        let counted = |wanted: fn(&Counts) -> bool| {
            self.counts
                .iter()
                .filter(|count| matches!(count, Count::Counted(counts) if wanted(counts)))
                .count()
        };
        let with_errors = counted(|counts| counts.errors > 0);
        let warnings_only = counted(|counts| counts.errors == 0 && counts.warnings > 0);
        let clean = counted(|counts| counts.errors == 0 && counts.warnings == 0);
        format!(
            "{path} · {logs}: {with_errors} with errors, {warnings_only} with warnings only, {clean} clean{more}"
        )
    }

    /// The names to list the logs by: their file names, and in a zip with
    /// logs in several folders, which can hold logs of the same name, the
    /// folder in the zip each is in.
    fn labels(&self) -> Vec<String> {
        let folder_of = |log: &LogEntry| log.path.parent().map(Path::to_path_buf);
        let first = self.logs.first().and_then(folder_of);
        let several = self.logs.iter().any(|log| folder_of(log) != first);
        self.logs
            .iter()
            .map(|log| {
                let name = file_name(&log.path);
                match folder_of(log)
                    .as_deref()
                    .and_then(|folder| folder.strip_prefix(&self.path).ok())
                    .filter(|inner| several && !inner.as_os_str().is_empty())
                {
                    Some(inner) => format!("{name} · {}", inner.display()),
                    None => name,
                }
            })
            .collect()
    }

    /// The logs in the order to list them, as indexes into `logs`. Logs not
    /// yet counted sort as if they had no errors.
    fn order(&self, sort: Sort) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.logs.len()).collect();
        if sort == Sort::MostErrors {
            let key = |index: &usize| match self.counts.get(*index) {
                Some(Count::Counted(counts)) => (counts.errors, counts.warnings),
                _ => (0, 0),
            };
            // A stable sort keeps the newest first among equals.
            order.sort_by_key(|index| std::cmp::Reverse(key(index)));
        }
        order
    }
}

/// When a log was last written, in this PC's time to the minute, as the
/// histogram labels times. Empty if the file system didn't say.
fn written_label(modified: Option<SystemTime>) -> String {
    let Some(unix) = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_secs()).ok())
    else {
        return String::new();
    };
    let local = unix + i64::from(tv_platform::time_zone::offset_at(unix)) * 60;
    u32::try_from(local - SINCE_2000).map_or_else(
        |_| String::new(),
        |seconds| Stamp::from_seconds(seconds).label()[..16].to_string(),
    )
}

/// A log's values for the folder view's columns. A count worth noticing is
/// drawn strong, none is a dash, and one still being counted an ellipsis.
fn folder_cells(count: Count, size: &str, written: &str) -> Vec<Cell> {
    let tally = |value: Option<u64>| match (count, value) {
        (Count::Waiting, _) => Cell::new("\u{2026}", false),
        (_, Some(0)) => Cell::new("\u{2014}", false),
        (_, Some(value)) => Cell::new(&with_commas(value as usize), true),
        (_, None) => Cell::new("", false),
    };
    let counts = match count {
        Count::Counted(counts) => Some(counts),
        Count::Waiting | Count::NotCounted => None,
    };
    let rows = counts.map_or_else(String::new, |counts| with_commas(counts.rows as usize));
    vec![
        tally(counts.map(|counts| counts.errors)),
        tally(counts.map(|counts| counts.warnings)),
        Cell::new(&rows, false),
        Cell::new(size, false),
        Cell::new(written, false),
    ]
}

/// The folder view's columns: each one's heading, and the widest value it
/// usually holds, which with the heading sizes it to the font.
const FOLDER_COLUMNS: [(&str, &str); 5] = [
    ("Errors", "99,999"),
    ("Warnings", "99,999"),
    ("Rows", "9,999,999"),
    ("Size", "999.9 MB"),
    ("Last written", "2026-12-08 00:00"),
];
/// The least room a log's name keeps beside the columns. A narrower list
/// goes without them, and says the same in each log's line instead.
const MIN_NAME_WIDTH: f32 = 200.0;
/// 2000-01-01 in seconds since 1970, where `Stamp` counts from.
const SINCE_2000: i64 = 946_684_800;

#[derive(Default)]
pub struct Home {
    pub list: ListView,
    targets: Vec<Choice>,
    buttons: Vec<Button>,
    folder: Option<Folder>,
    area: Rect,
    title: Rect,
    subtitle: Rect,
    /// The card the list is drawn in.
    card: Rect,
    /// The columns' headings over a folder's logs, when they show.
    header: Rect,
    sort: Sort,
    hovered_button: Option<usize>,
}

impl Home {
    /// The folder shown, if one is.
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_ref().map(|folder| folder.path.as_path())
    }

    /// The folder that Back goes to from a zip that was opened there.
    pub fn came_from(&self) -> Option<PathBuf> {
        self.folder.as_ref()?.from.clone()
    }

    /// Lists a folder's or zip's logs and starts counting their errors,
    /// reading them with `formats` as tabs would.
    pub fn show_folder(&mut self, path: PathBuf, formats: Vec<Arc<CustomFormat>>, waker: &Waker) {
        // Opening the zip already listed again, as from the recent folders,
        // still goes back to where it was first opened from.
        let from = match self.folder() {
            Some(shown) if shown == path => self.came_from(),
            Some(shown) if zipped::is_zip(&path) && path.parent() == Some(shown) => {
                Some(shown.to_path_buf())
            }
            _ => None,
        };
        self.folder = Some(Folder {
            from,
            listing: Some(FolderJob::start(path.clone(), waker)),
            path,
            logs: Vec::new(),
            counts: Vec::new(),
            counting: None,
            formats,
            unreadable: 0,
            problem: None,
        });
        self.list = ListView::default();
    }

    /// Lists a folder's logs in this order, from the next frame.
    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
    }

    /// Goes back to the start page, which stops any counting.
    pub fn close_folder(&mut self) {
        if self.folder.take().is_some() {
            self.list = ListView::default();
        }
    }

    /// Picks up the folder's listing and counts. Returns true if anything changed.
    pub fn poll(&mut self, waker: &Waker) -> bool {
        let Some(folder) = &mut self.folder else {
            return false;
        };
        let mut changed = false;
        if let Some(outcome) = folder.listing.as_ref().and_then(FolderJob::poll) {
            folder.listing = None;
            match outcome {
                Ok(Listing { logs, unreadable }) => {
                    folder.unreadable = unreadable;
                    folder.counts = logs
                        .iter()
                        .map(|log| match zipped::is_zip(&log.path) {
                            true => Count::NotCounted,
                            false => Count::Waiting,
                        })
                        .collect();
                    folder.counting = Some(CountJob::start(&logs, folder.formats.clone(), waker));
                    folder.logs = logs;
                }
                Err(error) => folder.problem = Some(error.to_string()),
            }
            changed = true;
        }
        if let Some(job) = &folder.counting {
            loop {
                match job.results.try_recv() {
                    Ok((index, counts)) => {
                        if let Some(count) = folder.counts.get_mut(index) {
                            *count = counts.map_or(Count::NotCounted, Count::Counted);
                        }
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        folder.counting = None;
                        for count in &mut folder.counts {
                            if *count == Count::Waiting {
                                *count = Count::NotCounted;
                            }
                        }
                        changed = true;
                        break;
                    }
                }
            }
        }
        changed
    }

    pub fn title(&self) -> String {
        self.folder.as_ref().map_or_else(
            || "TraceView".to_string(),
            |folder| display_name(&folder.path),
        )
    }

    pub fn subtitle(&self) -> String {
        self.folder
            .as_ref()
            .map_or_else(|| INTRODUCTION.to_string(), Folder::summary)
    }

    pub fn buttons(&self) -> &[Button] {
        &self.buttons
    }

    /// The card the list is in, for tests to look for.
    #[cfg(test)]
    pub fn card(&self) -> Rect {
        self.card
    }

    /// What choosing a list item does, for screen readers that choose it.
    pub fn target_of(&self, item: usize) -> Option<Choice> {
        let id = self.list.items.get(item)?.id()?;
        self.targets.get(id as usize).cloned()
    }

    /// Lists what's current. Cheap enough to run every frame. `shortcuts` are
    /// those for opening a log, a folder and an event log, to show on the
    /// buttons, and `offer_install` adds a button to install this copy.
    pub fn rebuild(
        &mut self,
        settings: &Settings,
        places: &[Place],
        theme: &Theme,
        shortcuts: [String; 3],
        offer_install: bool,
    ) {
        let [open_log, open_folder, open_event_log] = shortcuts;
        let first = match self.folder {
            Some(_) => ("Back", "Esc".to_string(), Choice::Back, None),
            None => ("Open log...", open_log, Choice::OpenLog, None),
        };
        let mut wanted = vec![
            first,
            ("Open folder...", open_folder, Choice::OpenFolder, None),
        ];
        if self.folder.is_none() {
            wanted.push((
                "Open event log...",
                open_event_log,
                Choice::OpenEventLog,
                None,
            ));
            if offer_install {
                wanted.push(("Install TraceView...", String::new(), Choice::Install, None));
            }
        } else {
            // A folder's logs can be sorted, and the sort in use is on.
            for (label, sort) in [
                ("Newest first", Sort::Newest),
                ("Most errors", Sort::MostErrors),
            ] {
                let on = Some(self.sort == sort);
                wanted.push((label, String::new(), Choice::Sort(sort), on));
            }
        }
        self.buttons = wanted
            .into_iter()
            .zip(
                self.buttons
                    .iter()
                    .map(|button| button.rect)
                    .chain(std::iter::repeat(Rect::default())),
            )
            .map(|((label, shortcut, choice, pressed), rect)| Button {
                label,
                shortcut,
                choice,
                rect,
                pressed,
            })
            .collect();

        let mut items = Vec::new();
        let mut targets = Vec::new();
        match &self.folder {
            Some(folder) => {
                // Each log's id is its place in the listing, so the selection
                // stays on it when a sort moves it.
                targets = folder
                    .logs
                    .iter()
                    .map(|log| match zipped::is_zip(&log.path) {
                        true => Choice::Folder(log.path.clone()),
                        false => Choice::Open(log.path.clone()),
                    })
                    .collect();
                let labels = folder.labels();
                for index in folder.order(self.sort) {
                    let (log, count) = (&folder.logs[index], folder.counts[index]);
                    let size = readable_size(log.size);
                    let written = written_label(log.modified);
                    // A screen reader reads this whole, and a list too narrow
                    // for the columns shows it.
                    let mut detail = match counts_text(count) {
                        Some(counts) => format!("{counts} · {size}"),
                        None => size.clone(),
                    };
                    if !written.is_empty() {
                        detail.push_str(&format!(" · written {written}"));
                    }
                    // Marked as the histogram is: red for errors, yellow for
                    // warnings, and gray for neither.
                    let swatch: Color = match count {
                        Count::Counted(counts) if counts.errors > 0 => theme.histogram_error,
                        Count::Counted(counts) if counts.warnings > 0 => theme.histogram_warning,
                        Count::Counted(_) => theme.histogram_info,
                        Count::Waiting | Count::NotCounted => theme.sidebar_background,
                    };
                    let entry = ListItem::entry(&labels[index], &detail, index as u32)
                        .with_swatch(swatch)
                        .with_cells(folder_cells(count, &size, &written));
                    items.push(entry);
                }
            }
            None => {
                let mut push = |items: &mut Vec<ListItem>, label: &str, detail: &str, choice| {
                    items.push(ListItem::entry(label, detail, targets.len() as u32));
                    targets.push(choice);
                };
                if !settings.recent_computers.is_empty() {
                    items.push(ListItem::heading("RECENT PCS"));
                    for name in settings.recent_computers.iter().take(MOST_RECENT) {
                        push(&mut items, name, "", Choice::Computer(name.clone()));
                    }
                }
                if !settings.recent_folders.is_empty() {
                    items.push(ListItem::heading("RECENT FOLDERS"));
                    for recent in settings.recent_folders.iter().take(MOST_RECENT) {
                        let path = PathBuf::from(recent);
                        let (label, detail) = (folder_name(&path), parent_label(&path));
                        push(&mut items, &label, &detail, Choice::Folder(path));
                    }
                }
                if !settings.recent.is_empty() {
                    items.push(ListItem::heading("RECENT LOGS"));
                    for recent in settings.recent.iter().take(MOST_RECENT) {
                        let path = PathBuf::from(recent);
                        let (label, detail) = (file_name(&path), parent_label(&path));
                        push(&mut items, &label, &detail, Choice::Open(path));
                    }
                }
                if !places.is_empty() {
                    items.push(ListItem::heading("ON THIS PC"));
                    for place in places {
                        let folder = place.folder.display().to_string();
                        push(
                            &mut items,
                            place.name,
                            &folder,
                            Choice::Folder(place.folder.clone()),
                        );
                        for log in &place.key_logs {
                            let label = format!("{KEY_LOG_INDENT}{}", file_name(log));
                            push(&mut items, &label, "", Choice::Open(log.clone()));
                        }
                    }
                }
            }
        }
        let selected = self.list.selected_id();
        self.list.items = items;
        self.targets = targets;
        if self.folder.is_some() {
            self.list.select_id(selected);
        }
    }

    /// Lays out the title, buttons and list in `area`. The list sits in a
    /// card, inset from its edge.
    pub fn arrange(&mut self, area: Rect, canvas: &mut dyn Canvas) {
        self.area = area;
        let width = (area.width() - 2.0 * PADDING).clamp(0.0, MAX_WIDTH);
        let left = area.left + ((area.width() - width) / 2.0).max(0.0);
        let line = canvas.line_height(FontRole::Ui) + 6.0;
        let top = area.top + PADDING;
        let title_line = canvas.line_height(FontRole::Title) + 6.0;
        self.title = Rect::new(left, top, left + width, top + title_line);
        self.subtitle = Rect::new(
            left,
            self.title.bottom,
            left + width,
            self.title.bottom + line,
        );
        let button_top = self.subtitle.bottom + 12.0;
        let mut x = left;
        for button in &mut self.buttons {
            let mut text = canvas.text_width(button.label, FontRole::Ui);
            if !button.shortcut.is_empty() {
                text += SHORTCUT_GAP + canvas.text_width(&button.shortcut, FontRole::Ui);
            }
            button.rect = Rect::new(
                x,
                button_top,
                x + text + 2.0 * BUTTON_PADDING,
                button_top + BUTTON_HEIGHT,
            );
            x = button.rect.right + BUTTON_GAP;
        }
        let card_top = (button_top + BUTTON_HEIGHT + 20.0).min(area.bottom);
        self.card = Rect::new(
            left - LIST_INDENT - CARD_PADDING,
            card_top,
            left + width + CARD_PADDING,
            (area.bottom - PADDING).max(card_top),
        );
        // A folder's logs show in columns, sized to the font, under a row of
        // headings, where there's room for them beside the logs' names.
        let columns: Vec<f32> = if self.folder.is_some() {
            FOLDER_COLUMNS
                .iter()
                .map(|(heading, widest)| {
                    canvas
                        .text_width(heading, FontRole::UiStrong)
                        .max(canvas.text_width(widest, FontRole::Ui))
                })
                .collect()
        } else {
            Vec::new()
        };
        let needed = columns.iter().map(|width| width + COLUMN_GAP).sum::<f32>();
        let columns = if width - needed >= MIN_NAME_WIDTH {
            columns
        } else {
            Vec::new()
        };
        let mut list_top = (card_top + CARD_PADDING).min(self.card.bottom);
        self.header = if columns.is_empty() {
            Rect::default()
        } else {
            let header = Rect::new(left - LIST_INDENT, list_top, left + width, list_top + line);
            list_top = header.bottom.min(self.card.bottom);
            header
        };
        self.list.set_columns(columns);
        // The list's headings line up with the title, as before the card.
        self.list.arrange(Rect::new(
            left - LIST_INDENT,
            list_top,
            left + width,
            (self.card.bottom - CARD_PADDING).max(list_top),
        ));
    }

    fn button_at(&self, point: Point) -> Option<usize> {
        self.buttons
            .iter()
            .position(|button| button.rect.contains(point))
    }

    /// Handles input meant for the page. Escape goes back.
    pub fn handle(&mut self, event: Event) -> HomeResponse {
        match event {
            Event::KeyDown(Key::Escape, _) => {
                return HomeResponse {
                    redraw: true,
                    chosen: Some(Choice::Back),
                };
            }
            Event::MouseDown(point, MouseButton::Left, _) => {
                if let Some(index) = self.button_at(point) {
                    return HomeResponse {
                        redraw: true,
                        chosen: Some(self.buttons[index].choice.clone()),
                    };
                }
            }
            Event::MouseMove(point) => {
                let hovered = self.button_at(point);
                if hovered != self.hovered_button {
                    self.hovered_button = hovered;
                    let listed = self.list.handle(event);
                    return HomeResponse {
                        redraw: true,
                        chosen: listed
                            .activated
                            .and_then(|id| self.targets.get(id as usize).cloned()),
                    };
                }
            }
            _ => {}
        }
        let listed = self.list.handle(event);
        HomeResponse {
            redraw: listed.redraw,
            chosen: listed
                .activated
                .and_then(|id| self.targets.get(id as usize).cloned()),
        }
    }

    /// Draws the page on the log's background, and the list in a card in
    /// the sidebar's colors, so every text pair is one the themes test.
    pub fn draw(&self, canvas: &mut dyn Canvas, theme: &Theme, focused: bool) {
        canvas.fill_rect(self.area, theme.grid_background);
        let title = self.title();
        let title = elide(canvas, &title, self.title.width(), FontRole::Title);
        canvas.text(&title, self.title, TITLE, theme.primary_text);
        if self.card.height() > 0.0 {
            canvas.fill_rounded(self.card, 10.0, theme.border);
            let inside = Rect::new(
                self.card.left + 1.0,
                self.card.top + 1.0,
                self.card.right - 1.0,
                self.card.bottom - 1.0,
            );
            canvas.fill_rounded(inside, 9.0, theme.sidebar_background);
        }
        if self.header.height() > 0.0 {
            let spans = self.list.column_spans();
            for ((heading, _), (left, right)) in FOLDER_COLUMNS.iter().zip(spans) {
                let room = Rect::new(left, self.header.top, right, self.header.bottom);
                canvas.text(heading, room, HEADING_RIGHT, theme.section_text);
            }
        }
        let subtitle = self.subtitle();
        let subtitle = elide(canvas, &subtitle, self.subtitle.width(), FontRole::Ui);
        canvas.text(&subtitle, self.subtitle, UI_LEFT, theme.secondary_text);
        for (index, button) in self.buttons.iter().enumerate() {
            // A toggle that's on is filled, as the main button is.
            self.draw_button(
                canvas,
                theme,
                button,
                index == 0 || button.pressed == Some(true),
                self.hovered_button == Some(index),
            );
        }
        self.list.draw(canvas, theme, focused);
    }

    /// The first button is filled, as the page's main action, and the others
    /// are outlined.
    fn draw_button(
        &self,
        canvas: &mut dyn Canvas,
        theme: &Theme,
        button: &Button,
        main: bool,
        hovered: bool,
    ) {
        let rect = button.rect;
        let (fill, text, shortcut) = if main {
            (
                theme.chip_active_background,
                theme.chip_active_text,
                theme.chip_active_text,
            )
        } else {
            canvas.fill_rounded(rect, 6.0, theme.border);
            if hovered {
                (
                    theme.hover_background,
                    theme.on_highlight(theme.primary_text),
                    theme.on_highlight(theme.secondary_text),
                )
            } else {
                (
                    theme.sidebar_background,
                    theme.primary_text,
                    theme.secondary_text,
                )
            }
        };
        let (inner, radius) = if main {
            (rect, 6.0)
        } else {
            let inner = Rect::new(
                rect.left + 1.0,
                rect.top + 1.0,
                rect.right - 1.0,
                rect.bottom - 1.0,
            );
            (inner, 5.0)
        };
        canvas.fill_rounded(inner, radius, fill);
        let label = Rect::new(
            rect.left + BUTTON_PADDING,
            rect.top,
            rect.right,
            rect.bottom,
        );
        canvas.text(button.label, label, UI_LEFT, text);
        if !button.shortcut.is_empty() {
            let left = label.left + canvas.text_width(button.label, FontRole::Ui) + SHORTCUT_GAP;
            let room = Rect::new(left, rect.top, rect.right, rect.bottom);
            canvas.text(&button.shortcut, room, UI_LEFT, shortcut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use tv_ui::recording::RecordingCanvas;
    use tv_ui::Modifiers;

    const AREA: Rect = Rect::new(0.0, 30.0, 1000.0, 700.0);

    fn shortcuts() -> [String; 3] {
        [
            "Ctrl+O".to_string(),
            "Ctrl+Shift+O".to_string(),
            String::new(),
        ]
    }

    fn laid_out(home: &mut Home, settings: &Settings, places: &[Place]) {
        home.rebuild(settings, places, &Theme::DARK, shortcuts(), false);
        home.arrange(AREA, &mut RecordingCanvas::new());
    }

    fn labels(home: &Home) -> Vec<String> {
        home.list
            .items
            .iter()
            .map(|item| match item {
                ListItem::Heading(title) => title.clone(),
                ListItem::Entry { label, .. } => label.clone(),
            })
            .collect()
    }

    fn choice_of(home: &Home, label: &str) -> Option<Choice> {
        let index = labels(home).iter().position(|item| item == label)?;
        home.target_of(index)
    }

    fn click(home: &mut Home, point: Point) -> HomeResponse {
        home.handle(Event::MouseDown(
            point,
            MouseButton::Left,
            Modifiers::default(),
        ))
    }

    fn center(rect: Rect) -> Point {
        Point::new(
            (rect.left + rect.right) / 2.0,
            (rect.top + rect.bottom) / 2.0,
        )
    }

    #[test]
    fn the_start_page_lists_recent_folders_logs_and_this_pcs_folders() {
        let mut settings = Settings::default();
        settings.add_recent(Path::new(r"C:\Logs\WS-1\AppEnforce.log"));
        settings.add_recent_folder(Path::new(r"C:\Logs\WS-1"));
        settings.add_recent_computer("PC-1842");
        let places = [Place {
            name: "ConfigMgr client",
            folder: PathBuf::from(r"C:\Windows\CCM\Logs"),
            key_logs: vec![PathBuf::from(r"C:\Windows\CCM\Logs\CAS.log")],
        }];
        let mut home = Home::default();
        laid_out(&mut home, &settings, &places);
        assert_eq!(
            labels(&home),
            [
                "RECENT PCS",
                "PC-1842",
                "RECENT FOLDERS",
                "WS-1",
                "RECENT LOGS",
                "AppEnforce.log",
                "ON THIS PC",
                "ConfigMgr client",
                "    CAS.log",
            ]
        );
        assert_eq!(
            choice_of(&home, "PC-1842"),
            Some(Choice::Computer("PC-1842".to_string()))
        );
        assert_eq!(
            choice_of(&home, "WS-1"),
            Some(Choice::Folder(PathBuf::from(r"C:\Logs\WS-1")))
        );
        assert_eq!(
            choice_of(&home, "    CAS.log"),
            Some(Choice::Open(PathBuf::from(r"C:\Windows\CCM\Logs\CAS.log")))
        );
        assert_eq!(home.title(), "TraceView");
    }

    #[test]
    fn the_buttons_open_a_log_a_folder_or_an_event_log() {
        let mut home = Home::default();
        laid_out(&mut home, &Settings::default(), &[]);
        let buttons: Vec<_> = home.buttons().iter().map(|button| button.rect).collect();
        assert_eq!(
            click(&mut home, center(buttons[0])).chosen,
            Some(Choice::OpenLog)
        );
        assert_eq!(
            click(&mut home, center(buttons[1])).chosen,
            Some(Choice::OpenFolder)
        );
        assert_eq!(
            click(&mut home, center(buttons[2])).chosen,
            Some(Choice::OpenEventLog)
        );
        assert!(buttons[0].right < buttons[1].left && buttons[1].right < buttons[2].left);
        let escape = home.handle(Event::KeyDown(Key::Escape, Modifiers::default()));
        assert_eq!(escape.chosen, Some(Choice::Back));
        assert_eq!(
            home.buttons().len(),
            3,
            "an installed copy offers no install"
        );
    }

    #[test]
    fn a_copy_run_from_elsewhere_offers_to_install_itself() {
        let mut home = Home::default();
        home.rebuild(&Settings::default(), &[], &Theme::DARK, shortcuts(), true);
        home.arrange(AREA, &mut RecordingCanvas::new());
        let (label, rect) = (home.buttons()[3].label, home.buttons()[3].rect);
        assert_eq!(label, "Install TraceView...");
        assert!(home.buttons()[2].rect.right < rect.left);
        assert_eq!(click(&mut home, center(rect)).chosen, Some(Choice::Install));
    }

    #[test]
    fn a_folders_page_goes_back_and_offers_no_event_log() {
        let mut home = Home::default();
        let dir = tempfile::tempdir().unwrap();
        home.show_folder(dir.path().to_path_buf(), Vec::new(), &Waker::detached());
        laid_out(&mut home, &Settings::default(), &[]);
        let labels: Vec<&str> = home.buttons().iter().map(|button| button.label).collect();
        assert_eq!(
            labels,
            ["Back", "Open folder...", "Newest first", "Most errors"],
            "and the sorts, newest first on"
        );
        let pressed: Vec<Option<bool>> =
            home.buttons().iter().map(|button| button.pressed).collect();
        assert_eq!(pressed, [None, None, Some(true), Some(false)]);
        // The list is drawn in its card.
        assert!(home.card.left < home.title.left && home.card.top > home.buttons()[0].rect.bottom);
    }

    #[test]
    fn a_folder_lists_its_logs_with_their_errors_and_warnings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("bad.log"),
            "2026-01-01 10:00:00 host a[1]: ERROR: one\n2026-01-01 10:00:01 host a[1]: WARN: two\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("fine.log"),
            "2026-01-01 10:00:00 host a[1]: ok\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("notes.md"), "not a log").unwrap();

        let mut home = Home::default();
        let waker = Waker::detached();
        home.show_folder(dir.path().to_path_buf(), Vec::new(), &waker);
        let started = Instant::now();
        while !home.subtitle().contains("with errors") {
            home.poll(&waker);
            assert!(started.elapsed() < Duration::from_secs(10), "never counted");
            std::thread::sleep(Duration::from_millis(5));
        }
        laid_out(&mut home, &Settings::default(), &[]);
        assert!(
            home.subtitle()
                .ends_with("2 logs: 1 with errors, 0 with warnings only, 1 clean"),
            "{}",
            home.subtitle()
        );
        let mut names = labels(&home);
        names.sort();
        assert_eq!(names, ["bad.log", "fine.log"]);
        let details: Vec<_> = home
            .list
            .items
            .iter()
            .filter_map(|item| match item {
                ListItem::Entry {
                    label,
                    detail,
                    swatch,
                    ..
                } => Some((label.as_str(), detail.as_str(), *swatch)),
                ListItem::Heading(_) => None,
            })
            .collect();
        let bad = details
            .iter()
            .find(|(label, ..)| *label == "bad.log")
            .unwrap();
        assert!(bad.1.starts_with("1 error, 1 warning · "), "{}", bad.1);
        assert_eq!(bad.2, Some(Theme::DARK.histogram_error));
        let fine = details
            .iter()
            .find(|(label, ..)| *label == "fine.log")
            .unwrap();
        assert!(fine.1.starts_with("no errors or warnings · "));
        assert_eq!(
            choice_of(&home, "bad.log"),
            Some(Choice::Open(dir.path().join("bad.log")))
        );
        assert_eq!(home.buttons()[0].choice, Choice::Back);
        assert_eq!(home.title(), folder_name(dir.path()));

        home.close_folder();
        assert_eq!(home.folder(), None);
        assert_eq!(home.title(), "TraceView");
    }

    #[test]
    fn a_missing_folder_says_so() {
        let mut home = Home::default();
        let waker = Waker::detached();
        home.show_folder(PathBuf::from(r"Z:\does\not\exist"), Vec::new(), &waker);
        let started = Instant::now();
        while !home.subtitle().contains("couldn't list it") {
            home.poll(&waker);
            assert!(started.elapsed() < Duration::from_secs(5), "never listed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A page showing a folder whose logs are already listed and counted:
    /// each name with its errors and warnings, newest first.
    fn counted_folder(logs: &[(&str, u64, u64)]) -> Home {
        let folder = Folder {
            path: PathBuf::from(r"C:\Logs"),
            from: None,
            listing: None,
            logs: logs
                .iter()
                .map(|(name, ..)| LogEntry {
                    path: PathBuf::from(r"C:\Logs").join(name),
                    modified: None,
                    size: 2048,
                })
                .collect(),
            counts: logs
                .iter()
                .map(|(_, errors, warnings)| {
                    Count::Counted(Counts {
                        errors: *errors,
                        warnings: *warnings,
                        rows: 1200,
                    })
                })
                .collect(),
            counting: None,
            formats: Vec::new(),
            unreadable: 0,
            problem: None,
        };
        let mut home = Home {
            folder: Some(folder),
            ..Home::default()
        };
        laid_out(&mut home, &Settings::default(), &[]);
        home
    }

    #[test]
    fn most_errors_sorts_a_folder_and_keeps_the_selection() {
        let mut home = counted_folder(&[("new.log", 0, 2), ("mid.log", 5, 0), ("old.log", 9, 1)]);
        assert_eq!(labels(&home), ["new.log", "mid.log", "old.log"]);
        home.list.select_id(Some(1));
        assert_eq!(
            home.buttons()[3].choice,
            Choice::Sort(Sort::MostErrors),
            "chosen as any button is"
        );
        home.set_sort(Sort::MostErrors);
        laid_out(&mut home, &Settings::default(), &[]);
        assert_eq!(labels(&home), ["old.log", "mid.log", "new.log"]);
        assert_eq!(home.list.selected_id(), Some(1), "still mid.log");
        assert_eq!(
            home.target_of(0),
            Some(Choice::Open(PathBuf::from(r"C:\Logs\old.log")))
        );
        let pressed: Vec<Option<bool>> =
            home.buttons().iter().map(|button| button.pressed).collect();
        assert_eq!(pressed, [None, None, Some(false), Some(true)]);
    }

    #[test]
    fn a_folders_logs_show_in_columns_where_there_is_room() {
        let mut home = counted_folder(&[("bad.log", 3, 0)]);
        assert!(home.header.height() > 0.0, "a row of headings");
        assert_eq!(home.list.column_spans().len(), FOLDER_COLUMNS.len());
        let Some(ListItem::Entry { cells, detail, .. }) = home.list.items.first() else {
            panic!("no log listed");
        };
        let texts: Vec<(&str, bool)> = cells
            .iter()
            .map(|cell| (cell.text.as_str(), cell.strong))
            .collect();
        assert_eq!(
            texts,
            [
                ("3", true),
                ("\u{2014}", false),
                ("1,200", false),
                ("2.0 KB", false),
                ("", false)
            ]
        );
        assert!(
            detail.starts_with("3 errors · "),
            "a screen reader hears it"
        );

        // A narrow page goes without, and each log's line says it all.
        home.arrange(
            Rect::new(0.0, 30.0, 500.0, 700.0),
            &mut RecordingCanvas::new(),
        );
        assert_eq!(home.header, Rect::default());
        assert!(home.list.column_spans().is_empty());
    }

    #[test]
    fn a_log_is_marked_with_when_it_was_written_to_the_minute() {
        assert_eq!(written_label(None), "");
        // 2026-01-15 at noon UTC, which is that day or the next in any zone.
        let noon = UNIX_EPOCH + std::time::Duration::from_secs(1_768_478_400);
        let label = written_label(Some(noon));
        assert_eq!(label.len(), 16, "{label}");
        assert!(label.starts_with("2026-01-1"), "{label}");
        assert_eq!(&label[10..11], " ");
        assert_eq!(&label[13..14], ":");
    }

    #[test]
    fn counts_read_as_short_phrases() {
        let counted = |errors, warnings| {
            counts_text(Count::Counted(Counts {
                errors,
                warnings,
                rows: 0,
            }))
        };
        assert_eq!(counted(0, 0).as_deref(), Some("no errors or warnings"));
        assert_eq!(counted(3, 0).as_deref(), Some("3 errors"));
        assert_eq!(counted(0, 1).as_deref(), Some("1 warning"));
        assert_eq!(counted(14, 3).as_deref(), Some("14 errors, 3 warnings"));
        assert_eq!(counts_text(Count::NotCounted), None);
    }
}
