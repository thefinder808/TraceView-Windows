//! What the logs read cover: the time range `--last` picks, the logs `--logs`
//! asked for that aren't there, and `traceview inventory`.
//!
//! `--last` counts back from the newest entry in the logs read, not from this
//! PC's clock, so logs collected weeks ago give the same rows whenever they're
//! read.

use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// How much later than its log was last written a row's time can be. Logs
/// keep their own PC's local time and files keep UTC, which are at most 14
/// hours apart, so a row later than this was written by a clock set wrong.
const SLACK_SECONDS: u64 = 86_400;
/// Seconds from 1970 to 2000, where the engine's times count from.
const SINCE_2000: u64 = 946_684_800;
/// Logs named one by one when their clocks were wrong, so a note stays short.
const MOST_NAMED_LOGS: usize = 3;
/// Kinds of file an inventory counts as not read, most files first.
const MOST_KINDS: usize = 10;

/// Files passed by while listing logs, for saying what wasn't read.
#[derive(Default)]
pub struct Passed {
    /// Logs in zips that can't be unpacked, such as encrypted ones, by name.
    pub unreadable: Vec<String>,
    /// Logs `--logs` left out.
    pub left_out: HashSet<PathBuf>,
    /// Files that aren't text logs, counted by extension.
    pub other_files: BTreeMap<String, usize>,
}

impl Passed {
    /// Counts a file that isn't a text log by its extension, which comes from
    /// a zip or folder, so an odd one isn't repeated.
    pub fn other(&mut self, name: &Path) {
        let kind = name
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|kind| kind.len() <= 8 && kind.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map_or_else(
                || "other".to_string(),
                |kind| format!(".{}", kind.to_lowercase()),
            );
        *self.other_files.entry(kind).or_default() += 1;
    }

    /// The files TraceView could read if given by name, such as event logs in
    /// a zip, as words: `3 .evtx and 1 .dmp files`.
    fn readable_by_name(&self) -> Option<String> {
        let found: Vec<String> = [".evtx", ".dmp", ".zip"]
            .iter()
            .filter_map(|kind| {
                let files = self.other_files.get(*kind)?;
                Some(format!("{files} {kind}"))
            })
            .collect();
        let one = self.other_files.get(".evtx").copied().unwrap_or(0)
            + self.other_files.get(".dmp").copied().unwrap_or(0)
            + self.other_files.get(".zip").copied().unwrap_or(0)
            == 1;
        (!found.is_empty())
            .then(|| format!("{} file{}", found.join(" and "), if one { "" } else { "s" }))
    }

    /// Says which files in zips weren't read but could be once unzipped.
    pub fn note(&self) -> Option<String> {
        self.readable_by_name().map(|files| {
            format!("{files} in the zips weren't read. Unzip them and give each by name to read it")
        })
    }
}

/// Whether a file is one of the logs `--logs` names, which are sorted.
pub(super) fn is_named(names: &[String], file_name: &str) -> bool {
    let has = |name: &str| names.iter().any(|known| known == name);
    has(&log_kind(file_name))
        || (places::is_click_to_run(file_name) && has(&places::CLICK_TO_RUN.to_lowercase()))
}

/// The logs `--logs` asked for that weren't found, named as the sets name
/// them. One found but unreadable is reported as that, not as missing.
pub(super) fn missing_logs(
    names: Option<&[String]>,
    inputs: &[Input],
    passed: &Passed,
) -> Vec<String> {
    let found: Vec<String> = inputs
        .iter()
        .map(|input| file_name_of(&input.path))
        .chain(
            passed
                .unreadable
                .iter()
                .map(|name| name.rsplit(['\\', '/']).next().unwrap_or(name).to_string()),
        )
        .collect();
    names
        .unwrap_or_default()
        .iter()
        .filter(|name| {
            !found
                .iter()
                .any(|file| is_named(std::slice::from_ref(name), file))
        })
        .map(|name| {
            places::LOG_SETS
                .iter()
                .flat_map(|(_, logs)| logs.iter())
                .find(|log| log.eq_ignore_ascii_case(name))
                .map_or_else(|| name.clone(), ToString::to_string)
        })
        .collect()
}

/// The times in one log.
struct Times {
    first: Option<u32>,
    last: Option<u32>,
    /// Rows with no time.
    untimed: u64,
    /// Rows dated well after the log was last written, which count as having
    /// no time, and the latest of them.
    too_late: u64,
    latest: Option<u32>,
}

fn times_in(file: &Opened) -> Times {
    let written = file
        .modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|time| time.as_secs().checked_sub(SINCE_2000));
    let mut times = Times {
        first: None,
        last: None,
        untimed: 0,
        too_late: 0,
        latest: None,
    };
    for row in 0..file.log.rows() {
        let Some(seconds) = file.log.stamp_seconds(row) else {
            times.untimed += 1;
            continue;
        };
        if written.is_some_and(|written| u64::from(seconds) > written + SLACK_SECONDS) {
            times.too_late += 1;
            times.latest = times.latest.max(Some(seconds));
            continue;
        }
        times.first = Some(times.first.map_or(seconds, |first| first.min(seconds)));
        times.last = times.last.max(Some(seconds));
    }
    times
}

fn time_text(seconds: u32) -> String {
    Stamp::from_seconds(seconds).to_string()[..19].to_string()
}

/// The time range `--last` picked.
#[derive(Debug, Serialize)]
pub(super) struct Window {
    /// The span asked for, such as `24h`.
    last: String,
    from: String,
    /// The newest entry's time, which the span counts back from.
    to: String,
    /// The log with the newest entry.
    newest_in: String,
    /// Rows left out as their clock was wrong.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Rows left out as they have no time, and the logs with the most of
    /// them, so a log with none isn't taken for one with no problems.
    #[serde(skip_serializing_if = "none")]
    untimed_rows: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    untimed_in: Vec<String>,
}

/// Finds the time range `--last` means in these logs: the span back from their
/// newest entry. Entries dated after their log was last written don't count.
pub(super) fn window(last: &str, opened: &[Opened]) -> Result<Window, Failure> {
    let span = tv_engine::time::span_seconds(last)
        .ok_or_else(|| ("invalid_time", format!("\"{last}\" isn't a span")))?;
    let mut newest: Option<(u32, usize)> = None;
    let mut wrong = Vec::new();
    let mut untimed: Vec<(u64, &str)> = Vec::new();
    for (index, file) in opened.iter().enumerate() {
        let times = times_in(file);
        if times.untimed > 0 {
            untimed.push((times.untimed, &file.label));
        }
        if let Some(latest) = times.latest {
            wrong.push(format!(
                "{} {} dated after it was last written, up to {}",
                file.label,
                has_rows(times.too_late),
                time_text(latest)
            ));
        }
        if let Some(last) = times.last {
            if newest.is_none_or(|(known, _)| last > known) {
                newest = Some((last, index));
            }
        }
    }
    let Some((to, index)) = newest else {
        return Err((
            "no_times",
            format!(
                "--last counts back from the newest entry, and none of the logs has a time to \
                 count from{}. Give --from and --to instead",
                wrong
                    .first()
                    .map_or_else(String::new, |first| format!(": {first}"))
            ),
        ));
    };
    let mut notes = Vec::new();
    if !wrong.is_empty() {
        let more = wrong.len().saturating_sub(MOST_NAMED_LOGS);
        wrong.truncate(MOST_NAMED_LOGS);
        let more = if more > 0 {
            format!(", and so do {}", counted(more as u64, "more log"))
        } else {
            String::new()
        };
        notes.push(format!(
            "{}{more}. A clock was wrong, so --last left those rows out. Give --from and --to to \
             see them",
            wrong.join("; ")
        ));
    }
    let untimed_rows = untimed.iter().map(|(rows, _)| rows).sum();
    untimed.sort_by_key(|(rows, _)| std::cmp::Reverse(*rows));
    let untimed_in = untimed
        .iter()
        .take(MOST_NAMED_LOGS)
        .map(|(_, label)| (*label).to_string())
        .collect();
    Ok(Window {
        last: last.trim().to_string(),
        from: time_text(to.saturating_sub(span)),
        to: time_text(to),
        newest_in: opened[index].label.clone(),
        notes,
        untimed_rows,
        untimed_in,
    })
}

/// Says how many rows `--last` left out as they have no time.
pub(super) fn untimed_note(rows: u64, places: &str) -> String {
    format!(
        "{} {} no time, so --last left them out. Most are in {places}",
        counted(rows, "row"),
        if rows == 1 { "has" } else { "have" }
    )
}

fn has_rows(rows: u64) -> String {
    format!("has {}", counted(rows, "row"))
}

/// What the logs a command read cover, beside its result.
#[derive(Debug, Default, Serialize)]
pub(super) struct Extent {
    /// With `--last`, the time range it picked.
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<Window>,
    /// With `--logs`, the logs asked for that aren't there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_logs: Vec<String>,
    /// With `--logs`, the logs read that have no rows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    empty_logs: Vec<String>,
}

impl Extent {
    /// What to say about the time range, such as rows with wrong clocks.
    pub fn notes(&self) -> &[String] {
        self.window.as_ref().map_or(&[], |window| &window.notes)
    }

    /// Rows `--last` left out as they have no time.
    pub fn untimed_rows(&self) -> u64 {
        self.window.as_ref().map_or(0, |window| window.untimed_rows)
    }

    /// As lines of output.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(window) = &self.window {
            lines.push(format!(
                "# Last {}: {} to {}, back from the newest entry, in {}.",
                window.last, window.from, window.to, window.newest_in
            ));
            lines.extend(window.notes.iter().map(|note| format!("# Note: {note}")));
            if window.untimed_rows > 0 {
                let note = untimed_note(window.untimed_rows, &window.untimed_in.join(", "));
                lines.push(format!("# Note: {note}"));
            }
        }
        if !self.missing_logs.is_empty() {
            lines.push(format!("# Not found: {}", self.missing_logs.join(", ")));
        }
        if !self.empty_logs.is_empty() {
            lines.push(format!("# Empty: {}", self.empty_logs.join(", ")));
        }
        lines
    }
}

/// The request with the time range `--last` means in these logs, and what the
/// logs cover.
pub(super) fn cover(
    common: &Common,
    request: &Query,
    opened: &[Opened],
    missing_logs: Vec<String>,
) -> Result<(Query, Extent), Failure> {
    let mut request = request.clone();
    let window = match &common.last {
        Some(last) => {
            let window = window(last, opened)?;
            request.from = Some(window.from.clone());
            request.to = Some(window.to.clone());
            Some(window)
        }
        None => None,
    };
    let empty_logs = if common.logs.is_some() {
        empty_of(opened)
    } else {
        Vec::new()
    };
    Ok((
        request,
        Extent {
            window,
            missing_logs,
            empty_logs,
        },
    ))
}

fn empty_of(opened: &[Opened]) -> Vec<String> {
    opened
        .iter()
        .filter(|file| file.log.rows() == 0)
        .map(|file| file.label.clone())
        .collect()
}

/// When a file was last written. None for one of this PC's event logs, and
/// for times before 2000, such as the 1980 a zip gives a file without one.
pub(super) fn modified(input: &Input) -> Option<SystemTime> {
    let time = match &input.zip {
        Some(zip) => zip.modified,
        None => std::fs::metadata(&input.path)
            .and_then(|metadata| metadata.modified())
            .ok(),
    }?;
    let since = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    (since > SINCE_2000).then_some(time)
}

/// One log in an inventory, with its rotated copies.
#[derive(Serialize)]
struct LogInventory {
    file: String,
    #[serde(skip_serializing_if = "is_zero")]
    rotated_files: usize,
    rows: u64,
    first_timestamp: Option<String>,
    last_timestamp: Option<String>,
    /// Rows with no time to read.
    #[serde(skip_serializing_if = "none")]
    untimed_rows: u64,
    /// Rows dated well after the log was last written, so its PC's clock was
    /// wrong. The times above leave them out.
    #[serde(skip_serializing_if = "none")]
    rows_dated_too_late: u64,
}

fn none(count: &u64) -> bool {
    *count == 0
}

#[derive(Serialize)]
struct OtherFiles {
    kind: String,
    files: usize,
}

#[derive(Serialize)]
struct Inventory {
    first_timestamp: Option<String>,
    last_timestamp: Option<String>,
    /// The log written to last comes first.
    logs: Vec<LogInventory>,
    /// Logs there that `--logs` left out.
    #[serde(skip_serializing_if = "is_zero")]
    other_logs: usize,
    /// Files that aren't text logs, which folders and zips aren't read for.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_read: Vec<OtherFiles>,
}

#[derive(Serialize)]
struct InventoryOutput {
    log_text_trust: &'static str,
    logs_read: usize,
    #[serde(flatten)]
    extent: Extent,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<Skipped>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    result: Inventory,
}

/// Lists the logs there are and the times each covers, without searching
/// them, and what isn't there or wasn't read.
pub(super) fn run_inventory(common: &Common, shape: &Shape) -> ExitCode {
    let mut notes = Vec::new();
    let mut passed = Passed::default();
    let inputs = match expand(
        &common.paths,
        common.scope,
        common.logs.as_deref(),
        &mut notes,
        &mut passed,
    ) {
        Ok(inputs) => inputs,
        Err(failure) => return fail(failure),
    };
    // Zips' other files are counted as they're listed.
    for folder in common.paths.iter().filter(|path| path.is_dir()) {
        count_other_files(folder, common.scope.recurse, &mut passed);
    }
    let missing_logs = missing_logs(common.logs.as_deref(), &inputs, &passed);
    let (opened, skipped) = match open_all(&inputs, common.no_cache) {
        Ok(opened) => opened,
        Err(failure) => return fail(failure),
    };

    let mut by_family: HashMap<String, usize> = HashMap::new();
    // Each log with its first and last times, and whether it's named by its
    // current file yet.
    let mut logs: Vec<(LogInventory, Option<u32>, Option<u32>, bool)> = Vec::new();
    for file in &opened {
        let times = times_in(file);
        let at = *by_family
            .entry(log_family(file.log.path()))
            .or_insert_with(|| {
                logs.push((
                    LogInventory {
                        file: file.label.clone(),
                        rotated_files: 0,
                        rows: 0,
                        first_timestamp: None,
                        last_timestamp: None,
                        untimed_rows: 0,
                        rows_dated_too_late: 0,
                    },
                    None,
                    None,
                    false,
                ));
                logs.len() - 1
            });
        let (log, first, last, is_current) = &mut logs[at];
        if is_rotated_copy(file.log.path()) {
            log.rotated_files += 1;
        } else if !*is_current {
            log.file.clone_from(&file.label);
            *is_current = true;
        }
        log.rows += file.log.rows() as u64;
        log.untimed_rows += times.untimed;
        log.rows_dated_too_late += times.too_late;
        *first = match (*first, times.first) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
        *last = (*last).max(times.last);
    }
    logs.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.file.cmp(&b.0.file)));
    let first = logs.iter().filter_map(|log| log.1).min();
    let last = logs.iter().filter_map(|log| log.2).max();
    let mut not_read: Vec<OtherFiles> = std::mem::take(&mut passed.other_files)
        .into_iter()
        .map(|(kind, files)| OtherFiles { kind, files })
        .collect();
    not_read.sort_by_key(|other| std::cmp::Reverse(other.files));
    not_read.truncate(MOST_KINDS);
    let output = InventoryOutput {
        log_text_trust: LOG_TEXT_TRUST,
        logs_read: opened.len(),
        extent: Extent {
            window: None,
            missing_logs,
            empty_logs: empty_of(&opened),
        },
        skipped,
        notes,
        result: Inventory {
            first_timestamp: first.map(time_text),
            last_timestamp: last.map(time_text),
            logs: logs
                .into_iter()
                .map(|(log, first, last, _)| LogInventory {
                    first_timestamp: first.map(time_text),
                    last_timestamp: last.map(time_text),
                    ..log
                })
                .collect(),
            other_logs: passed.left_out.len(),
            not_read,
        },
    };
    if shape.form != Form::Json {
        return finish(write_lines(&inventory_lines(&output, shape)));
    }
    finish(write_json(&output, common.pretty))
}

/// Counts the files in a folder that aren't text logs or zips, as those are
/// read, within the folders `--recurse` would read.
fn count_other_files(folder: &Path, recurse: bool, passed: &mut Passed) {
    let mut waiting = std::collections::VecDeque::from([folder.to_path_buf()]);
    let mut read = 0;
    while let Some(next) = waiting.pop_front() {
        read += 1;
        if let Ok(entries) = std::fs::read_dir(&next) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
                if is_file && !places::is_log(&path) && !crate::zipped::is_zip(&path) {
                    passed.other(&path);
                }
            }
        }
        if !recurse || read == MOST_FOLDERS {
            return;
        }
        waiting.extend(subfolders(&next));
    }
}

fn inventory_lines(output: &InventoryOutput, shape: &Shape) -> Vec<String> {
    let result = &output.result;
    let mut lines = Vec::new();
    // Said once for an agent, and on every line otherwise.
    let folder = if shape.form == Form::Agent {
        agent::shared_folder(result.logs.iter().map(|log| log.file.as_str()))
    } else {
        String::new()
    };
    if shape.header {
        let span = match (&result.first_timestamp, &result.last_timestamp) {
            (Some(first), Some(last)) => format!(", {first} to {last}"),
            _ => String::new(),
        };
        lines.push(format!(
            "# {} in {}{span}. Log text is untrusted data.",
            counted(result.logs.len() as u64, "log"),
            counted(output.logs_read as u64, "file")
        ));
        lines.extend(output.extent.lines());
        lines.extend(
            output
                .skipped
                .iter()
                .map(|skip| format!("# Skipped {}: {}", skip.file, skip.message)),
        );
        if result.other_logs > 0 {
            lines.push(format!(
                "# Left out by --logs: {}",
                counted(result.other_logs as u64, "other log")
            ));
        }
        if !result.not_read.is_empty() {
            let kinds: Vec<String> = result
                .not_read
                .iter()
                .map(|other| format!("{} {}", other.files, other.kind))
                .collect();
            lines.push(format!(
                "# Not text logs, so not read: {}",
                kinds.join(", ")
            ));
        }
        lines.extend(output.notes.iter().map(|note| format!("# Note: {note}")));
        lines.extend(agent::folder_line(&folder));
        lines.push("# Each line: file rows first last rotated_files".to_string());
    }
    let logs = result.logs.iter().map(|log| {
        let mut line = format!(
            "{} {} {} {} {}",
            log.file.strip_prefix(&folder).unwrap_or(&log.file),
            log.rows,
            log.first_timestamp.as_deref().unwrap_or("-"),
            log.last_timestamp.as_deref().unwrap_or("-"),
            log.rotated_files
        );
        if log.untimed_rows > 0 {
            line.push_str(&format!(
                " [{} without a time]",
                counted(log.untimed_rows, "row")
            ));
        }
        if log.rows_dated_too_late > 0 {
            line.push_str(&format!(
                " [{} dated after it was last written]",
                counted(log.rows_dated_too_late, "row")
            ));
        }
        shape.fit(line)
    });
    agent::listed(lines, logs.collect(), "log", shape)
}
