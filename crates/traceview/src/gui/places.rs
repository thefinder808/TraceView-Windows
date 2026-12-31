//! What the sidebar and start page list besides open tabs: the usual Windows
//! log folders that exist on this machine, their key logs, and the logs in a
//! folder. A folder can be a slow network share, so everything here runs on
//! background threads.

use crate::cli::Passed;
use crate::zipped;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::SystemTime;
use tv_platform::Waker;

/// A folder listing stops here, so a folder of thousands of files stays usable.
pub const MOST_LOGS_PER_FOLDER: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub name: &'static str,
    pub folder: PathBuf,
    /// The logs here most worth opening that exist, filled in by [`PlacesJob`].
    pub key_logs: Vec<PathBuf>,
}

/// Each place's logs most worth opening, for the start page to offer.
const KEY_LOGS: [(&str, &[&str]); 8] = [
    (
        "ConfigMgr client",
        &[
            "AppEnforce.log",
            "AppDiscovery.log",
            "CAS.log",
            "ContentTransferManager.log",
            "DataTransferService.log",
            "LocationServices.log",
            "PolicyAgent.log",
            "execmgr.log",
            "UpdatesDeployment.log",
            "WUAHandler.log",
        ],
    ),
    ("ConfigMgr setup", &["ccmsetup.log"]),
    (
        "Intune",
        &[
            "IntuneManagementExtension.log",
            "AgentExecutor.log",
            "AppWorkload.log",
        ],
    ),
    ("CBS", &["CBS.log"]),
    ("DISM", &["dism.log"]),
    ("Windows setup", &["setupact.log", "setuperr.log"]),
    ("Device setup", &["setupapi.dev.log"]),
    ("Windows Update", &["ReportingEvents.log"]),
];

/// Logs that go together for a kind of problem, for `--logs`
/// and Open computer.
pub const LOG_SETS: [(&str, &[&str]); 6] = [
    (
        "updates",
        &[
            "WUAHandler",
            "UpdatesDeployment",
            "UpdatesHandler",
            "UpdatesStore",
            "ScanAgent",
            "ServiceWindowManager",
            "RebootCoordinator",
            "WindowsUpdate",
            "ReportingEvents",
        ],
    ),
    (
        "apps",
        &[
            "AppDiscovery",
            "AppEnforce",
            "AppIntentEval",
            "CAS",
            "ContentTransferManager",
            "DataTransferService",
        ],
    ),
    (
        "intune",
        &["IntuneManagementExtension", "AgentExecutor", "AppWorkload"],
    ),
    (
        "client",
        &[
            "ClientIDManagerStartup",
            "LocationServices",
            "ClientLocation",
            "CcmExec",
            "CcmMessaging",
        ],
    ),
    ("osd", &["smsts"]),
    ("office", &[CLICK_TO_RUN]),
];

/// What the logs of Click-to-Run, which installs and updates Microsoft 365
/// Apps, are called together, as each is named after its PC and time.
pub const CLICK_TO_RUN: &str = "OfficeClickToRun";

/// Whether a file is named as Click-to-Run names its logs in `%WINDIR%\Temp`:
/// `PC-1842-20261111-1324.log`, with a letter or two after it for more in the
/// same minute, or starting with the name of a Click-to-Run program.
pub fn is_click_to_run(file_name: &str) -> bool {
    let Some(stem) = strip_suffix_ignoring_case(file_name, ".log") else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    if lower.starts_with("officeclicktorun") || lower.starts_with("officec2rclient") {
        return true;
    }
    let trimmed = stem.trim_end_matches(|c: char| c.is_ascii_lowercase());
    let stamp = "-dddddddd-dddd";
    stem.len() - trimmed.len() <= 2
        && trimmed
            .len()
            .checked_sub(stamp.len())
            .filter(|start| *start > 0)
            .and_then(|start| trimmed.get(start..))
            .is_some_and(|end| shaped_like(end, stamp))
}

/// The usual log folders on another PC's system drive, by the names this PC's
/// have in [`known_places`].
pub const PLACES_ON_C: [(&str, &str); 8] = [
    ("ConfigMgr client", r"Windows\CCM\Logs"),
    ("ConfigMgr setup", r"Windows\ccmsetup\Logs"),
    (
        "Intune",
        r"ProgramData\Microsoft\IntuneManagementExtension\Logs",
    ),
    ("CBS", r"Windows\Logs\CBS"),
    ("DISM", r"Windows\Logs\DISM"),
    ("Windows setup", r"Windows\Panther"),
    ("Device setup", r"Windows\INF"),
    ("Windows Update", r"Windows\SoftwareDistribution"),
];

fn place(name: &'static str, folder: PathBuf) -> Place {
    Place {
        name,
        folder,
        key_logs: Vec::new(),
    }
}

/// The key logs of a place that exist. This reads the disk.
fn key_logs_of(place: &Place) -> Vec<PathBuf> {
    KEY_LOGS
        .iter()
        .filter(|(name, _)| *name == place.name)
        .flat_map(|(_, logs)| logs.iter())
        .map(|log| place.folder.join(log))
        .filter(|path| path.is_file())
        .collect()
}

/// A log in a folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
}

fn folder_from(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable).map_or_else(|| PathBuf::from(fallback), PathBuf::from)
}

/// The usual log folders on Windows, whether or not they exist here.
fn known_places() -> Vec<Place> {
    let windows = folder_from("WINDIR", "C:\\Windows");
    let data = folder_from("ProgramData", "C:\\ProgramData");
    vec![
        place("ConfigMgr client", windows.join("CCM").join("Logs")),
        place("ConfigMgr setup", windows.join("ccmsetup").join("Logs")),
        place(
            "Intune",
            data.join("Microsoft")
                .join("IntuneManagementExtension")
                .join("Logs"),
        ),
        place("CBS", windows.join("Logs").join("CBS")),
        place("DISM", windows.join("Logs").join("DISM")),
        place("Windows setup", windows.join("Panther")),
        place("Device setup", windows.join("INF")),
        place("Windows Update", windows.join("SoftwareDistribution")),
    ]
}

/// Logs are text files with these extensions. `.lo_` is a rotated SCCM log.
pub fn is_log(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["log", "lo_", "txt"]
                .iter()
                .any(|log| extension.eq_ignore_ascii_case(log))
        })
}

/// A log's file name from its name as typed, such as `WUAHandler` or
/// `setupapi.dev`: as typed if it ends in a log's extension, or else with
/// `.log` added, so a name with a dot in it isn't taken for one with an
/// extension.
pub fn typed_log_name(name: &str) -> String {
    let name = name.trim();
    let path = Path::new(name);
    let has_one = is_log(path)
        || path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("evtx"));
    if has_one {
        name.to_string()
    } else {
        format!("{name}.log")
    }
}

/// The end of `text` after removing `suffix` in any case, if it ends with it.
fn strip_suffix_ignoring_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let start = text.len().checked_sub(suffix.len())?;
    text.get(start..)
        .filter(|end| end.eq_ignore_ascii_case(suffix))
        .map(|_| &text[..start])
}

/// Whether `text` is digits and separators laid out like `pattern`, where
/// `d` stands for a digit.
fn shaped_like(text: &str, pattern: &str) -> bool {
    text.len() == pattern.len()
        && text.bytes().zip(pattern.bytes()).all(|(byte, wanted)| {
            if wanted == b'd' {
                byte.is_ascii_digit()
            } else {
                byte == wanted
            }
        })
}

/// The name of the current log that a rotated copy was rolled over from, or
/// None for a name that isn't a rotated copy. ConfigMgr and the Intune
/// Management Extension roll `AppEnforce.log` over to `AppEnforce.lo_` or
/// `AppEnforce-20261020-123456.log`, Windows rolls `setupapi.dev.log` over to
/// `setupapi.dev.20261014_095916.log`, and CBS rolls `CBS.log` over to
/// `CbsPersist_20261105172003.log`.
pub fn current_name(file_name: &str) -> Option<String> {
    if let Some(stem) = strip_suffix_ignoring_case(file_name, ".lo_") {
        return Some(format!("{stem}.log"));
    }
    let stem = strip_suffix_ignoring_case(file_name, ".log")?;
    let cbs_stamp = stem
        .get(..11)
        .filter(|start| start.eq_ignore_ascii_case("CbsPersist_"))
        .and(stem.get(11..));
    if cbs_stamp.is_some_and(|stamp| shaped_like(stamp, "dddddddddddddd")) {
        return Some("CBS.log".to_string());
    }
    for stamp in ["-dddddddd-dddddd", ".dddddddd_dddddd"] {
        let Some(start) = stem.len().checked_sub(stamp.len()) else {
            continue;
        };
        if start > 0 && stem.get(start..).is_some_and(|end| shaped_like(end, stamp)) {
            return Some(format!("{}.log", &stem[..start]));
        }
    }
    None
}

/// The logs directly in a folder, newest first.
pub fn logs_in(folder: &Path) -> io::Result<Vec<LogEntry>> {
    logs_in_where(folder, |_| true)
}

/// The logs directly in a folder that `keep` takes, newest first. The newest
/// are kept after `keep` chooses, so the logs it wants are never crowded out.
pub fn logs_in_where(folder: &Path, keep: impl Fn(&Path) -> bool) -> io::Result<Vec<LogEntry>> {
    files_in_where(folder, |path| is_log(path) && keep(path))
}

fn files_in_where(folder: &Path, keep: impl Fn(&Path) -> bool) -> io::Result<Vec<LogEntry>> {
    let mut logs: Vec<LogEntry> = std::fs::read_dir(folder)?
        .filter_map(Result::ok)
        .filter(|entry| keep(&entry.path()))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some(LogEntry {
                path: entry.path(),
                modified: metadata.modified().ok(),
                size: metadata.len(),
            })
        })
        .collect();
    logs.sort_by(|first, second| {
        second
            .modified
            .cmp(&first.modified)
            .then_with(|| first.path.cmp(&second.path))
    });
    logs.truncate(MOST_LOGS_PER_FOLDER);
    Ok(logs)
}

/// Finds which known places exist, in the background.
pub struct PlacesJob(Receiver<Vec<Place>>);

impl PlacesJob {
    pub fn start(waker: &Waker) -> Self {
        let (sender, receiver) = channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let places = known_places()
                .into_iter()
                .filter(|place| place.folder.is_dir())
                .map(|mut place| {
                    place.key_logs = key_logs_of(&place);
                    place
                })
                .collect();
            let _ = sender.send(places);
            waker.wake();
        });
        Self(receiver)
    }

    pub fn poll(&self) -> Option<Vec<Place>> {
        self.0.try_recv().ok()
    }
}

/// What a folder or zip holds.
#[derive(Debug, Default)]
pub struct Listing {
    /// Its logs, and a folder's zips, newest first.
    pub logs: Vec<LogEntry>,
    /// Logs in a zip that can't be unpacked, such as encrypted ones.
    pub unreadable: usize,
}

/// The logs and zips directly in a folder, or the logs anywhere in a zip or
/// in a folder in one.
fn list(folder: &Path) -> io::Result<Listing> {
    let (zip, under) = if zipped::is_zip(folder) && !folder.is_dir() {
        (folder.to_path_buf(), folder)
    } else if let Some(inside) = zipped::inside(folder) {
        (inside.zip, folder)
    } else {
        return Ok(Listing {
            logs: files_in_where(folder, |path| is_log(path) || zipped::is_zip(path))?,
            unreadable: 0,
        });
    };
    let mut passed = Passed::default();
    let mut logs: Vec<LogEntry> = zipped::logs_in(&zip, &mut Vec::new(), &mut passed)?
        .into_iter()
        .map(|log| log.entry)
        .filter(|log| log.path.starts_with(under))
        .collect();
    logs.truncate(MOST_LOGS_PER_FOLDER);
    Ok(Listing {
        logs,
        unreadable: passed.unreadable.len(),
    })
}

/// Lists a folder's or zip's logs in the background.
pub struct FolderJob {
    result: Receiver<io::Result<Listing>>,
}

impl FolderJob {
    pub fn start(folder: PathBuf, waker: &Waker) -> Self {
        let (sender, result) = channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let _ = sender.send(list(&folder));
            waker.wake();
        });
        Self { result }
    }

    pub fn poll(&self) -> Option<io::Result<Listing>> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(io::Error::other("the folder listing stopped")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait<T>(poll: impl Fn() -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(value) = poll() {
                return value;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "never finished");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn click_to_run_logs_are_known_by_their_pc_and_time() {
        for name in [
            "PC1-20261111-1324.log",
            "PC-1842-20261111-1324.LOG",
            "PC1-20261111-1324a.log",
            "OfficeClickToRun.exe_streamserver(20261111132409).log",
            "OfficeC2RClient.log",
        ] {
            assert!(is_click_to_run(name), "{name}");
        }
        for name in [
            "AppEnforce-20261111-132456.log",
            "-20261111-1324.log",
            "PC1-20261111-1324abc.log",
            "PC1-20261111-1324.txt",
            "é-2026111-1324.log",
            "WUAHandler.log",
            ".log",
        ] {
            assert!(!is_click_to_run(name), "{name}");
        }
    }

    #[test]
    fn only_logs_are_listed_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        for (name, age) in [
            ("old.log", 30),
            ("PolicyAgent.LOG", 10),
            ("rotated.lo_", 20),
            ("notes.txt", 5),
            ("driver.inf", 1),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, "x").unwrap();
            let modified = SystemTime::now() - Duration::from_secs(age * 60);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        }
        std::fs::create_dir(dir.path().join("folder.log")).unwrap();
        let job = FolderJob::start(dir.path().to_path_buf(), &Waker::detached());
        let logs = wait(|| job.poll()).unwrap().logs;
        let names: Vec<_> = logs
            .iter()
            .map(|log| log.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["notes.txt", "PolicyAgent.LOG", "rotated.lo_", "old.log"]
        );
        assert_eq!(logs[0].size, 1);
    }

    #[test]
    fn a_missing_folder_is_an_error_not_a_crash() {
        let job = FolderJob::start(PathBuf::from("Z:\\does\\not\\exist"), &Waker::detached());
        assert!(wait(|| job.poll()).is_err());
    }

    #[test]
    fn rotated_copies_name_their_current_log() {
        for (rotated, current) in [
            ("AppEnforce.lo_", "AppEnforce.log"),
            ("StateMessage.LO_", "StateMessage.log"),
            ("AppEnforce-20261020-123456.log", "AppEnforce.log"),
            (
                "IntuneManagementExtension-20261101-080910.log",
                "IntuneManagementExtension.log",
            ),
            ("setupapi.dev.20261014_095916.log", "setupapi.dev.log"),
            ("CbsPersist_20261105172003.log", "CBS.log"),
            ("cbspersist_20261105172003.LOG", "CBS.log"),
        ] {
            assert_eq!(current_name(rotated).as_deref(), Some(current), "{rotated}");
        }
    }

    #[test]
    fn current_logs_and_lookalikes_are_not_rotated_copies() {
        for name in [
            "AppEnforce.log",
            "CBS.log",
            "setupapi.dev.log",
            "notes.txt",
            "-20261020-123456.log",
            "AppEnforce-2026102-123456.log",
            "AppEnforce_20261020_123456.log",
            "CbsPersist_2026.log",
            "Ünïcode-ㅤ.log",
        ] {
            assert_eq!(current_name(name), None, "{name}");
        }
    }

    #[test]
    fn huge_folders_are_capped() {
        let dir = tempfile::tempdir().unwrap();
        for number in 0..(MOST_LOGS_PER_FOLDER + 20) {
            std::fs::write(dir.path().join(format!("{number}.log")), "").unwrap();
        }
        assert_eq!(logs_in(dir.path()).unwrap().len(), MOST_LOGS_PER_FOLDER);
    }

    #[test]
    fn known_places_that_exist_are_found() {
        let job = PlacesJob::start(&Waker::detached());
        let places = wait(|| job.poll());
        // Every Windows install has an INF folder.
        assert!(
            places.iter().any(|place| place.name == "Device setup"),
            "{places:?}"
        );
        assert!(places.iter().all(|place| place.folder.is_dir()));
        assert!(places
            .iter()
            .flat_map(|place| &place.key_logs)
            .all(|log| log.is_file()));
    }

    #[test]
    fn every_place_has_key_logs_named() {
        for place in known_places() {
            assert!(
                KEY_LOGS.iter().any(|(name, _)| *name == place.name),
                "{}",
                place.name
            );
        }
    }
}
