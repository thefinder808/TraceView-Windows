//! Summarizes a log: severity counts, repeated message patterns, and minutes
//! when errors spiked. It answers "what's going on in this file?" without
//! requiring anyone to read the whole thing.

use crate::activity::{Activity, Gap};
use crate::encoding::{self, Encoding};
use crate::file::LogFile;
use crate::level::Level;
use crate::parse::Format;
use crate::query::{self, Control, QueryError, ROWS_PER_TASK};
use crate::time::Stamp;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::atomic::Ordering;

pub const DEFAULT_TOP: usize = 20;
pub const MAX_TOP: usize = 200;
/// The most problem patterns `summarize_with` lists, for counting them across
/// many logs rather than showing them.
pub const MAX_PROBLEMS: usize = 5_000;
const MAX_TEMPLATE_BYTES: usize = 200;
/// An example keeps the pattern's real values, such as an exit code, so it's
/// capped tighter than a query's messages.
const MAX_EXAMPLE_CHARS: usize = 500;
/// Limits on distinct patterns tracked, so a log of unique messages can't
/// exhaust memory. Rows past the limit are counted in `other_rows`.
const MAX_PATTERNS_PER_TASK: usize = 20_000;
const MAX_PATTERNS: usize = 200_000;
const MAX_SPIKES: usize = 10;
const MIN_SPIKE_ERRORS: u64 = 5;
const MIN_MINUTES_FOR_SPIKES: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelCounts {
    pub debug: u64,
    pub info: u64,
    pub notice: u64,
    pub warning: u64,
    pub error: u64,
    pub critical: u64,
}

impl LevelCounts {
    /// Counts one more row of `level`.
    pub fn add(&mut self, level: Level) {
        match level {
            Level::Debug => self.debug += 1,
            Level::Info => self.info += 1,
            Level::Notice => self.notice += 1,
            Level::Warning => self.warning += 1,
            Level::Error => self.error += 1,
            Level::Critical => self.critical += 1,
        }
    }

    /// Adds another set of counts, such as another part of a log or another file.
    pub fn absorb(&mut self, other: &LevelCounts) {
        self.debug += other.debug;
        self.info += other.info;
        self.notice += other.notice;
        self.warning += other.warning;
        self.error += other.error;
        self.critical += other.critical;
    }

    /// Rows of one level.
    pub fn get(&self, level: Level) -> u64 {
        match level {
            Level::Debug => self.debug,
            Level::Info => self.info,
            Level::Notice => self.notice,
            Level::Warning => self.warning,
            Level::Error => self.error,
            Level::Critical => self.critical,
        }
    }

    /// Rows of every level.
    pub fn total(&self) -> u64 {
        Level::ALL.iter().map(|level| self.get(*level)).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pattern {
    /// The message with variable parts replaced by `<n>`, `<hex>` or `<guid>`.
    pub template: String,
    /// The pattern's first row as written, with its real numbers and codes.
    /// Capped at 500 characters. Left out of JSON when empty, as when a caller
    /// drops examples for shorter output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub example: String,
    pub count: u64,
    /// The rows' severity. A template seen at several levels is a pattern at
    /// each.
    pub level: Level,
    pub first_row: u64,
    pub last_row: u64,
    pub first_seen: Option<String>,
    pub last_seen: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spike {
    /// The start of the minute.
    pub minute: String,
    pub errors: u64,
    pub rows: u64,
    /// The average errors per minute across the log, for comparison.
    pub typical_errors: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub format: Format,
    pub encoding: Encoding,
    pub total_rows: u64,
    pub rows_with_timestamps: u64,
    pub levels: LevelCounts,
    pub first_timestamp: Option<String>,
    pub last_timestamp: Option<String>,
    pub distinct_patterns: u64,
    /// Rows not grouped because the pattern limit was reached.
    pub other_rows: u64,
    /// The most frequent patterns overall.
    pub top_patterns: Vec<Pattern>,
    /// Warning and higher patterns, most severe first.
    pub problem_patterns: Vec<Pattern>,
    /// Minutes with unusually many errors, busiest first.
    pub error_spikes: Vec<Spike>,
    /// Gaps of a day or more with no rows, the longest few, in time order.
    /// Every row in the time range counts, even one the filter leaves out, as
    /// any row shows the log was being written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
    /// Gaps of a day or more not listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub other_gaps: usize,
    /// When the log had rows, to join with other logs' for their gaps.
    #[serde(skip)]
    pub activity: Activity,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Clone, Copy)]
struct Tally {
    count: u64,
    level: Level,
    first_row: u32,
    last_row: u32,
}

impl Tally {
    fn absorb(&mut self, other: Tally) {
        self.count += other.count;
        self.level = self.level.max(other.level);
        self.first_row = self.first_row.min(other.first_row);
        self.last_row = self.last_row.max(other.last_row);
    }
}

#[derive(Default)]
struct PatternCounts {
    tallies: HashMap<Vec<u8>, Tally>,
    other_rows: u64,
}

impl PatternCounts {
    fn merge(mut self, other: PatternCounts) -> PatternCounts {
        self.other_rows += other.other_rows;
        for (template, tally) in other.tallies {
            if let Some(existing) = self.tallies.get_mut(&template) {
                existing.absorb(tally);
            } else if self.tallies.len() < MAX_PATTERNS {
                self.tallies.insert(template, tally);
            } else {
                self.other_rows += tally.count;
            }
        }
        self
    }
}

fn hex_run(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count()
}

fn is_guid(bytes: &[u8]) -> bool {
    const LENGTHS: [usize; 5] = [8, 4, 4, 4, 12];
    let mut at = 0;
    for (part, length) in LENGTHS.iter().enumerate() {
        if hex_run(&bytes[at.min(bytes.len())..]) < *length {
            return false;
        }
        at += length;
        if part < 4 {
            if bytes.get(at) != Some(&b'-') {
                return false;
            }
            at += 1;
        }
    }
    !bytes.get(at).is_some_and(u8::is_ascii_alphanumeric)
}

/// Whether the word `bytes` starts with is a hex value without `0x`, such as
/// a hash, or a thread ID like `4cc8`: only hex digits, with a letter among
/// them, and a digit too unless it's 8 long or more. So words such as `cafe`
/// stay, and plain numbers are left to be numbers. A short ID of only
/// letters, such as `abc`, stays a word too, as it can't be told from one.
fn is_hex_word(bytes: &[u8]) -> bool {
    let run = hex_run(bytes);
    let word = &bytes[..run];
    !bytes.get(run).is_some_and(u8::is_ascii_alphanumeric)
        && word.iter().any(u8::is_ascii_alphabetic)
        && (run >= 8 || word.iter().any(u8::is_ascii_digit))
}

/// Replaces the variable parts of a message, so that messages differing only
/// by numbers, codes or IDs group together. Only the first line is used.
pub fn normalize(message: &[u8], output: &mut Vec<u8>) {
    output.clear();
    let line_end = message
        .iter()
        .position(|byte| matches!(byte, b'\n' | b'\r'))
        .unwrap_or(message.len());
    let message = &message[..line_end];
    let mut at = 0;
    while at < message.len() && output.len() < MAX_TEMPLATE_BYTES {
        let rest = &message[at..];
        let starts_word = at == 0 || !message[at - 1].is_ascii_alphanumeric();
        let byte = rest[0];
        if starts_word && byte.is_ascii_hexdigit() && is_guid(rest) {
            output.extend_from_slice(b"<guid>");
            at += 36;
        } else if starts_word
            && rest.len() > 2
            && byte == b'0'
            && matches!(rest[1], b'x' | b'X')
            && rest[2].is_ascii_hexdigit()
        {
            output.extend_from_slice(b"<hex>");
            at += 2 + hex_run(&rest[2..]);
        } else if starts_word && is_hex_word(rest) {
            // A short one, as a thread ID is, is a number, as the same kind
            // of ID with only digits would be, so the two group together.
            let run = hex_run(rest);
            let value: &[u8] = if run < 8 { b"<n>" } else { b"<hex>" };
            output.extend_from_slice(value);
            at += run;
        } else if byte.is_ascii_digit() {
            output.extend_from_slice(b"<n>");
            at += rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        } else {
            output.push(byte);
            at += 1;
        }
    }
}

fn stamp_text(log: &LogFile, row: u32) -> Option<String> {
    log.stamp_seconds(row as usize)
        .map(|seconds| Stamp::from_seconds(seconds).to_string())
}

/// `template` ends with its level's byte, which is left out.
fn to_pattern(
    log: &LogFile,
    template: &[u8],
    tally: &Tally,
    buffers: &mut (Vec<u8>, Vec<u8>),
) -> io::Result<Pattern> {
    let template = template.split_last().map_or(template, |(_, text)| text);
    let first = query::read_record(
        log,
        tally.first_row as usize,
        &mut buffers.0,
        &mut buffers.1,
    )?;
    let example = if first.message.chars().count() > MAX_EXAMPLE_CHARS {
        first.message.chars().take(MAX_EXAMPLE_CHARS).collect()
    } else {
        first.message
    };
    Ok(Pattern {
        template: encoding::display(template).into_owned(),
        example,
        count: tally.count,
        level: tally.level,
        first_row: u64::from(tally.first_row) + 1,
        last_row: u64::from(tally.last_row) + 1,
        first_seen: stamp_text(log, tally.first_row),
        last_seen: stamp_text(log, tally.last_row),
    })
}

/// Finds minutes well above the log's usual error rate.
fn find_spikes(minutes: &HashMap<u32, (u64, u64)>) -> Vec<Spike> {
    if minutes.len() < MIN_MINUTES_FOR_SPIKES {
        return Vec::new();
    }
    let count = minutes.len() as f64;
    let mean = minutes
        .values()
        .map(|(_, errors)| *errors as f64)
        .sum::<f64>()
        / count;
    let variance = minutes
        .values()
        .map(|(_, errors)| (*errors as f64 - mean).powi(2))
        .sum::<f64>()
        / count;
    // Counts are whole numbers, so the margin only guards against rounding. It
    // means perfectly steady errors, with no deviation at all, are never a spike.
    let threshold = mean + 3.0 * variance.sqrt() + 0.5;
    let mut spikes: Vec<(u32, u64, u64)> = minutes
        .iter()
        .filter(|(_, (_, errors))| *errors as f64 > threshold && *errors >= MIN_SPIKE_ERRORS)
        .map(|(minute, (rows, errors))| (*minute, *errors, *rows))
        .collect();
    spikes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    spikes.truncate(MAX_SPIKES);
    spikes
        .into_iter()
        .map(|(minute, errors, rows)| Spike {
            minute: Stamp::from_seconds(minute * 60).to_string(),
            errors,
            rows,
            typical_errors: (mean * 100.0).round() / 100.0,
        })
        .collect()
}

/// Summarizes the whole log using all cores. `top` caps each pattern list.
pub fn summarize(log: &LogFile, top: usize, control: &Control) -> Result<Summary, QueryError> {
    summarize_matching(log, top, &query::Query::default(), control)
}

/// Summarizes only the rows `filter` matches, as a query would find them, such
/// as those in a time range or not matching `exclude`. Its paging is ignored,
/// and `total_rows` counts only the rows kept.
pub fn summarize_matching(
    log: &LogFile,
    top: usize,
    filter: &query::Query,
    control: &Control,
) -> Result<Summary, QueryError> {
    summarize_with(log, top, top, filter, control)
}

/// As `summarize_matching`, but listing up to `problems` problem patterns, as
/// many as `MAX_PROBLEMS`, however many top patterns are listed. Each costs a
/// read of its example row.
pub fn summarize_with(
    log: &LogFile,
    top: usize,
    problems: usize,
    filter: &query::Query,
    control: &Control,
) -> Result<Summary, QueryError> {
    let top = top.clamp(1, MAX_TOP);
    let problems = problems.clamp(1, MAX_PROBLEMS);
    let rows = log.rows();
    let matcher = query::Matcher::new(filter)?;
    // Filters on text find their rows first. Others are answered by the index.
    let matched = if matcher.needs_row_text() {
        Some(query::matching_rows(log, &matcher, control)?)
    } else {
        None
    };
    let keep = |row: usize| match &matched {
        Some(matched) => matched.binary_search(&(row as u32)).is_ok(),
        None => matcher.passes_index(log, row),
    };

    let mut kept = 0u64;
    let mut levels = LevelCounts::default();
    let mut rows_with_timestamps = 0;
    let (mut earliest, mut latest) = (u32::MAX, 0);
    let mut minutes: HashMap<u32, (u64, u64)> = HashMap::new();
    let mut current_minute = (u32::MAX, 0u64, 0u64);
    let mut activity = Activity::default();
    for row in 0..rows {
        let in_range = matcher.passes_index(log, row);
        let stamp = log.stamp_seconds(row);
        // Any row in the time range shows the log was being written, even one
        // left out as noise, so gaps count them all.
        if let Some(seconds) = stamp.filter(|_| in_range) {
            activity.add(seconds);
        }
        // Rows a text filter keeps are always in range, so this is `keep(row)`
        // without asking the index twice.
        let kept_row = match &matched {
            Some(matched) => matched.binary_search(&(row as u32)).is_ok(),
            None => in_range,
        };
        if !kept_row {
            continue;
        }
        kept += 1;
        let level = log.level(row);
        levels.add(level);
        if let Some(seconds) = stamp {
            rows_with_timestamps += 1;
            earliest = earliest.min(seconds);
            latest = latest.max(seconds);
            let minute = seconds / 60;
            // Logs are mostly in order, so one running bucket avoids most lookups.
            if minute != current_minute.0 {
                if current_minute.0 != u32::MAX {
                    let entry = minutes.entry(current_minute.0).or_default();
                    entry.0 += current_minute.1;
                    entry.1 += current_minute.2;
                }
                current_minute = (minute, 0, 0);
            }
            current_minute.1 += 1;
            current_minute.2 += u64::from(level >= Level::Error);
        }
    }
    if current_minute.0 != u32::MAX {
        let entry = minutes.entry(current_minute.0).or_default();
        entry.0 += current_minute.1;
        entry.1 += current_minute.2;
    }

    let counts: PatternCounts = (0..rows.div_ceil(ROWS_PER_TASK))
        .into_par_iter()
        .map_init(
            || (Vec::new(), Vec::new(), Vec::new()),
            |(buffer, scratch, template), task| -> Result<PatternCounts, QueryError> {
                if control.cancel.load(Ordering::Relaxed) {
                    return Err(QueryError::Cancelled);
                }
                let start = task * ROWS_PER_TASK;
                let end = (start + ROWS_PER_TASK).min(rows);
                let mut counts = PatternCounts::default();
                // A task with no rows in range skips reading the file.
                if !(start..end).any(keep) {
                    control.rows_done.fetch_add(end - start, Ordering::Relaxed);
                    return Ok(counts);
                }
                log.read_rows(start..end, buffer, |row, raw, _| {
                    if !keep(row) {
                        return;
                    }
                    let text = log.text(raw, scratch);
                    normalize(log.fields(text).message, template);
                    let level = log.level(row);
                    // A template is counted at each level apart, so one that's
                    // sometimes an error, as an IIS request is by its status,
                    // says how many times it was. The last byte is the level.
                    template.push(level as u8);
                    let row = row as u32;
                    if let Some(tally) = counts.tallies.get_mut(template.as_slice()) {
                        tally.absorb(Tally {
                            count: 1,
                            level,
                            first_row: row,
                            last_row: row,
                        });
                    } else if counts.tallies.len() < MAX_PATTERNS_PER_TASK {
                        counts.tallies.insert(
                            template.clone(),
                            Tally {
                                count: 1,
                                level,
                                first_row: row,
                                last_row: row,
                            },
                        );
                    } else {
                        counts.other_rows += 1;
                    }
                })?;
                control.rows_done.fetch_add(end - start, Ordering::Relaxed);
                Ok(counts)
            },
        )
        .try_reduce(PatternCounts::default, |left, right| Ok(left.merge(right)))?;

    let mut by_count: Vec<(&Vec<u8>, &Tally)> = counts.tallies.iter().collect();
    by_count.sort_by(|a, b| {
        b.1.count
            .cmp(&a.1.count)
            .then(a.1.first_row.cmp(&b.1.first_row))
    });
    let mut buffers = (Vec::new(), Vec::new());
    let top_patterns = by_count
        .iter()
        .take(top)
        .map(|(template, tally)| to_pattern(log, template, tally, &mut buffers))
        .collect::<io::Result<_>>()?;

    let mut by_severity: Vec<&(&Vec<u8>, &Tally)> = by_count
        .iter()
        .filter(|(_, tally)| tally.level >= Level::Warning)
        .collect();
    by_severity.sort_by(|a, b| {
        b.1.level
            .cmp(&a.1.level)
            .then(b.1.count.cmp(&a.1.count))
            .then(a.1.first_row.cmp(&b.1.first_row))
    });
    let problem_patterns = by_severity
        .iter()
        .take(problems)
        .map(|(template, tally)| to_pattern(log, template, tally, &mut buffers))
        .collect::<io::Result<_>>()?;

    let has_times = rows_with_timestamps > 0;
    let (gaps, other_gaps) = activity.gaps();
    Ok(Summary {
        format: log.format(),
        encoding: log.encoding(),
        total_rows: kept,
        rows_with_timestamps,
        levels,
        first_timestamp: has_times.then(|| Stamp::from_seconds(earliest).to_string()),
        last_timestamp: has_times.then(|| Stamp::from_seconds(latest).to_string()),
        distinct_patterns: counts.tallies.len() as u64,
        other_rows: counts.other_rows,
        top_patterns,
        problem_patterns,
        error_spikes: find_spikes(&minutes),
        gaps,
        other_gaps,
        activity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use std::sync::atomic::AtomicU64;

    fn open(text: &str) -> (tempfile::TempDir, LogFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        std::fs::write(&path, text).unwrap();
        let (log, _) = LogFile::open_with_cache(&path, None, &AtomicU64::new(0)).unwrap();
        (dir, log)
    }

    fn normalized(text: &str) -> String {
        let mut output = Vec::new();
        normalize(text.as_bytes(), &mut output);
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn normalize_replaces_variable_parts() {
        assert_eq!(normalized("retry 3 of 10"), "retry <n> of <n>");
        assert_eq!(
            normalized("error 0x80004005 returned"),
            "error <hex> returned"
        );
        assert_eq!(normalized("update KB5034441 failed"), "update KB<n> failed");
        assert_eq!(
            normalized("id {6F9619FF-8B86-D011-B42D-00C04FC964FF} seen"),
            "id {<guid>} seen"
        );
        assert_eq!(normalized("hash deadbeef12 ok"), "hash <hex> ok");
    }

    #[test]
    fn a_short_hex_id_is_one_value_so_machines_group_together() {
        // A thread ID differs from PC to PC. Read as numbers around letters,
        // the same message made a pattern of its own on each. One with only
        // digits is a number, so one with letters is too.
        assert_eq!(normalized("tid(4cc8) failed"), "tid(<n>) failed");
        assert_eq!(normalized("tid(1a2f) failed"), "tid(<n>) failed");
        assert_eq!(normalized("tid(2834) failed"), "tid(<n>) failed");
        assert_eq!(normalized("PID=4436 TID=b7c"), "PID=<n> TID=<n>");
        // Without a digit, a short word of hex letters is still a word.
        assert_eq!(normalized("TID=abc"), "TID=abc");
        // A long one is a hex value, as a hash is.
        assert_eq!(normalized("hash 1a2b3c4d"), "hash <hex>");
    }

    #[test]
    fn normalize_leaves_ordinary_words_alone() {
        assert_eq!(normalized("added feed cafe"), "added feed cafe");
        assert_eq!(normalized("no numbers here"), "no numbers here");
        // Numbers with a unit or ending stay numbers.
        assert_eq!(normalized("took 100ms on 64bit"), "took <n>ms on <n>bit");
        assert_eq!(normalized("the 2nd try"), "the <n>nd try");
    }

    #[test]
    fn normalize_uses_only_the_first_line() {
        assert_eq!(normalized("first\r\nsecond"), "first");
    }

    #[test]
    fn normalize_caps_template_length() {
        assert!(normalized(&"x".repeat(5000)).len() <= MAX_TEMPLATE_BYTES);
    }

    #[test]
    fn normalize_handles_truncated_tokens() {
        for text in ["0x", "0", "deadbeef", "6F9619FF-8B86", "6F9619FF-", ""] {
            let _ = normalized(text);
        }
    }

    #[test]
    fn gaps_count_every_row_in_the_range_even_excluded_ones() {
        let (_dir, log) = open(
            "2026-01-01 10:00:00 host a[1]: tick\n2026-01-05 10:00:00 host a[1]: noise\n2026-01-09 10:00:00 host a[1]: tick\n2026-01-20 10:00:00 host a[1]: tick\n",
        );
        let days =
            |summary: &Summary| -> Vec<f64> { summary.gaps.iter().map(|gap| gap.days).collect() };
        let all = summarize(&log, 5, &Control::default()).unwrap();
        assert_eq!(days(&all), [4.0, 4.0, 11.0]);
        assert_eq!(all.gaps[2].from, "2026-01-09T10:00:00.000");
        assert_eq!(all.gaps[2].to, "2026-01-20T10:00:00.000");
        assert_eq!(all.other_gaps, 0);
        // Leaving the noise out of the summary leaves the gaps as they were,
        // as the row still shows the log was being written.
        let quiet = query::Query {
            exclude: vec!["noise".to_string()],
            ..query::Query::default()
        };
        let excluded = summarize_matching(&log, 5, &quiet, &Control::default()).unwrap();
        assert_eq!(excluded.total_rows, 3);
        assert_eq!(excluded.gaps, all.gaps);
        // A time range only looks within it.
        let range = query::Query {
            from: Some("2026-01-04".to_string()),
            to: Some("2026-01-10".to_string()),
            ..query::Query::default()
        };
        let within = summarize_matching(&log, 5, &range, &Control::default()).unwrap();
        assert_eq!(days(&within), [4.0]);
        // JSON leaves gaps out when there are none.
        let json = serde_json::to_value(&within).unwrap();
        assert!(json.get("gaps").is_some());
        assert!(json.get("other_gaps").is_none());
        assert!(json.get("activity").is_none());
    }

    #[test]
    fn a_time_range_summarizes_only_its_rows() {
        let (_dir, log) = open(
            "2026-01-01 10:00:00 host a[1]: retry 1 failed\nno time here\n2026-01-02 09:00:00 host a[1]: disk full error\n2026-01-03 08:00:00 host a[1]: all good\n",
        );
        let between = |from: Option<&str>, to: Option<&str>| {
            summarize_matching(
                &log,
                10,
                &query::Query {
                    from: from.map(str::to_string),
                    to: to.map(str::to_string),
                    ..query::Query::default()
                },
                &Control::default(),
            )
        };
        let day_two = between(Some("2026-01-02"), Some("2026-01-02")).unwrap();
        assert_eq!(day_two.total_rows, 1, "rows with no time are left out");
        assert_eq!(day_two.levels.error, 1);
        assert_eq!(day_two.problem_patterns.len(), 1);
        assert_eq!(day_two.problem_patterns[0].template, "disk full error");
        assert_eq!(
            day_two.first_timestamp.as_deref(),
            Some("2026-01-02T09:00:00.000")
        );

        let from_day_two = between(Some("2026-01-02"), None).unwrap();
        assert_eq!(from_day_two.total_rows, 2);

        let whole = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(whole.total_rows, 4, "no range keeps every row");

        assert_eq!(
            between(Some("someday"), None).unwrap_err().code(),
            "invalid_time"
        );
    }

    #[test]
    fn excluded_rows_are_not_counted_or_grouped() {
        let (_dir, log) = open(
            "2026-01-01 10:00:00 host a[1]: ReadStringFromFile failed (0x80070002)\n2026-01-01 10:00:01 host a[1]: disk full error\n2026-01-01 10:00:02 host a[1]: ReadStringFromFile failed (0x80070002)\n",
        );
        let summary = summarize_matching(
            &log,
            10,
            &query::Query {
                exclude: vec![
                    "readstringfromfile".to_string(),
                    "nothing (else".to_string(),
                ],
                ..query::Query::default()
            },
            &Control::default(),
        );
        assert_eq!(summary.unwrap_err().code(), "invalid_pattern");

        let summary = summarize_matching(
            &log,
            10,
            &query::Query {
                exclude: vec!["readstringfromfile".to_string()],
                ..query::Query::default()
            },
            &Control::default(),
        )
        .unwrap();
        assert_eq!(summary.total_rows, 1);
        assert_eq!(summary.levels.error, 1);
        assert_eq!(summary.problem_patterns.len(), 1);
        assert_eq!(summary.problem_patterns[0].template, "disk full error");
    }

    #[test]
    fn groups_rows_into_patterns_with_their_extent() {
        let (_dir, log) = open(
            "2026-01-01 10:00:00 host a[1]: retry 1 failed\n2026-01-01 10:00:01 host a[1]: all good\n2026-01-01 10:00:02 host a[1]: retry 2 failed\n",
        );
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.total_rows, 3);
        assert_eq!(summary.levels.error, 2);
        assert_eq!(summary.levels.info, 1);
        assert_eq!(summary.distinct_patterns, 2);

        let top = &summary.top_patterns[0];
        assert_eq!(top.template, "retry <n> failed");
        assert_eq!(top.example, "retry 1 failed");
        assert_eq!(top.count, 2);
        assert_eq!((top.first_row, top.last_row), (1, 3));
        assert_eq!(top.first_seen.as_deref(), Some("2026-01-01T10:00:00.000"));
        assert_eq!(top.last_seen.as_deref(), Some("2026-01-01T10:00:02.000"));
        assert_eq!(summary.problem_patterns.len(), 1);
        assert_eq!(
            summary.first_timestamp.as_deref(),
            Some("2026-01-01T10:00:00.000")
        );
    }

    #[test]
    fn a_template_is_counted_at_each_level_apart() {
        // CBS raises a row to an error by its HRESULT, which the template
        // leaves out, so the same template can be information or an error.
        let (_dir, log) = open(
            "2026-01-01 10:00:00, Info CBS Loaded package. [HRESULT = 0x00000000]\n\
             2026-01-01 10:00:01, Info CBS Loaded package. [HRESULT = 0x800f0805]\n\
             2026-01-01 10:00:02, Info CBS Loaded package. [HRESULT = 0x00000000]\n",
        );
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.distinct_patterns, 2);
        let [problem] = summary.problem_patterns.as_slice() else {
            panic!("{:?}", summary.problem_patterns);
        };
        assert_eq!(problem.template, "Loaded package. [HRESULT = <hex>]");
        assert_eq!((problem.count, problem.level), (1, Level::Error));
        assert_eq!(problem.example, "Loaded package. [HRESULT = 0x800f0805]");
        let top = &summary.top_patterns[0];
        assert_eq!((top.count, top.level), (2, Level::Info));
        assert_eq!(top.template, problem.template);
    }

    #[test]
    fn problem_patterns_list_the_most_severe_first() {
        let (_dir, log) = open("retrying now\nretrying now\nretrying now\nit failed\n");
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.problem_patterns[0].template, "it failed");
        assert_eq!(summary.problem_patterns[1].template, "retrying now");
        assert_eq!(summary.top_patterns[0].template, "retrying now");
    }

    #[test]
    fn problems_can_be_listed_past_the_top_for_counting() {
        // 250 failures, each once, told apart by words rather than numbers.
        let mut text = String::new();
        for at in 0..250u8 {
            let word: String = [b'g' + at / 20, b'g' + at % 20]
                .iter()
                .map(|&byte| char::from(byte))
                .collect();
            writeln!(text, "step {word} failed").unwrap();
        }
        let (_dir, log) = open(&text);
        let shown = summarize(&log, MAX_TOP, &Control::default()).unwrap();
        assert_eq!(shown.problem_patterns.len(), MAX_TOP);
        let all = query::Query::default();
        let counted = summarize_with(&log, 1, MAX_PROBLEMS, &all, &Control::default()).unwrap();
        assert_eq!(counted.problem_patterns.len(), 250);
        assert_eq!(counted.top_patterns.len(), 1);
    }

    #[test]
    fn a_long_example_is_cut_short() {
        let (_dir, log) = open(&format!(
            "{}
",
            "x".repeat(2000)
        ));
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.top_patterns[0].example.len(), MAX_EXAMPLE_CHARS);
    }

    #[test]
    fn the_top_option_caps_the_lists() {
        let text: String = (0..50)
            .map(|n| format!("kind{}x message\n", (b'a' + n % 26) as char))
            .collect();
        let (_dir, log) = open(&text);
        let summary = summarize(&log, 3, &Control::default()).unwrap();
        assert_eq!(summary.top_patterns.len(), 3);
        assert!(summary.distinct_patterns > 3);
    }

    #[test]
    fn finds_an_error_spike_in_one_minute() {
        let mut text = String::new();
        for minute in 0..30 {
            writeln!(text, "2026-01-01 10:{minute:02}:00 host a[1]: all good").unwrap();
        }
        for second in 0..40 {
            writeln!(text, "2026-01-01 10:15:{second:02} host a[1]: disk failed").unwrap();
        }
        let (_dir, log) = open(&text);
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.error_spikes.len(), 1);
        let spike = &summary.error_spikes[0];
        assert_eq!(spike.minute, "2026-01-01T10:15:00.000");
        assert_eq!(spike.errors, 40);
    }

    #[test]
    fn steady_errors_are_not_a_spike() {
        let mut text = String::new();
        for minute in 0..30 {
            for second in 0..6 {
                writeln!(
                    text,
                    "2026-01-01 10:{minute:02}:{second:02} host a[1]: disk failed"
                )
                .unwrap();
            }
        }
        let (_dir, log) = open(&text);
        assert!(summarize(&log, 10, &Control::default())
            .unwrap()
            .error_spikes
            .is_empty());
    }

    #[test]
    fn an_empty_log_summarizes_cleanly() {
        let (_dir, log) = open("");
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        assert_eq!(summary.total_rows, 0);
        assert_eq!(summary.first_timestamp, None);
        assert!(summary.top_patterns.is_empty());
    }

    #[test]
    fn cancelling_stops_the_summary() {
        let (_dir, log) = open("a\nb\n");
        let control = Control::default();
        control.cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            summarize(&log, 10, &control).unwrap_err().code(),
            "cancelled"
        );
    }

    #[test]
    fn summaries_serialize_to_json() {
        let (_dir, log) = open("it failed\n");
        let summary = summarize(&log, 10, &Control::default()).unwrap();
        let json = serde_json::to_string(&summary).unwrap();
        assert_eq!(serde_json::from_str::<Summary>(&json).unwrap(), summary);
    }
}
