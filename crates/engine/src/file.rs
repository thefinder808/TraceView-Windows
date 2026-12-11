//! An opened log: its row index, row reading, and following a live file.

use crate::cache::{self, Stamp as CacheStamp};
use crate::custom::{self, CustomFormat};
use crate::encoding::{self, Encoding};
use crate::index::{self, Layout, RowArrays};
use crate::level::Level;
use crate::parse::{self, Fields, Format, Hint, ParseContext};
use crate::reader::{self, Source};
use crate::time::{self, YearHint};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Small files index so quickly that a cache entry isn't worth writing.
const CACHE_MIN_LEN: u64 = 64 * 1024 * 1024;
const HEAD_LEN: usize = 64 * 1024;
/// Logs up to this size are read whole when opened, in one read, rather than
/// separately for their format, index and fingerprint. Nearly every
/// ConfigMgr log is, and a slow network share then answers once.
const READ_WHOLE_LEN: u64 = 16 * 1024 * 1024;
/// The most contiguous row data read at once.
const READ_BLOCK: u64 = 4 * 1024 * 1024;
/// Rows longer than this are cut off when read, so one enormous row can't
/// exhaust memory. The rest of the row stays in the file.
pub const MAX_ROW_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheUse {
    /// No usable entry, so the whole file was indexed.
    Miss,
    /// An entry matched the file exactly.
    Hit,
    /// An entry matched the start of a log that had grown, so only new rows were indexed.
    Extended,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct OpenStats {
    pub cache: CacheUse,
    pub seconds: f64,
}

/// What changed on disk since the log was last read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Unchanged,
    /// Rows were added. `new_rows` can be zero when only the last row grew.
    Appended {
        new_rows: usize,
    },
    /// The file was truncated or replaced, so everything was indexed again.
    Reset,
    /// The path no longer exists. Rows read so far remain available if the
    /// file is still held open.
    Removed,
}

pub struct LogFile {
    path: PathBuf,
    file: File,
    layout: Layout,
    context: ParseContext,
    rows: RowArrays,
    indexed_len: u64,
    modified: SystemTime,
    fingerprint: u64,
    /// The custom formats it could be read as, to choose again if the file is
    /// replaced.
    formats: Vec<Arc<CustomFormat>>,
}

/// A refresh that has done its reading and scanning, ready for
/// [`LogFile::apply_refresh`] to put in place quickly. It can be sent to the
/// thread that holds the log's write lock.
pub struct RefreshPlan {
    /// The log's state when the plan was prepared, so a plan is never applied
    /// to a log that has changed since.
    base: Snapshot,
    change: Change,
    /// The file as it was read. `None` when it was removed.
    reopened: Option<Reopened>,
}

impl RefreshPlan {
    /// What applying the plan will report.
    pub fn change(&self) -> Change {
        self.change
    }
}

struct Reopened {
    file: File,
    len: u64,
    modified: SystemTime,
    fingerprint: u64,
    layout: Layout,
    context: ParseContext,
    rows: NewRows,
}

enum NewRows {
    /// Rows to put after the first `keep` rows. Only used when the arrays
    /// already have room for them, so applying them never reallocates.
    Append { keep: usize, added: RowArrays },
    /// A whole new index, after a reset or when the arrays were full.
    Replace(RowArrays),
}

/// Every change a refresh applies alters at least the length or the modified
/// time, so an unchanged snapshot means no refresh happened in between.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    rows: usize,
    indexed_len: u64,
    modified: SystemTime,
    fingerprint: u64,
}

fn modified_nanos(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
}

/// Reads the start of the file to find its encoding and format. A custom
/// format meant for the file's name comes first, then SCCM, then a custom
/// format that matches most of the first lines, and plain text otherwise.
fn detect_layout(
    source: Source<'_>,
    len: u64,
    path: &Path,
    formats: &[Arc<CustomFormat>],
) -> io::Result<(Layout, Option<Arc<CustomFormat>>, Hint)> {
    let mut head = vec![0u8; HEAD_LEN.min(len as usize)];
    let filled = source.read_at(0, &mut head)?;
    head.truncate(filled);
    let (encoding, body_offset) = encoding::detect(&head);
    let body = head.get(body_offset as usize..).unwrap_or(&[]);
    let mut scratch = Vec::new();
    let text = encoding.to_utf8(body, &mut scratch);
    let file_name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let complete = filled as u64 >= len;
    let custom = custom::for_file_name(formats, &file_name)
        .or_else(|| {
            (parse::detect_format(text) == Format::Plain)
                .then(|| custom::for_contents(formats, text, complete))
                .flatten()
        })
        .cloned();
    let format = match &custom {
        Some(_) => Format::Custom,
        None => parse::detect_format(text),
    };
    let hint = match format {
        Format::Plain => parse::hint_for(text),
        Format::Sccm | Format::Custom | Format::Event | Format::Dump => Hint::None,
    };
    // A log in UTC is indexed in this PC's time zone, so an index cached in
    // another zone is rebuilt.
    let format_key = match (&custom, hint) {
        (Some(custom), _) => custom.key(),
        (None, Hint::W3c(columns)) if columns.utc => time::local_zone_key(),
        (None, _) => 0,
    };
    let layout = Layout {
        encoding,
        format,
        body_offset,
        format_key,
    };
    Ok((layout, custom, hint))
}

fn check_size(len: u64) -> io::Result<()> {
    if len >= index::MAX_FILE_LEN {
        return Err(io::Error::other("files of 1 TiB or more aren't supported"));
    }
    Ok(())
}

fn check_rows(rows: usize) -> io::Result<()> {
    if rows > u32::MAX as usize {
        return Err(io::Error::other(
            "logs of 4 billion rows or more aren't supported",
        ));
    }
    Ok(())
}

impl LogFile {
    /// Opens a log using the default index cache.
    pub fn open(path: &Path, progress: &AtomicU64) -> io::Result<(Self, OpenStats)> {
        Self::open_with_cache(path, cache::default_dir().as_deref(), progress)
    }

    /// Opens a log using the default index cache, choosing among custom
    /// formats as well as the built-in ones.
    pub fn open_with_formats(
        path: &Path,
        formats: &[Arc<CustomFormat>],
        progress: &AtomicU64,
    ) -> io::Result<(Self, OpenStats)> {
        Self::open_with(path, cache::default_dir().as_deref(), formats, progress)
    }

    pub fn open_with_cache(
        path: &Path,
        cache_dir: Option<&Path>,
        progress: &AtomicU64,
    ) -> io::Result<(Self, OpenStats)> {
        Self::open_with(path, cache_dir, &[], progress)
    }

    pub fn open_with(
        path: &Path,
        cache_dir: Option<&Path>,
        formats: &[Arc<CustomFormat>],
        progress: &AtomicU64,
    ) -> io::Result<(Self, OpenStats)> {
        Self::open_named(path, None, cache_dir, formats, progress)
    }

    /// Opens a temporary copy of a log, such as one unpacked from a zip, as
    /// the log at `shown`: that name picks a custom format, as the log's own
    /// name would, and the log is shown under it. Copies aren't cached.
    pub fn open_copy(
        copy: &Path,
        shown: &Path,
        formats: &[Arc<CustomFormat>],
        progress: &AtomicU64,
    ) -> io::Result<(Self, OpenStats)> {
        let (mut log, stats) = Self::open_named(copy, Some(shown), None, formats, progress)?;
        log.show_as(shown.to_path_buf());
        Ok((log, stats))
    }

    /// Opens a log, choosing a custom format by the name of `named` if
    /// given, or else by its own.
    fn open_named(
        path: &Path,
        named: Option<&Path>,
        cache_dir: Option<&Path>,
        formats: &[Arc<CustomFormat>],
        progress: &AtomicU64,
    ) -> io::Result<(Self, OpenStats)> {
        let started = Instant::now();
        let path = std::path::absolute(path)?;
        let file = File::open(&path)?;
        let metadata = file.metadata()?;
        let len = metadata.len();
        check_size(len)?;
        let modified = metadata.modified()?;
        let whole = if len <= READ_WHOLE_LEN {
            let mut bytes = vec![0u8; len as usize];
            let filled = reader::read_at(&file, 0, &mut bytes)?;
            bytes.truncate(filled);
            Some(bytes)
        } else {
            None
        };
        // A file that shrank since its size was read is indexed as read.
        let len = whole.as_ref().map_or(len, |bytes| bytes.len() as u64);
        let source = whole.as_deref().map_or(Source::File(&file), Source::Bytes);
        let (layout, custom, hint) = detect_layout(source, len, named.unwrap_or(&path), formats)?;
        let context = ParseContext {
            year_hint: YearHint::from_system_time(modified),
            custom,
            hint,
        };
        let use_cache = cache_dir.filter(|_| len >= CACHE_MIN_LEN);
        let cached = use_cache
            .and_then(|dir| cache::load(dir, &path))
            .filter(|entry| entry.layout == layout);

        let (rows, cache_use) = match cached {
            Some(entry) if is_exact_match(&entry.stamp, len, modified) => {
                (entry.rows, CacheUse::Hit)
            }
            Some(mut entry)
                if len > entry.stamp.indexed_len
                    && reader::fingerprint(source, entry.stamp.indexed_len)?
                        == entry.stamp.fingerprint =>
            {
                let (keep, from) = resume_point(&entry.rows, layout.body_offset);
                entry.rows.truncate(keep);
                entry
                    .rows
                    .extend(index::scan(source, len, layout, &context, from, progress)?);
                (entry.rows, CacheUse::Extended)
            }
            _ => (
                index::scan(source, len, layout, &context, layout.body_offset, progress)?,
                CacheUse::Miss,
            ),
        };
        check_rows(rows.rows())?;

        let fingerprint = reader::fingerprint(source, len)?;
        drop(whole);
        if cache_use != CacheUse::Hit {
            if let Some(dir) = use_cache {
                let stamp = CacheStamp {
                    indexed_len: len,
                    modified_nanos: modified_nanos(modified),
                    fingerprint,
                };
                // A failed cache write only costs the next open a rebuild.
                let _ = cache::store(dir, &path, &stamp, &layout, &rows);
            }
        }
        let stats = OpenStats {
            cache: cache_use,
            seconds: started.elapsed().as_secs_f64(),
        };
        Ok((
            Self {
                path,
                file,
                layout,
                context,
                rows,
                indexed_len: len,
                modified,
                fingerprint,
                formats: formats.to_vec(),
            },
            stats,
        ))
    }

    /// The custom format the log is read as, if it's one.
    pub fn custom_format(&self) -> Option<&CustomFormat> {
        self.context.custom.as_deref()
    }

    /// The format's name for people: `SCCM`, `Text`, or a custom format's own.
    pub fn format_name(&self) -> &str {
        match (self.layout.format, self.custom_format()) {
            (Format::Custom, Some(custom)) => custom.name(),
            (Format::Sccm, _) => "SCCM",
            (Format::Event, _) => "Event log",
            (Format::Dump, _) => "Crash dump",
            _ => "Text",
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Shows the log under another path, as for an event log read from a
    /// temporary copy. A refresh looks for the file at the path shown, so
    /// it's only for logs that aren't followed.
    pub fn show_as(&mut self, path: PathBuf) {
        self.path = path;
    }

    pub fn rows(&self) -> usize {
        self.rows.rows()
    }

    pub fn format(&self) -> Format {
        self.layout.format
    }

    pub fn encoding(&self) -> Encoding {
        self.layout.encoding
    }

    /// The bytes of the file covered by the index.
    pub fn indexed_len(&self) -> u64 {
        self.indexed_len
    }

    pub fn index_memory_bytes(&self) -> usize {
        self.rows.memory_bytes()
    }

    pub fn level(&self, row: usize) -> Level {
        self.rows.level(row)
    }

    pub fn stamp_seconds(&self, row: usize) -> Option<u32> {
        self.rows.stamp_seconds(row)
    }

    pub fn offset(&self, row: usize) -> u64 {
        self.rows.offset(row)
    }

    /// A row's byte range, kept within the file so a damaged cache entry can
    /// only produce wrong rows, never an out-of-range read.
    fn range(&self, row: usize) -> (u64, u64) {
        let start = self.rows.offset(row).min(self.indexed_len);
        let end = if row + 1 < self.rows() {
            self.rows.offset(row + 1).min(self.indexed_len)
        } else {
            self.indexed_len
        };
        (start, end.max(start))
    }

    /// Reads rows in order, calling `visit` with each row's number, its raw
    /// bytes, and whether they were cut off at [`MAX_ROW_BYTES`]. Nearby rows
    /// share one read. Use [`Self::text`] to turn raw bytes into UTF-8.
    pub fn read_rows(
        &self,
        rows: Range<usize>,
        buffer: &mut Vec<u8>,
        mut visit: impl FnMut(usize, &[u8], bool),
    ) -> io::Result<()> {
        let rows = rows.start..rows.end.min(self.rows());
        let mut row = rows.start;
        while row < rows.end {
            let (block_start, first_end) = self.range(row);
            if first_end - block_start >= MAX_ROW_BYTES {
                buffer.resize(MAX_ROW_BYTES as usize, 0);
                let filled = reader::read_at(&self.file, block_start, buffer)?;
                visit(
                    row,
                    &buffer[..filled],
                    first_end - block_start > MAX_ROW_BYTES,
                );
                row += 1;
                continue;
            }

            let mut last = row;
            let mut block_end = first_end;
            while last + 1 < rows.end {
                let (_, next_end) = self.range(last + 1);
                let next_len = next_end - self.range(last + 1).0;
                if next_end - block_start > READ_BLOCK || next_len >= MAX_ROW_BYTES {
                    break;
                }
                last += 1;
                block_end = next_end;
            }

            buffer.resize((block_end - block_start) as usize, 0);
            let filled = reader::read_at(&self.file, block_start, buffer)?;
            for current in row..=last {
                let (start, end) = self.range(current);
                let start = ((start - block_start) as usize).min(filled);
                let end = ((end - block_start) as usize).clamp(start, filled);
                visit(current, &buffer[start..end], false);
            }
            row = last + 1;
        }
        Ok(())
    }

    /// Converts a row's raw bytes to UTF-8, using `scratch` only if it must.
    pub fn text<'a>(&self, raw: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
        self.layout.encoding.to_utf8(raw, scratch)
    }

    /// Splits a row's UTF-8 text into fields.
    pub fn fields<'a>(&self, text: &'a [u8]) -> Fields<'a> {
        parse::fields(self.layout.format, text, &self.context)
    }

    /// The offset from UTC a row's time is in, as minutes east of UTC, when
    /// the row or its log says. A W3C log, such as IIS's, writes UTC unless it
    /// says otherwise, and its times are shown in this PC's time zone, so
    /// that zone's offset at the row's time is given.
    pub fn utc_offset(&self, text: &[u8]) -> Option<i32> {
        match self.context.hint {
            Hint::W3c(columns) if columns.utc => parse::w3c_offset(text, columns),
            Hint::W3c(_) => None,
            _ => parse::utc_offset(self.layout.format, text),
        }
    }

    /// Checks the file for changes and updates the index. Only new data is
    /// read. Holding a log open never stops its writer from truncating,
    /// renaming or deleting it.
    ///
    /// While other threads read the log, use [`Self::prepare_refresh`] and
    /// [`Self::apply_refresh`] instead, so the slow part doesn't need
    /// exclusive access.
    pub fn refresh(&mut self, progress: &AtomicU64) -> io::Result<Change> {
        let Some(plan) = self.prepare_refresh(progress)? else {
            return Ok(Change::Unchanged);
        };
        // Nothing can change the log between the two steps here, so the plan
        // is never refused.
        Ok(self.apply_refresh(plan)?.unwrap_or(Change::Unchanged))
    }

    /// Checks the file for changes and does all the reading and scanning a
    /// refresh needs, without changing the log, so other threads can keep
    /// reading it meanwhile. Returns `None` if nothing changed. Pass the plan
    /// to [`Self::apply_refresh`].
    pub fn prepare_refresh(&self, progress: &AtomicU64) -> io::Result<Option<RefreshPlan>> {
        let base = self.snapshot();
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Some(RefreshPlan {
                    base,
                    change: Change::Removed,
                    reopened: None,
                }));
            }
            Err(error) => return Err(error),
        };
        let len = metadata.len();
        let modified = metadata.modified()?;
        if len == self.indexed_len && modified == self.modified {
            return Ok(None);
        }
        check_size(len)?;

        // Reopen by path, because rotation leaves the old handle on the old file.
        let file = File::open(&self.path)?;
        let grew_in_place = len >= self.indexed_len
            && reader::fingerprint(Source::File(&file), self.indexed_len)? == self.fingerprint;
        let (layout, context, rows, change) = if grew_in_place {
            let (keep, from) = resume_point(&self.rows, self.layout.body_offset);
            let added = index::scan(
                Source::File(&file),
                len,
                self.layout,
                &self.context,
                from,
                progress,
            )?;
            let total = keep + added.rows();
            check_rows(total)?;
            // Growing the arrays copies every row, so do it here rather than
            // while the caller holds the log exclusively.
            let rows = if self.rows.has_room_for(total) {
                NewRows::Append { keep, added }
            } else {
                NewRows::Replace(self.rows.copy_with_room(keep, added))
            };
            let change = Change::Appended {
                new_rows: total.saturating_sub(self.rows()),
            };
            (self.layout, self.context.clone(), rows, change)
        } else {
            let source = Source::File(&file);
            let (layout, custom, hint) = detect_layout(source, len, &self.path, &self.formats)?;
            let context = ParseContext {
                year_hint: YearHint::from_system_time(modified),
                custom,
                hint,
            };
            let rows = index::scan(source, len, layout, &context, layout.body_offset, progress)?;
            check_rows(rows.rows())?;
            (layout, context, NewRows::Replace(rows), Change::Reset)
        };
        let fingerprint = reader::fingerprint(Source::File(&file), len)?;
        Ok(Some(RefreshPlan {
            base,
            change,
            reopened: Some(Reopened {
                file,
                len,
                modified,
                fingerprint,
                layout,
                context,
                rows,
            }),
        }))
    }

    /// Puts a prepared refresh in place. This is quick enough to do while
    /// holding the log's write lock: new rows go into room the arrays already
    /// have, and anything larger was built by [`Self::prepare_refresh`] and is
    /// swapped in. Returns `None`, changing nothing, if the log changed after
    /// the plan was prepared. Prepare again in that case.
    pub fn apply_refresh(&mut self, plan: RefreshPlan) -> io::Result<Option<Change>> {
        if plan.base != self.snapshot() {
            return Ok(None);
        }
        if let Some(reopened) = plan.reopened {
            match reopened.rows {
                NewRows::Append { keep, added } => {
                    self.rows.truncate(keep);
                    self.rows.extend(added);
                }
                NewRows::Replace(rows) => {
                    let old = std::mem::replace(&mut self.rows, rows);
                    // Freeing a large index takes about 10 ms per 27 million
                    // rows, so it happens on another thread rather than while
                    // the caller holds the log exclusively.
                    rayon::spawn(move || drop(old));
                }
            }
            self.file = reopened.file;
            self.layout = reopened.layout;
            self.context = reopened.context;
            self.indexed_len = reopened.len;
            self.modified = reopened.modified;
            self.fingerprint = reopened.fingerprint;
        }
        Ok(Some(plan.change))
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            rows: self.rows(),
            indexed_len: self.indexed_len,
            modified: self.modified,
            fingerprint: self.fingerprint,
        }
    }
}

fn is_exact_match(stamp: &CacheStamp, len: u64, modified: SystemTime) -> bool {
    stamp.indexed_len == len && stamp.modified_nanos == modified_nanos(modified)
}

/// Where to resume scanning a log that grew. The last row may still have been
/// growing, so it's scanned again. Returns the rows to keep and the offset to
/// resume from.
fn resume_point(rows: &RowArrays, body_offset: u64) -> (usize, u64) {
    match rows.rows().checked_sub(1) {
        Some(last) => (last, rows.offset(last)),
        None => (0, body_offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;

    const LINE: &[u8] = b"2026-01-01 00:00:00 host app[1]: all fine\n";

    fn large_log() -> Vec<u8> {
        let mut log = Vec::with_capacity(CACHE_MIN_LEN as usize + 64);
        while (log.len() as u64) < CACHE_MIN_LEN {
            log.extend_from_slice(LINE);
        }
        log
    }

    fn open_uncached(path: &Path) -> LogFile {
        LogFile::open_with_cache(path, None, &AtomicU64::new(0))
            .unwrap()
            .0
    }

    fn all_rows(log: &LogFile) -> Vec<Vec<u8>> {
        let mut rows = Vec::new();
        log.read_rows(0..log.rows(), &mut Vec::new(), |_, raw, _| {
            rows.push(raw.to_vec())
        })
        .unwrap();
        rows
    }

    fn append(path: &Path, bytes: &[u8]) {
        let mut file = OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(bytes).unwrap();
    }

    /// Windows only updates a file's modified time so precisely, so tests
    /// that change a file wait long enough for the change to be visible.
    fn let_clock_tick() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    #[test]
    fn opens_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.log");
        fs::write(&path, b"").unwrap();
        assert_eq!(open_uncached(&path).rows(), 0);
    }

    #[test]
    fn reads_utf16_logs_with_correct_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("utf16.log");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(
            "2026-01-01 10:00:00 host app[1]: ERROR: caf\u{e9} failed\nsecond\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        fs::write(&path, bytes).unwrap();
        let log = open_uncached(&path);
        assert_eq!(log.rows(), 2);
        assert_eq!(log.encoding(), Encoding::Utf16Le);
        assert_eq!(log.level(0), Level::Error);
        let rows = all_rows(&log);
        let mut scratch = Vec::new();
        let text = log.text(&rows[0], &mut scratch);
        let fields = log.fields(text);
        assert_eq!(fields.component, b"app");
        assert_eq!(fields.message, "caf\u{e9} failed".as_bytes());
    }

    #[test]
    fn an_installer_logs_first_line_dates_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("MSI1a2b3.LOG");
        fs::write(
            &path,
            "=== Verbose logging started: 11/18/2026  23:59:58  Build type: SHIP UNICODE ===\r\n\
             MSI (c) (50:E0) [23:59:59:500]: Resetting cached policy values\r\n\
             Action ended 0:00:01: InstallFinalize. Return value 3.\r\n\
             MSI (s) (A4:B8) [00:00:02:010]: Product: Foo -- Installation failed.\r\n",
        )
        .unwrap();
        let log = open_uncached(&path);
        let at = |day, hour, minute, second| {
            crate::time::Stamp::from_parts(2026, 11, day, hour, minute, second, 0)
                .unwrap()
                .seconds
        };
        assert_eq!(log.stamp_seconds(1), Some(at(18, 23, 59, 59)));
        // Past midnight is the next day, and actions' hours can be one digit.
        assert_eq!(log.stamp_seconds(2), Some(at(19, 0, 0, 1)));
        assert_eq!(log.level(2), Level::Error);
        assert_eq!(log.stamp_seconds(3), Some(at(19, 0, 0, 2)));
        assert_eq!(log.level(3), Level::Error);
    }

    #[test]
    fn iis_rows_are_utc_and_firewall_rows_local() {
        let dir = tempfile::tempdir().unwrap();
        let offsets = |name: &str, text: &str| {
            let path = dir.path().join(name);
            fs::write(&path, text).unwrap();
            let log = open_uncached(&path);
            let rows = all_rows(&log);
            let mut scratch = Vec::new();
            let last = log.text(&rows[rows.len() - 1], &mut scratch).to_vec();
            (log.level(rows.len() - 1), log.utc_offset(&last))
        };
        assert_eq!(
            offsets(
                "u_ex261118.log",
                "#Software: Microsoft Internet Information Services 10.0\r\n#Fields: date time cs-uri-stem c-ip sc-status\r\n2026-11-18 14:05:09 /SMS_MP/.sms_aut 10.0.0.9 500\r\n",
            ),
            (Level::Error, Some(0))
        );
        assert_eq!(
            offsets(
                "pfirewall.log",
                "#Version: 1.5\r\n#Software: Microsoft Windows Firewall\r\n#Time Format: Local\r\n#Fields: date time action protocol src-ip\r\n2026-11-18 09:30:12 DROP TCP 10.0.0.9\r\n",
            ),
            (Level::Warning, None)
        );
    }

    #[test]
    fn an_event_log_has_a_row_per_event_whatever_its_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("System.log");
        fs::write(
            &path,
            "\u{1E}2026-11-20 09:51:57.123-06:00\tInformation\tService Control Manager\t7036\tSRV01\tThe Print Spooler service entered the running state.\n\
             \u{1E}2026-11-20 09:52:03.000-06:00\tError\tDisk\t7\tSRV01\tThe device has a bad block.\nSecond line.\n\n\
             \u{1E}2026-11-20 09:53:00.500-06:00\tCritical\tKernel-Power\t41\tSRV01\tThe system rebooted.\n",
        )
        .unwrap();
        let log = open_uncached(&path);
        assert_eq!(log.format(), Format::Event);
        assert_eq!(log.format_name(), "Event log");
        assert_eq!(log.rows(), 3);
        let rows = all_rows(&log);
        let mut scratch = Vec::new();
        let second = log.text(&rows[1], &mut scratch).to_vec();
        let fields = log.fields(&second);
        assert_eq!(fields.message, b"The device has a bad block.\nSecond line.");
        assert_eq!(fields.thread, b"7");
        assert_eq!(log.level(1), Level::Error);
        assert_eq!(log.level(2), Level::Critical);
        assert_eq!(log.utc_offset(&second), Some(-360));
    }

    #[test]
    fn reads_utf16_sccm_logs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sccm16.log");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(
            "<![LOG[one]LOG]!><time=\"10:00:00.000+000\" date=\"04-06-2026\" component=\"A\" context=\"\" type=\"3\" thread=\"1\" file=\"\">\r\n<![LOG[two]LOG]!><time=\"10:00:01.000+000\" date=\"04-06-2026\" component=\"B\" context=\"\" type=\"1\" thread=\"1\" file=\"\">\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        fs::write(&path, bytes).unwrap();
        let log = open_uncached(&path);
        assert_eq!(log.format(), Format::Sccm);
        assert_eq!(log.rows(), 2);
        assert_eq!(log.level(0), Level::Error);
    }

    #[test]
    fn utf8_bom_is_not_part_of_the_first_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bom.log");
        fs::write(
            &path,
            b"\xEF\xBB\xBF<![LOG[hello]LOG]!><time=\"1\" type=\"2\">\r\n",
        )
        .unwrap();
        let log = open_uncached(&path);
        assert_eq!(log.format(), Format::Sccm);
        assert_eq!(log.level(0), Level::Warning);
        assert_eq!(log.offset(0), 3);
    }

    const PIPES: &str =
        r"^(?P<time>[^|]+)\|(?P<level>[^|]+)\|(?P<component>[^|]+)\|(?P<message>.*)$";

    fn custom(name: &str, pattern: &str, files: &str) -> Arc<CustomFormat> {
        Arc::new(CustomFormat::new(name, pattern, files, false).unwrap())
    }

    fn open_as(path: &Path, formats: &[Arc<CustomFormat>]) -> LogFile {
        LogFile::open_with(path, None, formats, &AtomicU64::new(0))
            .unwrap()
            .0
    }

    #[test]
    fn a_custom_format_is_chosen_by_name_then_by_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("service.dev.log");
        // Four of the five lines match, which is enough.
        fs::write(
            &path,
            "2026-01-31 10:22:01|ERROR|svc|disk full\n2026-01-31 10:22:02|INFO|svc|all well\n\
             2026-01-31 10:22:03|INFO|svc|still well\n2026-01-31 10:22:04|WARN|svc|slow\nnot a row\n",
        )
        .unwrap();
        let pipes = custom("Pipes", PIPES, "");
        let log = open_as(&path, std::slice::from_ref(&pipes));
        assert_eq!(log.format(), Format::Custom);
        assert_eq!(log.format_name(), "Pipes");
        assert_eq!(log.rows(), 5);
        assert_eq!(log.level(0), Level::Error);
        assert_eq!(log.level(3), Level::Warning);
        assert!(log.stamp_seconds(1).is_some());
        assert_eq!(
            log.stamp_seconds(4),
            None,
            "a line that doesn't match has no time"
        );
        let rows = all_rows(&log);
        let mut scratch = Vec::new();
        let fields = log.fields(log.text(&rows[0], &mut scratch));
        assert_eq!(
            (fields.component, fields.message),
            (&b"svc"[..], &b"disk full"[..])
        );

        // A format meant for the file's name wins, even over a better match.
        let named = custom("Named", r"^(?P<message>.*)$", "*.DEV.log");
        assert_eq!(
            open_as(&path, &[pipes.clone(), named]).format_name(),
            "Named"
        );
        // Without any format, it's plain text, as before.
        assert_eq!(open_uncached(&path).format_name(), "Text");
    }

    #[test]
    fn a_copy_takes_the_format_meant_for_the_log_it_copies() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("zip-1-2.log");
        fs::write(&copy, "2026-01-31 10:22:01|ERROR|svc|disk full\n").unwrap();
        let formats = [
            custom("Pipes", PIPES, ""),
            custom("Named", r"^(?P<message>.*)$", "service*.log"),
        ];
        // By its own name, only its contents choose.
        assert_eq!(open_as(&copy, &formats).format_name(), "Pipes");
        let shown = dir.path().join("Support_1.zip").join("service.log");
        let (log, _) = LogFile::open_copy(&copy, &shown, &formats, &AtomicU64::new(0)).unwrap();
        assert_eq!(log.format_name(), "Named");
        assert_eq!(log.path(), shown);
    }

    #[test]
    fn sccm_logs_stay_sccm_unless_a_format_names_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AppEnforce.log");
        fs::write(
            &path,
            "<![LOG[hello]LOG]!><time=\"10:00:00.000+000\" date=\"04-06-2026\" component=\"A\" context=\"\" type=\"1\" thread=\"1\" file=\"\">\r\n",
        )
        .unwrap();
        let anything = custom("Anything", r"(?P<message>.*)", "");
        assert_eq!(
            open_as(&path, std::slice::from_ref(&anything)).format(),
            Format::Sccm
        );
        let named = custom("Enforce", r"(?P<message>.*)", "appenforce.log");
        assert_eq!(open_as(&path, &[named]).format(), Format::Custom);
    }

    #[test]
    fn a_changed_pattern_never_reuses_a_cached_index() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let path = dir.path().join("large.log");
        fs::write(&path, large_log()).unwrap();
        let open = |formats: &[Arc<CustomFormat>]| {
            LogFile::open_with(&path, Some(&cache_dir), formats, &AtomicU64::new(0))
                .unwrap()
                .1
                .cache
        };
        let first = custom("Lines", r"^(?P<time>\S+ \S+) (?P<message>.*)$", "");
        assert_eq!(open(std::slice::from_ref(&first)), CacheUse::Miss);
        assert_eq!(open(std::slice::from_ref(&first)), CacheUse::Hit);
        let renamed = custom("Renamed", r"^(?P<time>\S+ \S+) (?P<message>.*)$", "");
        assert_eq!(
            open(&[renamed]),
            CacheUse::Hit,
            "the name doesn't change parsing"
        );
        let changed = custom("Lines", r"^(?P<time>\S+ \S+) \S+ (?P<message>.*)$", "");
        assert_eq!(open(&[changed]), CacheUse::Miss);
        assert_eq!(open(&[]), CacheUse::Miss, "nor does plain text reuse it");
    }

    #[test]
    fn second_open_hits_the_cache_and_a_replaced_file_misses_it() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let path = dir.path().join("large.log");
        let log_bytes = large_log();
        fs::write(&path, &log_bytes).unwrap();
        let progress = AtomicU64::new(0);

        let (first, stats) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        assert_eq!(stats.cache, CacheUse::Miss);
        let rows = first.rows();
        drop(first);

        let (second, stats) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        assert_eq!(stats.cache, CacheUse::Hit);
        assert_eq!(second.rows(), rows);
        drop(second);

        let_clock_tick();
        let mut replaced = log_bytes.clone();
        replaced[0] = b'X';
        fs::write(&path, &replaced).unwrap();
        let (third, stats) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        assert_eq!(stats.cache, CacheUse::Miss);
        assert_eq!(third.rows(), rows);
    }

    #[test]
    fn a_grown_log_only_indexes_new_rows() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let path = dir.path().join("large.log");
        fs::write(&path, large_log()).unwrap();
        let progress = AtomicU64::new(0);
        let (first, _) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        let rows = first.rows();
        drop(first);

        let_clock_tick();
        append(&path, b"one more row\nand another\n");
        let (second, stats) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        assert_eq!(stats.cache, CacheUse::Extended);
        assert_eq!(second.rows(), rows + 2);
        let mut last = Vec::new();
        second
            .read_rows(rows + 1..rows + 2, &mut Vec::new(), |_, raw, _| {
                last = raw.to_vec()
            })
            .unwrap();
        assert_eq!(last, b"and another\n");
    }

    #[test]
    fn damaged_cache_entry_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let path = dir.path().join("large.log");
        fs::write(&path, large_log()).unwrap();
        let progress = AtomicU64::new(0);
        let (first, _) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        let rows = first.rows();
        drop(first);

        for entry in fs::read_dir(&cache_dir).unwrap() {
            let entry = entry.unwrap().path();
            let length = fs::metadata(&entry).unwrap().len();
            OpenOptions::new()
                .write(true)
                .open(&entry)
                .unwrap()
                .set_len(length - 1)
                .unwrap();
        }
        let (second, stats) = LogFile::open_with_cache(&path, Some(&cache_dir), &progress).unwrap();
        assert_eq!(stats.cache, CacheUse::Miss);
        assert_eq!(second.rows(), rows);
    }

    #[test]
    fn nearby_rows_and_long_rows_read_correctly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.log");
        let mut bytes = b"short\n".to_vec();
        bytes.extend(vec![b'x'; MAX_ROW_BYTES as usize + 500]);
        bytes.extend_from_slice(b"\nafter\n");
        fs::write(&path, &bytes).unwrap();
        let log = open_uncached(&path);

        let mut seen = Vec::new();
        log.read_rows(0..3, &mut Vec::new(), |row, raw, cut| {
            seen.push((row, raw.len(), cut))
        })
        .unwrap();
        assert_eq!(
            seen,
            vec![
                (0, 6, false),
                (1, MAX_ROW_BYTES as usize, true),
                (2, 6, false)
            ]
        );
    }

    #[test]
    fn reads_clamp_to_the_real_row_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        fs::write(&path, b"one\ntwo\n").unwrap();
        let log = open_uncached(&path);
        let mut count = 0;
        log.read_rows(1..100, &mut Vec::new(), |_, _, _| count += 1)
            .unwrap();
        assert_eq!(count, 1);
        log.read_rows(50..100, &mut Vec::new(), |_, _, _| count += 1)
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn refresh_picks_up_appended_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\ntwo\n").unwrap();
        let mut log = open_uncached(&path);
        let progress = AtomicU64::new(0);
        assert_eq!(log.refresh(&progress).unwrap(), Change::Unchanged);

        let_clock_tick();
        append(&path, b"three error\nfour\n");
        assert_eq!(
            log.refresh(&progress).unwrap(),
            Change::Appended { new_rows: 2 }
        );
        assert_eq!(log.rows(), 4);
        assert_eq!(log.level(2), Level::Error);
        assert_eq!(all_rows(&log)[3], b"four\n");
    }

    #[test]
    fn a_blank_line_joins_the_row_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let entries = [
            "2026-11-20 14:07:40, Info                  CONX   aeinv: TRACE,first",
            "2026-11-20 14:12:30, Error                 CONX   Appraiser: ERROR,second",
            "2026-11-20 14:12:31, Info                  CONX   Appraiser: TRACE,third",
        ];
        // Blank lines between entries, and line feeds before carriage
        // returns, as some setup logs have, read as one row an entry.
        for (name, between) in [("blank.log", "\r\n\r\n"), ("lf-cr.log", "\n\r\n")] {
            let path = dir.path().join(name);
            fs::write(
                &path,
                format!("\r\n{}{between}  \r\n", entries.join(between)),
            )
            .unwrap();
            let log = open_uncached(&path);
            assert_eq!(log.rows(), 3, "{name}");
            assert_eq!(log.level(1), Level::Error, "{name}");
            let rows = all_rows(&log);
            let mut scratch = Vec::new();
            let last = log.text(&rows[2], &mut scratch).to_vec();
            let fields = log.fields(&last);
            assert_eq!(fields.message, b"Appraiser: TRACE,third", "{name}");
            assert!(fields.stamp.is_some(), "{name}");
        }

        // A file of nothing but blank lines has no rows.
        let path = dir.path().join("empty.log");
        fs::write(&path, "\r\n \r\n\r\n").unwrap();
        assert_eq!(open_uncached(&path).rows(), 0);

        // Blank lines written while it's followed join the row before too.
        let path = dir.path().join("live.log");
        fs::write(&path, format!("{}\r\n", entries[0])).unwrap();
        let mut log = open_uncached(&path);
        let_clock_tick();
        append(&path, format!("\r\n{}\r\n\r\n", entries[1]).as_bytes());
        assert_eq!(
            log.refresh(&AtomicU64::new(0)).unwrap(),
            Change::Appended { new_rows: 1 }
        );
        assert_eq!(log.rows(), 2);
        assert_eq!(log.level(1), Level::Error);
    }

    #[test]
    fn refresh_finishes_a_partly_written_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\npart").unwrap();
        let mut log = open_uncached(&path);
        let progress = AtomicU64::new(0);
        assert_eq!(log.rows(), 2);

        let_clock_tick();
        append(&path, b"ial error\n");
        assert_eq!(
            log.refresh(&progress).unwrap(),
            Change::Appended { new_rows: 0 }
        );
        assert_eq!(log.rows(), 2);
        assert_eq!(all_rows(&log)[1], b"partial error\n");
        assert_eq!(log.level(1), Level::Error);
    }

    #[test]
    fn refresh_finishes_a_partly_written_sccm_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        let head = b"<![LOG[one]LOG]!><time=\"1\" type=\"1\">\r\n<![LOG[two";
        fs::write(&path, head).unwrap();
        let mut log = open_uncached(&path);
        assert_eq!(log.format(), Format::Sccm);
        assert_eq!(log.rows(), 2);

        let_clock_tick();
        append(&path, b" more]LOG]!><time=\"2\" type=\"3\">\r\n");
        let progress = AtomicU64::new(0);
        assert_eq!(
            log.refresh(&progress).unwrap(),
            Change::Appended { new_rows: 0 }
        );
        assert_eq!(log.level(1), Level::Error);
    }

    #[test]
    fn refresh_resets_after_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\ntwo\nthree\n").unwrap();
        let mut log = open_uncached(&path);

        let_clock_tick();
        fs::write(&path, b"new\n").unwrap();
        let progress = AtomicU64::new(0);
        assert_eq!(log.refresh(&progress).unwrap(), Change::Reset);
        assert_eq!(all_rows(&log), vec![b"new\n".to_vec()]);
    }

    #[test]
    fn refresh_resets_after_rotation_to_a_larger_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"old one\nold two\n").unwrap();
        let mut log = open_uncached(&path);

        let_clock_tick();
        fs::rename(&path, dir.path().join("live.log.1")).unwrap();
        fs::write(&path, b"brand new contents\nthat are longer\nthan before\n").unwrap();
        let progress = AtomicU64::new(0);
        assert_eq!(log.refresh(&progress).unwrap(), Change::Reset);
        assert_eq!(log.rows(), 3);
        assert_eq!(all_rows(&log)[0], b"brand new contents\n");
    }

    #[test]
    fn refresh_reports_a_removed_file_and_keeps_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\ntwo\n").unwrap();
        let mut log = open_uncached(&path);
        fs::remove_file(&path).unwrap();
        let progress = AtomicU64::new(0);
        assert_eq!(log.refresh(&progress).unwrap(), Change::Removed);
        assert_eq!(all_rows(&log).len(), 2);
    }

    #[test]
    fn preparing_a_refresh_changes_nothing_until_it_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\n").unwrap();
        let mut log = open_uncached(&path);
        let progress = AtomicU64::new(0);
        assert!(log.prepare_refresh(&progress).unwrap().is_none());

        let_clock_tick();
        append(&path, b"two\n");
        let plan = log.prepare_refresh(&progress).unwrap().unwrap();
        assert_eq!(all_rows(&log), vec![b"one\n".to_vec()]);
        assert_eq!(
            log.apply_refresh(plan).unwrap(),
            Some(Change::Appended { new_rows: 1 })
        );
        assert_eq!(all_rows(&log), vec![b"one\n".to_vec(), b"two\n".to_vec()]);
        assert!(log.prepare_refresh(&progress).unwrap().is_none());
    }

    #[test]
    fn a_plan_is_refused_once_the_log_has_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\n").unwrap();
        let mut log = open_uncached(&path);
        let progress = AtomicU64::new(0);

        let_clock_tick();
        append(&path, b"two\n");
        let first = log.prepare_refresh(&progress).unwrap().unwrap();
        let second = log.prepare_refresh(&progress).unwrap().unwrap();
        assert_eq!(
            log.apply_refresh(first).unwrap(),
            Some(Change::Appended { new_rows: 1 })
        );
        assert_eq!(log.apply_refresh(second).unwrap(), None);
        assert_eq!(log.rows(), 2);

        // A reset is refused the same way.
        let_clock_tick();
        fs::write(&path, b"new\n").unwrap();
        let reset = log.prepare_refresh(&progress).unwrap().unwrap();
        let_clock_tick();
        append(&path, b"more\n");
        log.refresh(&progress).unwrap();
        assert_eq!(log.apply_refresh(reset).unwrap(), None);
        assert_eq!(all_rows(&log), vec![b"new\n".to_vec(), b"more\n".to_vec()]);
    }

    /// The GUI prepares on a background thread while the UI keeps reading,
    /// then applies under a brief write lock.
    #[test]
    fn a_plan_prepared_on_another_thread_applies_under_a_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\n").unwrap();
        let log = std::sync::RwLock::new(open_uncached(&path));

        let_clock_tick();
        append(&path, b"two error\n");
        let plan = std::thread::scope(|scope| {
            let preparing = scope.spawn(|| {
                let reader = log.read().unwrap();
                reader.prepare_refresh(&AtomicU64::new(0)).unwrap()
            });
            assert_eq!(all_rows(&log.read().unwrap()).len(), 1);
            preparing.join().unwrap().unwrap()
        });
        let mut writer = log.write().unwrap();
        assert_eq!(
            writer.apply_refresh(plan).unwrap(),
            Some(Change::Appended { new_rows: 1 })
        );
        assert_eq!(writer.level(1), Level::Error);
    }

    /// The arrays from opening a log are exactly full, so the first append
    /// copies them, with room to spare, before the write lock is needed. Later
    /// appends fit in that room.
    #[test]
    fn appends_after_the_first_never_reallocate_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, b"one\ntwo\n").unwrap();
        let mut log = open_uncached(&path);
        let progress = AtomicU64::new(0);

        let_clock_tick();
        append(&path, b"three\n");
        assert_eq!(
            log.refresh(&progress).unwrap(),
            Change::Appended { new_rows: 1 }
        );
        let arrays = (
            log.rows.offsets.as_ptr(),
            log.rows.levels.as_ptr(),
            log.rows.times.as_ptr(),
        );
        for row in 4..20 {
            let_clock_tick();
            append(&path, format!("row {row}\n").as_bytes());
            assert_eq!(
                log.refresh(&progress).unwrap(),
                Change::Appended { new_rows: 1 }
            );
        }
        assert_eq!(
            (
                log.rows.offsets.as_ptr(),
                log.rows.levels.as_ptr(),
                log.rows.times.as_ptr(),
            ),
            arrays
        );
        assert_eq!(log.rows(), 19);
        assert_eq!(all_rows(&log)[18], b"row 19\n");
    }

    /// The reason the engine doesn't memory-map: holding a log open must never
    /// stop the application writing it.
    #[test]
    fn an_open_log_never_blocks_its_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.log");
        fs::write(&path, vec![b'x'; 64 * 1024]).unwrap();
        let log = open_uncached(&path);

        append(&path, b"appended\n");
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(10)
            .unwrap();
        fs::write(&path, b"overwritten\n").unwrap();
        let rotated = dir.path().join("live.log.1");
        fs::rename(&path, &rotated).unwrap();
        fs::remove_file(&rotated).unwrap();
        drop(log);
    }
}
