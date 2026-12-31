//! Opening another PC's logs by its name, over its `c$` share: what to offer
//! for a name as it's typed, and finding a set of logs there. Windows signs in
//! to the share as whoever is running TraceView, as Explorer would, so no
//! password is asked for or kept.
//!
//! A PC that's off can take most of a minute to say so, so everything that
//! reaches for one runs on another thread.

use super::places::{self, LOG_SETS};
use super::tab::machine;
use crate::zipped;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use tv_platform::Waker;

/// The longest name DNS allows.
const LONGEST_NAME: usize = 253;

/// A computer's name from what's typed, such as `PC-1842`, `pc1.contoso.com`
/// or `\\PC-1842`, and none for text that can't be one.
pub fn name_in(text: &str) -> Option<&str> {
    let text = text.trim();
    let name = text.strip_prefix(r"\\").unwrap_or(text);
    let name = name.strip_suffix('\\').unwrap_or(name);
    let allowed = |character: char| character.is_alphanumeric() || "-_.".contains(character);
    (!name.is_empty()
        && name.len() <= LONGEST_NAME
        && name.chars().all(allowed)
        && name.starts_with(char::is_alphanumeric))
    .then_some(name)
}

/// The computer a path typed or pasted is on, for one that names a share, such
/// as `\\PC-1842\c$\Windows\CCM\Logs`.
pub fn share_path(text: &str) -> Option<(String, PathBuf)> {
    let text = text.trim().trim_matches('"');
    let rest = text.strip_prefix(r"\\")?;
    let (name, share) = rest.split_once('\\')?;
    let name = name_in(name)?;
    (!share.is_empty()).then(|| (name.to_string(), PathBuf::from(text)))
}

fn system_drive(name: &str) -> PathBuf {
    PathBuf::from(format!(r"\\{name}\c$\"))
}

/// What can be opened on a computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// A folder, to list its logs.
    Folder(PathBuf),
    /// A set of logs, by its place in [`LOG_SETS`], each in a tab.
    Set(usize),
}

/// What to offer for a computer, each with a label and what it opens. The
/// client's logs come first, so Enter opens them.
pub fn offers(name: &str) -> Vec<(String, String, Offer)> {
    let drive = system_drive(name);
    let mut offers: Vec<_> = places::PLACES_ON_C
        .iter()
        .map(|(place, folder)| {
            let folder = drive.join(folder);
            let detail = folder.display().to_string();
            (format!("{place} folder"), detail, Offer::Folder(folder))
        })
        .collect();
    let sets = LOG_SETS.iter().enumerate().map(|(index, (set, logs))| {
        let detail = if *set == "office" {
            format!("the newest {MOST_UPDATE_LOGS} Microsoft 365 Apps update logs, each in a tab")
        } else {
            format!("{}, each in a tab", logs.join(", "))
        };
        (format!("{set} logs"), detail, Offer::Set(index))
    });
    offers.splice(1..1, sets);
    offers
}

/// Click-to-Run writes a log for each run, so only the newest are opened.
const MOST_UPDATE_LOGS: usize = 5;

/// Where a set's logs can be on the system drive, the likeliest first.
fn set_folders(set: &str) -> &'static [&'static str] {
    match set {
        "intune" => &[r"ProgramData\Microsoft\IntuneManagementExtension\Logs"],
        "updates" => &[r"Windows\CCM\Logs", r"Windows\SoftwareDistribution"],
        "office" => &[r"Windows\Temp"],
        "osd" => &[
            r"_SMSTaskSequence\Logs\Smstslog",
            r"Windows\CCM\Logs\SMSTSLog",
            r"Windows\CCM\Logs",
        ],
        _ => &[r"Windows\CCM\Logs"],
    }
}

/// The logs of a set found on a drive, in the set's order, and the names of
/// those that aren't there.
fn find_set(drive: &Path, set: usize) -> io::Result<(Vec<PathBuf>, Vec<&'static str>)> {
    let (set, logs) = LOG_SETS[set];
    // Asked first, so a computer that can't be reached is waited for once, and
    // says why.
    std::fs::metadata(drive)?;
    if set == "office" {
        // Named after the PC and time, so they're found by listing. Scheduled
        // updates write to Windows' own folder, and ones a person starts to
        // theirs. Folders that can't be listed only matter if none can.
        let mut folders: Vec<PathBuf> = set_folders(set).iter().map(|at| drive.join(at)).collect();
        if let Ok(people) = std::fs::read_dir(drive.join("Users")) {
            folders.extend(
                people
                    .filter_map(Result::ok)
                    .map(|person| person.path().join(r"AppData\Local\Temp")),
            );
        }
        let mut logs = Vec::new();
        let mut failed = None;
        for folder in &folders {
            match places::logs_in_where(folder, |path| {
                path.file_name()
                    .is_some_and(|name| places::is_click_to_run(&name.to_string_lossy()))
            }) {
                Ok(found) => logs.extend(found),
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        if let (true, Some(error)) = (logs.is_empty(), failed) {
            if error.kind() == io::ErrorKind::PermissionDenied {
                return Err(error);
            }
        }
        logs.sort_by_key(|log| std::cmp::Reverse(log.modified));
        let newest = logs.into_iter().take(MOST_UPDATE_LOGS);
        return Ok((newest.map(|log| log.path).collect(), Vec::new()));
    }
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for log in logs {
        let path = set_folders(set)
            .iter()
            .map(|folder| drive.join(folder).join(format!("{log}.log")))
            .find(|path| path.is_file());
        match path {
            Some(path) => found.push(path),
            None => missing.push(*log),
        }
    }
    Ok((found, missing))
}

/// What reaching for a computer found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reached {
    /// What to open, and whether each is a folder or zip.
    pub paths: Vec<(PathBuf, bool)>,
    /// What to say, if anything.
    pub notice: Option<String>,
}

/// Reaches for paths or logs that may be on another PC, in the background.
pub struct Reaching {
    /// What it's reaching for, for the status bar.
    pub what: String,
    /// The tab to show the first log beside, if that was asked for.
    pub beside: Option<usize>,
    /// Whether it's for a set of logs, which another choice replaces.
    pub is_set: bool,
    result: Receiver<Reached>,
}

impl Reaching {
    fn start(
        what: String,
        beside: Option<usize>,
        is_set: bool,
        waker: &Waker,
        reach: impl FnOnce() -> Reached + Send + 'static,
    ) -> Self {
        let (sender, result) = channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let _ = sender.send(reach());
            waker.wake();
        });
        Self {
            what,
            beside,
            is_set,
            result,
        }
    }

    /// Finds which paths are folders, or zips, which are listed as folders are.
    pub fn paths(paths: Vec<PathBuf>, beside: Option<usize>, waker: &Waker) -> Self {
        let what = paths
            .iter()
            .find_map(|path| machine(path))
            .unwrap_or_default();
        Self::start(what, beside, false, waker, move || Reached {
            paths: paths
                .into_iter()
                .map(|path| {
                    let is_folder = zipped::is_zip(&path) || path.is_dir();
                    (path, is_folder)
                })
                .collect(),
            notice: None,
        })
    }

    /// Finds a computer's logs of one set.
    pub fn set(name: &str, set: usize, waker: &Waker) -> Self {
        let owned = name.to_string();
        Self::start(name.to_string(), None, true, waker, move || {
            reach_set(&owned, &system_drive(&owned), set)
        })
    }

    /// What was found, once it's known.
    pub fn poll(&self) -> Option<Reached> {
        match self.result.try_recv() {
            Ok(reached) => Some(reached),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Reached::default()),
        }
    }
}

fn reach_set(name: &str, drive: &Path, set: usize) -> Reached {
    let label = LOG_SETS[set].0;
    match find_set(drive, set) {
        Err(error) => Reached {
            paths: Vec::new(),
            notice: Some(format!("Couldn't open {}: {error}", drive.display())),
        },
        Ok((found, missing)) => {
            let notice = if found.is_empty() {
                Some(format!("{name} has none of the {label} logs"))
            } else if missing.is_empty() {
                None
            } else {
                Some(format!("Not on {name}: {}", missing.join(", ")))
            };
            Reached {
                paths: found.into_iter().map(|path| (path, false)).collect(),
                notice,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_named(name: &str) -> usize {
        LOG_SETS.iter().position(|(set, _)| *set == name).unwrap()
    }

    #[test]
    fn names_are_read_however_they_are_typed() {
        for (typed, name) in [
            ("PC-1842", "PC-1842"),
            (" pc1.contoso.com ", "pc1.contoso.com"),
            (r"\\PC_1", "PC_1"),
            (r"\\PC1\", "PC1"),
            ("10.0.0.7", "10.0.0.7"),
        ] {
            assert_eq!(name_in(typed), Some(name), "{typed}");
        }
        for typed in ["", r"\\", "..", "PC 1", r"PC1\c$", "a/b", "C:", "pc?"] {
            assert_eq!(name_in(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_pasted_share_names_its_computer() {
        let path = r"\\PC1\c$\Windows\CCM\Logs";
        let wanted = Some(("PC1".to_string(), PathBuf::from(path)));
        assert_eq!(share_path(path), wanted);
        assert_eq!(share_path(&format!("\"{path}\"")), wanted, "as copied");
        for text in ["PC1", r"\\PC1", r"\\PC1\", r"C:\Logs", r"\\?\C:\Logs"] {
            assert_eq!(share_path(text), None, "{text}");
        }
    }

    #[test]
    fn the_clients_folder_is_offered_first_then_the_sets() {
        let offers = offers("PC1");
        assert_eq!(
            offers[0].2,
            Offer::Folder(PathBuf::from(r"\\PC1\c$\Windows\CCM\Logs"))
        );
        assert_eq!(offers[1].0, "updates logs");
        assert_eq!(offers[1].2, Offer::Set(0));
        assert_eq!(offers.len(), places::PLACES_ON_C.len() + LOG_SETS.len());
    }

    #[test]
    fn a_set_opens_what_is_there_and_says_what_is_not() {
        let drive = tempfile::tempdir().unwrap();
        let ccm = drive.path().join(r"Windows\CCM\Logs");
        let store = drive.path().join(r"Windows\SoftwareDistribution");
        std::fs::create_dir_all(&ccm).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(ccm.join("UpdatesHandler.log"), "x").unwrap();
        std::fs::write(ccm.join("WUAHandler.log"), "x").unwrap();
        std::fs::write(store.join("ReportingEvents.log"), "x").unwrap();
        let reached = reach_set("PC1", drive.path(), set_named("updates"));
        assert_eq!(
            reached.paths,
            [
                (ccm.join("WUAHandler.log"), false),
                (ccm.join("UpdatesHandler.log"), false),
                (store.join("ReportingEvents.log"), false),
            ]
        );
        let notice = reached.notice.unwrap();
        assert!(notice.starts_with("Not on PC1: UpdatesDeployment, "));
        let temp = drive.path().join(r"Windows\Temp");
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(temp.join("MpSigStub.log"), "x").unwrap();
        for minute in 10..17 {
            std::fs::write(temp.join(format!("PC1-20261111-13{minute}.log")), "x").unwrap();
        }
        let office = reach_set("PC1", drive.path(), set_named("office"));
        assert_eq!(office.paths.len(), MOST_UPDATE_LOGS);
        assert!(office.paths.iter().all(|(path, _)| path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("PC1-")));
        assert_eq!(office.notice, None);
        // One an update started by a person wrote, newest of all.
        let own = drive.path().join(r"Users\someone\AppData\Local\Temp");
        std::fs::create_dir_all(&own).unwrap();
        let log = own.join("PC1-20261112-0900.log");
        std::fs::write(&log, "x").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&log)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let office = reach_set("PC1", drive.path(), set_named("office"));
        assert_eq!(office.paths[0].0, log);
        assert_eq!(office.paths.len(), MOST_UPDATE_LOGS);
        let none = reach_set("PC1", drive.path(), set_named("osd"));
        assert_eq!(none.paths, []);
        assert_eq!(none.notice.unwrap(), "PC1 has none of the osd logs");
    }

    #[test]
    fn a_computer_that_cannot_be_reached_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let reached = reach_set("PC1", &dir.path().join("gone"), 0);
        assert_eq!(reached.paths, []);
        assert!(reached.notice.unwrap().starts_with("Couldn't open "));
    }
}
