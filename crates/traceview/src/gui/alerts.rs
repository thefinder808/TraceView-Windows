//! Watching a tab for rows that match a pattern as live tail adds them, so the
//! person can be told when one does while they look elsewhere.
//!
//! A watch is a search like Find's, which live tail keeps current by searching
//! only the rows that changed. Rows the tab had when the watch started never
//! count. A match is new once its row is past the last row alerted about in
//! its file, so a row counts only after the search has looked at it, however
//! new rows and searches interleave.

use super::row_cache::SharedLog;
use super::search::{self, Matches, Target};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};
use tv_engine::encoding;
use tv_platform::Waker;

/// At most one alert per watch in this long. Matches in between go into the
/// next one's count.
pub const QUIET: Duration = Duration::from_secs(10);
/// A notification shows this much of a row's message, at most.
const MOST_CHARS: usize = 200;

/// New matches to tell the person about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// How many new rows matched since the last alert.
    pub count: usize,
    /// The first of them: its file in the tab, and its row in that file.
    pub source: usize,
    pub row: usize,
    /// That row's message, its first line, shortened to fit a notification.
    pub message: String,
}

pub struct Watch {
    /// What it watches for, as typed.
    pub text: String,
    /// How many new rows have matched since it started.
    pub found: usize,
    matches: Matches,
    /// For each file, the first row that can still be new.
    from: Vec<usize>,
    /// New matches not alerted about yet, as file and row.
    pending: Vec<(usize, usize)>,
    /// The first pending match's message, read on another thread.
    reading: Option<Receiver<String>>,
    last_alert: Option<Instant>,
    /// When a thread will wake the window, once the quiet time is over.
    wake_at: Option<Instant>,
}

impl Watch {
    /// Starts watching `target` for `text`, in the filter box's syntax.
    /// `rows` is how many rows each file has now, none of which count.
    pub fn start(
        text: &str,
        target: Target,
        rows: Vec<usize>,
        waker: &Waker,
    ) -> Result<Self, String> {
        let query = search::parse(text)?;
        Ok(Self {
            text: text.trim().to_string(),
            found: 0,
            matches: Matches::start(target, query, waker),
            from: rows,
            pending: Vec::new(),
            reading: None,
            last_alert: None,
            wake_at: None,
        })
    }

    /// The search, for the tab to keep current as live tail changes the log.
    pub fn matches_mut(&mut self) -> &mut Matches {
        &mut self.matches
    }

    /// A file was replaced, as when a log rolls over to a new one, so all its
    /// rows can be new.
    pub fn replaced(&mut self, source: usize) {
        if let Some(from) = self.from.get_mut(source) {
            *from = 0;
        }
    }

    /// Picks up finished searches and reads, and returns an alert once one is
    /// due. `locate` turns a tab row into its file and row, and `log` gives a
    /// file's log, to read a row's message from.
    pub fn poll(
        &mut self,
        locate: impl Fn(usize) -> Option<(usize, usize)>,
        log: impl Fn(usize) -> Option<SharedLog>,
        waker: &Waker,
    ) -> Result<Option<Alert>, String> {
        if self.matches.poll(waker)? {
            self.collect(&locate);
        }
        if let Some(reading) = &self.reading {
            let message = match reading.try_recv() {
                Ok(message) => message,
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => String::new(),
            };
            self.reading = None;
            return Ok(Some(self.alert(message)));
        }
        let Some(&(source, row)) = self.pending.first() else {
            return Ok(None);
        };
        let wait = self
            .last_alert
            .map_or(Duration::ZERO, |last| QUIET.saturating_sub(last.elapsed()));
        if !wait.is_zero() {
            // Nothing else may wake the window by then, so a thread does.
            if self.wake_at.is_none_or(|at| at < Instant::now()) {
                self.wake_at = Some(Instant::now() + wait);
                let waker = waker.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(wait);
                    waker.wake();
                });
            }
            return Ok(None);
        }
        let Some(log) = log(source) else {
            return Ok(Some(self.alert(String::new())));
        };
        // Reading may wait on a network share, so it's done on another thread.
        let (sender, receiver) = channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let _ = sender.send(first_line(&log, row));
            waker.wake();
        });
        self.reading = Some(receiver);
        Ok(None)
    }

    /// Adds the matches past each file's first row that can be new.
    fn collect(&mut self, locate: &impl Fn(usize) -> Option<(usize, usize)>) {
        let Some(rows) = self.matches.rows() else {
            return;
        };
        let mut found: Vec<(usize, usize)> = rows
            .iter()
            .filter_map(|position| locate(*position as usize))
            .filter(|(source, row)| self.from.get(*source).is_some_and(|from| row >= from))
            .collect();
        found.sort_unstable();
        for (source, row) in &found {
            self.from[*source] = self.from[*source].max(row + 1);
        }
        self.found += found.len();
        self.pending.extend(found);
    }

    fn alert(&mut self, message: String) -> Alert {
        let (source, row) = self.pending.first().copied().unwrap_or_default();
        let alert = Alert {
            count: self.pending.len(),
            source,
            row,
            message,
        };
        self.pending.clear();
        self.last_alert = Some(Instant::now());
        alert
    }
}

/// A row's message, its first line only, shortened to fit a notification.
fn first_line(log: &SharedLog, row: usize) -> String {
    let Ok(log) = log.read() else {
        return String::new();
    };
    let (mut buffer, mut scratch) = (Vec::new(), Vec::new());
    let mut message = String::new();
    let _ = log.read_rows(row..row + 1, &mut buffer, |_, raw, _| {
        let fields = log.fields(log.text(raw, &mut scratch));
        let text = encoding::display(fields.message);
        message = text.lines().next().unwrap_or_default().trim().to_string();
    });
    shorten(&message)
}

/// Text cut to [`MOST_CHARS`], ending in an ellipsis if it was cut.
fn shorten(text: &str) -> String {
    if text.chars().count() <= MOST_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MOST_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, RwLock};
    use tv_engine::{Change, LogFile};

    fn line(level: &str, message: &str) -> String {
        format!("2026-01-01 10:00:00 host app[1]: {level}: {message}\n")
    }

    fn open(text: &str) -> (tempfile::TempDir, std::path::PathBuf, SharedLog) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        std::fs::write(&path, text).unwrap();
        let (log, _) = LogFile::open_with_cache(&path, None, &AtomicU64::new(0)).unwrap();
        (dir, path, Arc::new(RwLock::new(log)))
    }

    /// Adds lines to the file and brings the log up to date, as live tail
    /// does, then tells the watch which rows changed.
    fn append(path: &std::path::Path, log: &SharedLog, watch: &mut Watch, lines: &[String]) {
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        for line in lines {
            file.write_all(line.as_bytes()).unwrap();
        }
        drop(file);
        let before = log.read().unwrap().rows();
        let plan = log
            .read()
            .unwrap()
            .prepare_refresh(&AtomicU64::new(0))
            .unwrap()
            .expect("the file grew");
        let change = log.write().unwrap().apply_refresh(plan).unwrap();
        assert!(matches!(change, Some(Change::Appended { .. })));
        watch
            .matches_mut()
            .changed_from(before.saturating_sub(1), &Waker::detached());
    }

    /// Polls until the watch gives an alert, or `limit` passes without one.
    fn wait(watch: &mut Watch, log: &SharedLog, limit: Duration) -> Option<Alert> {
        let started = Instant::now();
        while started.elapsed() < limit {
            let alert = watch
                .poll(
                    |row| Some((0, row)),
                    |_| Some(log.clone()),
                    &Waker::detached(),
                )
                .unwrap();
            if alert.is_some() {
                return alert;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    fn watching(text: &str, log: &SharedLog) -> Watch {
        let rows = log.read().unwrap().rows();
        let mut watch = Watch::start(
            text,
            Target::Log(log.clone()),
            vec![rows],
            &Waker::detached(),
        )
        .unwrap();
        // The first search finds only rows that were there already.
        assert_eq!(wait(&mut watch, log, Duration::from_millis(300)), None);
        watch
    }

    #[test]
    fn only_new_matching_rows_alert() {
        let (_dir, path, log) = open(&line("ERROR", "exit code 1603 before"));
        let mut watch = watching("exit code", &log);
        append(
            &path,
            &log,
            &mut watch,
            &[
                line("INFO", "starting"),
                line("ERROR", "exit code 1603 now"),
            ],
        );
        let alert = wait(&mut watch, &log, Duration::from_secs(5)).expect("an alert");
        assert_eq!(
            alert,
            Alert {
                count: 1,
                source: 0,
                row: 2,
                message: "exit code 1603 now".to_string(),
            }
        );
        assert_eq!(watch.found, 1);
    }

    #[test]
    fn matches_soon_after_an_alert_wait_and_are_counted_together() {
        let (_dir, path, log) = open(&line("INFO", "start"));
        let mut watch = watching("level:error", &log);
        append(&path, &log, &mut watch, &[line("ERROR", "first")]);
        assert_eq!(
            wait(&mut watch, &log, Duration::from_secs(5)).map(|alert| alert.count),
            Some(1)
        );
        append(
            &path,
            &log,
            &mut watch,
            &[line("ERROR", "second"), line("ERROR", "third")],
        );
        assert_eq!(
            wait(&mut watch, &log, Duration::from_millis(500)),
            None,
            "it's quiet for a while after an alert"
        );
        assert_eq!(watch.found, 3);
        // Once the quiet time is over, both come in one alert.
        watch.last_alert = Some(Instant::now() - QUIET);
        let alert = wait(&mut watch, &log, Duration::from_secs(5)).unwrap();
        assert_eq!(
            (alert.count, alert.row, alert.message.as_str()),
            (2, 2, "second")
        );
    }

    #[test]
    fn a_replaced_file_counts_from_its_start() {
        let (_dir, _path, log) = open(&line("ERROR", "old"));
        let mut watch = watching("level:error", &log);
        watch.replaced(0);
        watch
            .matches_mut()
            .restart(Target::Log(log.clone()), true, &Waker::detached());
        let alert = wait(&mut watch, &log, Duration::from_secs(5)).unwrap();
        assert_eq!((alert.row, alert.message.as_str()), (0, "old"));
    }

    #[test]
    fn a_pattern_that_doesnt_parse_is_refused() {
        let (_dir, _path, log) = open(&line("INFO", "x"));
        let error = Watch::start("/[unclosed/", Target::Log(log), vec![1], &Waker::detached());
        assert!(error.is_err());
    }

    #[test]
    fn long_messages_are_shortened_for_a_notification() {
        assert_eq!(shorten("short"), "short");
        let long = "word ".repeat(100);
        let shortened = shorten(&long);
        assert_eq!(shortened.chars().count(), MOST_CHARS);
        assert!(shortened.ends_with("word…"));
    }
}
