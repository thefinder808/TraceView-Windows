//! Zips of logs, such as the client logs ConfigMgr collects as
//! `Support_<guid>.zip`, for the command line and the window. A zip is read like a folder with all its
//! subfolders: its `.log`, `.lo_` and `.txt` files. Each one read is unpacked
//! to a temporary file, as an event log is, opened, and deleted at once, so
//! Windows removes it when it's closed. Nothing is written beside the zip.
//! A command keeps every log it reads open until it's done, so what they
//! unpack to is limited in all, not just for each, or zips made to unpack
//! to many large logs could fill the disk while it runs. The window opens
//! logs one at a time, as they're chosen, with [`Reader`].

use crate::cli::Passed;
use crate::gui::places::{self, LogEntry};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tv_engine::zips::{self, Entry, Zip};
use tv_engine::{CustomFormat, LogFile, OpenStats};

/// Seconds from 1970 to 2000, where the engine's times count from.
const SINCE_2000: i64 = 946_684_800;
/// Logs in one zip whose problems are noted one by one.
const MOST_NOTED: usize = 5;
/// The most the logs opened from zips by one command unpack to in all, or
/// by each machine with `summarize --machines`: four of the largest logs.
const MOST_UNPACKED: u64 = 4 * zips::MAX_UNPACKED;

/// Whether a path names a zip.
pub fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
}

/// The zip a log's path leads into, going by its name alone, as in
/// `C:\Logs\PC1.zip` for `C:\Logs\PC1.zip\CCM\Logs\CAS.log`. None for the zip
/// itself.
pub fn zip_named_in(path: &Path) -> Option<&Path> {
    path.ancestors().skip(1).filter(|path| is_zip(path)).last()
}

/// Somewhere inside a zip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside {
    pub zip: PathBuf,
    /// The path in the zip, as [`Entry::name`] has it.
    pub name: String,
}

/// The place in a zip a path names, if part of it is a zip. This asks the
/// disk, as a folder can be named like a zip.
pub fn inside(path: &Path) -> Option<Inside> {
    let zip = path
        .ancestors()
        .skip(1)
        .find(|path| is_zip(path) && path.is_file())?;
    let name = path.strip_prefix(zip).ok()?;
    let parts: Vec<_> = name
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    Some(Inside {
        zip: zip.to_path_buf(),
        name: parts.join("\\"),
    })
}

/// The zips directly in a folder, by name.
pub fn zips_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| is_zip(path))
        .collect();
    found.sort();
    found
}

/// A log in a zip.
pub struct ZipLog {
    /// The log as it's listed: its path is the zip's, then its path in the
    /// zip, as in `C:\Logs\Support_1.zip\CCM\Logs\UpdatesHandler.log`.
    pub entry: LogEntry,
    /// Its path in the zip.
    pub name: String,
    /// Its place among the zip's entries.
    pub index: usize,
}

/// The logs in a zip, newest first. Logs that can't be unpacked, such as
/// encrypted ones, are left out with a note. `others` takes what was passed by.
pub fn logs_in(
    zip: &Path,
    notes: &mut Vec<String>,
    others: &mut Passed,
) -> io::Result<Vec<ZipLog>> {
    let mut archive = Zip::open(BufReader::new(File::open(zip)?))?;
    let mut logs = Vec::new();
    let mut passed = Vec::new();
    for entry in archive.entries() {
        if !places::is_log(Path::new(&entry.name)) {
            others.other(Path::new(&entry.name));
            continue;
        }
        if let Some(reason) = entry.unreadable {
            passed.push(format!("{} wasn't read, as {reason}", entry.name));
            others.unreadable.push(entry.name);
            continue;
        }
        logs.push(ZipLog {
            entry: LogEntry {
                path: zip.join(&entry.name),
                modified: entry.modified.map(system_time),
                size: entry.size,
            },
            name: entry.name,
            index: entry.index,
        });
    }
    for note in passed.iter().take(MOST_NOTED) {
        notes.push(format!("In {}, {note}", zip.display()));
    }
    if passed.len() > MOST_NOTED {
        notes.push(format!(
            "In {}, {} more logs weren't read",
            zip.display(),
            passed.len() - MOST_NOTED
        ));
    }
    logs.sort_by(|first, second| {
        second
            .entry
            .modified
            .cmp(&first.entry.modified)
            .then_with(|| first.name.cmp(&second.name))
    });
    Ok(logs)
}

/// A time a zip keeps, which is local, as a moment.
fn system_time(local: tv_engine::time::Stamp) -> SystemTime {
    let local = i64::from(local.seconds) + SINCE_2000;
    let utc = local - i64::from(tv_platform::time_zone::offset_at(local)) * 60;
    UNIX_EPOCH + Duration::from_secs(u64::try_from(utc).unwrap_or(0))
}

/// The zips being read, each opened once however many of its logs are read.
pub struct Archives {
    open: HashMap<PathBuf, Zip<BufReader<File>>>,
    /// What the logs opened so far unpacked to, as their copies are kept
    /// until the logs are closed.
    unpacked: u64,
    /// The most they may unpack to in all.
    limit: u64,
}

impl Default for Archives {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            unpacked: 0,
            limit: MOST_UNPACKED,
        }
    }
}

/// A temporary copy, deleted when dropped. Deleting it while its log is
/// open leaves Windows to remove it once the log is closed.
struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Opens a log in a zip through a temporary copy, which is deleted at once,
/// and shows it as `shown`. Also gives the size it unpacked to. Only one that
/// unpacks to more than `most` is a `FileTooLarge` error.
fn open_entry(
    archive: &mut Zip<BufReader<File>>,
    index: usize,
    modified: Option<SystemTime>,
    shown: &Path,
    formats: &[Arc<CustomFormat>],
    most: u64,
) -> io::Result<((LogFile, OpenStats), u64)> {
    let failed = |what: &str, error: &io::Error| io::Error::other(format!("{what}: {error}"));
    let (path, file) =
        crate::events::new_file("zip").map_err(|error| failed("couldn't make its copy", &error))?;
    let copy = Copy(path);
    let mut out = BufWriter::new(file);
    let size = archive.unpack(index, &mut out, most)?;
    let file = out
        .into_inner()
        .map_err(|error| failed("couldn't write its copy", error.error()))?;
    // Its time in the zip, so a log whose rows leave out the year reads
    // them as of then, not as of now.
    if let Some(modified) = modified {
        let _ = file.set_modified(modified);
    }
    drop(file);
    // Opened as the log it copies, so a custom format meant for that
    // log's name is used.
    let opened = LogFile::open_copy(&copy.0, shown, formats, &AtomicU64::new(0))
        .map_err(|error| failed("couldn't open its copy", &error))?;
    Ok((opened, size))
}

/// A zip kept open between logs, with its list of files.
struct OpenZip {
    path: PathBuf,
    archive: Zip<BufReader<File>>,
    entries: Vec<Entry>,
}

/// Opens logs in zips for the window, by path. It keeps the last zip open, so
/// counting errors in a zip's logs reads its list of files once.
#[derive(Default)]
pub struct Reader(Option<OpenZip>);

impl Reader {
    /// Opens a log in a zip, shown as `shown`, if it unpacks to no more than
    /// `most`.
    pub fn open(
        &mut self,
        inside: &Inside,
        shown: &Path,
        formats: &[Arc<CustomFormat>],
        most: u64,
    ) -> io::Result<(LogFile, OpenStats)> {
        if self.0.as_ref().is_none_or(|open| open.path != inside.zip) {
            let mut archive = Zip::open(BufReader::new(File::open(&inside.zip)?))?;
            self.0 = Some(OpenZip {
                path: inside.zip.clone(),
                entries: archive.entries(),
                archive,
            });
        }
        let Some(open) = &mut self.0 else {
            return Err(io::Error::other("the zip couldn't be read"));
        };
        let entry = open
            .entries
            .iter()
            .find(|entry| entry.name == inside.name)
            .ok_or_else(|| {
                let zip = inside.zip.display();
                io::Error::new(io::ErrorKind::NotFound, format!("it isn't in {zip}"))
            })?;
        if let Some(reason) = entry.unreadable {
            return Err(io::Error::other(reason));
        }
        let modified = entry.modified.map(system_time);
        let (opened, _) = open_entry(
            &mut open.archive,
            entry.index,
            modified,
            shown,
            formats,
            most.min(zips::MAX_UNPACKED),
        )?;
        Ok(opened)
    }
}

impl Archives {
    /// Opens a log in a zip, shown as `shown`.
    pub fn open_log(
        &mut self,
        zip: &Path,
        log: usize,
        modified: Option<SystemTime>,
        shown: &Path,
        formats: &[Arc<CustomFormat>],
    ) -> Result<(LogFile, OpenStats), String> {
        let full = format!(
            "the logs unpacked from zips would pass {}, the most read at once",
            zips::size_text(self.limit)
        );
        let room = self.limit.saturating_sub(self.unpacked);
        if room == 0 {
            return Err(full);
        }
        let most = room.min(zips::MAX_UNPACKED);
        let archive = match self.open.entry(zip.to_path_buf()) {
            std::collections::hash_map::Entry::Occupied(open) => open.into_mut(),
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let file = File::open(zip).map_err(|error| error.to_string())?;
                vacant.insert(Zip::open(BufReader::new(file)).map_err(|error| error.to_string())?)
            }
        };
        let (opened, size) =
            open_entry(archive, log, modified, shown, formats, most).map_err(|error| {
                if error.kind() == io::ErrorKind::FileTooLarge && most < zips::MAX_UNPACKED {
                    full
                } else {
                    error.to_string()
                }
            })?;
        self.unpacked += size;
        Ok(opened)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    /// A zip of these files, in a folder.
    pub(crate) fn write_zip(folder: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (file, text) in files {
            writer.start_file(*file, options).unwrap();
            writer.write_all(text.as_bytes()).unwrap();
        }
        let path = folder.join(name);
        fs::write(&path, writer.finish().unwrap().into_inner()).unwrap();
        path
    }

    #[test]
    fn a_zips_logs_are_listed_in_all_its_folders() {
        let dir = tempfile::tempdir().unwrap();
        let zip = write_zip(
            dir.path(),
            "Support_1.zip",
            &[
                ("CCM/Logs/UpdatesHandler.log", "one\n"),
                ("CCM/Logs/UpdatesHandler-20261130-101500.log", "two\n"),
                ("readme.md", "not a log\n"),
                ("setupact.txt", "three\n"),
            ],
        );
        let mut notes = Vec::new();
        let logs = logs_in(&zip, &mut notes, &mut Passed::default()).unwrap();
        let mut names: Vec<&str> = logs.iter().map(|log| log.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                r"CCM\Logs\UpdatesHandler-20261130-101500.log",
                r"CCM\Logs\UpdatesHandler.log",
                "setupact.txt"
            ]
        );
        let handler = logs
            .iter()
            .find(|log| log.name.ends_with("Handler.log"))
            .unwrap();
        assert_eq!(handler.entry.path, zip.join(r"CCM\Logs\UpdatesHandler.log"));
        assert!(notes.is_empty());
    }

    #[test]
    fn a_log_in_a_zip_opens_as_its_path_in_the_zip_and_leaves_no_copy() {
        let _held = crate::events::COPIES.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let zip = write_zip(
            dir.path(),
            "logs.zip",
            &[(
                "a/b.log",
                "2026-11-30 10:00:00 error one\n2026-11-30 10:00:01 two\n",
            )],
        );
        let logs = logs_in(&zip, &mut Vec::new(), &mut Passed::default()).unwrap();
        let mut archives = Archives::default();
        let shown = &logs[0].entry.path;
        let before = copies();
        let (log, _) = archives
            .open_log(&zip, logs[0].index, logs[0].entry.modified, shown, &[])
            .unwrap();
        assert_eq!(log.path(), shown);
        assert_eq!(log.rows(), 2);
        drop(log);
        assert_eq!(copies(), before);
    }

    /// The temporary copies of logs in zips there are now.
    fn copies() -> usize {
        fs::read_dir(std::env::temp_dir().join("TraceView"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("zip-"))
                    .count()
            })
            .unwrap_or(0)
    }

    #[test]
    fn logs_open_from_zips_unpack_to_no_more_than_the_limit_in_all() {
        let _held = crate::events::COPIES.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // Of 6, 7 and 2 bytes.
        let zip = write_zip(
            dir.path(),
            "logs.zip",
            &[
                ("a.log", "first\n"),
                ("b.log", "second\n"),
                ("c.log", "3\n"),
            ],
        );
        let logs = logs_in(&zip, &mut Vec::new(), &mut Passed::default()).unwrap();
        let log = |name: &str| logs.iter().find(|log| log.name == name).unwrap();
        let mut archives = Archives {
            limit: 8,
            ..Archives::default()
        };
        let mut open = |log: &ZipLog| {
            archives.open_log(&zip, log.index, log.entry.modified, &log.entry.path, &[])
        };
        let full = "the logs unpacked from zips would pass 8 bytes, the most read at once";
        let before = copies();
        let first = open(log("a.log")).unwrap();
        let with_first = copies();
        // 2 bytes are left, too few for this log but enough for the next,
        // and the copy it was unpacked to is gone.
        assert_eq!(open(log("b.log")).err().as_deref(), Some(full));
        assert_eq!(copies(), with_first);
        let third = open(log("c.log")).unwrap();
        assert_eq!(third.0.rows(), 1);
        // None are left.
        assert_eq!(open(log("c.log")).err().as_deref(), Some(full));
        drop((first, third));
        assert_eq!(copies(), before);
    }

    #[test]
    fn a_path_into_a_zip_names_the_zip_and_the_log_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let zip = write_zip(dir.path(), "PC1.ZIP", &[("CCM/Logs/CAS.log", "one\n")]);
        let log = zip.join(r"CCM\Logs\CAS.log");
        assert_eq!(zip_named_in(&log), Some(zip.as_path()));
        assert_eq!(zip_named_in(&zip), None);
        let found = inside(&log).unwrap();
        assert_eq!(found.zip, zip);
        assert_eq!(found.name, r"CCM\Logs\CAS.log");
        assert_eq!(inside(&zip), None);
        // A folder named like a zip is a folder.
        let folder = dir.path().join("old.zip");
        fs::create_dir(&folder).unwrap();
        assert_eq!(inside(&folder.join("a.log")), None);
    }

    #[test]
    fn the_window_opens_a_log_by_its_path_and_leaves_no_copy() {
        let _held = crate::events::COPIES.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let zip = write_zip(
            dir.path(),
            "PC1.zip",
            &[("a/b.log", "one\ntwo\n"), ("c.log", "three\n")],
        );
        let before = copies();
        let mut reader = Reader::default();
        let mut open = |name: &str, most: u64| {
            let shown = zip.join(name);
            reader.open(&inside(&shown).unwrap(), &shown, &[], most)
        };
        let (log, _) = open(r"a\b.log", 100).unwrap();
        assert_eq!((log.rows(), log.path()), (2, &*zip.join(r"a\b.log")));
        assert_eq!(open("c.log", 100).unwrap().0.rows(), 1);
        let large = open(r"a\b.log", 3).err().unwrap();
        assert_eq!(large.kind(), io::ErrorKind::FileTooLarge);
        let gone = open("d.log", 100).err().unwrap();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
        drop(log);
        assert_eq!(copies(), before);
    }

    #[test]
    fn a_zip_that_isnt_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.zip");
        fs::write(&path, "not a zip").unwrap();
        assert!(logs_in(&path, &mut Vec::new(), &mut Passed::default()).is_err());
    }
}
