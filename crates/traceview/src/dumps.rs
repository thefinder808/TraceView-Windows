//! Crash dumps. A `.dmp` file is read by the engine's `dumps` module and
//! written to a temporary text file as a crash summary, one row per fact in
//! the form the engine reads as `Format::Dump`, which is then opened like
//! any log, as event logs are. So filters, find, merging, summaries and the
//! command line all work on dumps too.
//!
//! The rows say what crashed and where, which process and PC it was, and
//! which modules were loaded. They never hold the program's memory, which
//! the engine never reads. The copy is temporary, as an event log's is: the
//! command line deletes it as soon as it's open, and the viewer when its tab
//! closes.

use crate::events::{self, Converted};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::time::{SystemTime, UNIX_EPOCH};
use tv_engine::dumps::{Dump, Module, MAX_MODULES};
use tv_engine::parse::DUMP_START;
use tv_engine::{LogFile, OpenStats};

/// Whether a path is a crash dump, by its extension.
pub fn is_dump(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("dmp"))
}

/// Reads a dump and writes its summary to a new temporary copy.
pub fn convert(path: &Path) -> Result<Converted, String> {
    // Opened as logs are, letting others write, rename and delete it, as
    // Windows may still be writing it.
    let file = File::open(path).map_err(|error| error.to_string())?;
    let modified = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok();
    let dump = Dump::read(file).map_err(|error| error.to_string())?;
    let rows = rows(
        &dump,
        unix_seconds(modified.unwrap_or_else(SystemTime::now)),
    );
    let (copy, file) =
        events::new_file("dump").map_err(|error| format!("couldn't make its copy: {error}"))?;
    let converted = Converted {
        path: copy,
        last_record: 0,
        events: rows.len(),
    };
    let mut out = BufWriter::new(file);
    rows.iter()
        .try_for_each(|row| out.write_all(row.as_bytes()))
        .and_then(|()| out.flush())
        .map_err(|error| format!("couldn't write its copy: {error}"))?;
    Ok(converted)
}

/// Opens a dump as a log, for the command line, shown under its own path.
/// Its copy is deleted at once, which Windows finishes when the log is
/// closed, as the engine lets files it has open be deleted.
pub fn open(path: &Path) -> Result<(LogFile, OpenStats), String> {
    let converted = convert(path)?;
    let (mut log, stats) = LogFile::open_with(&converted.path, None, &[], &AtomicU64::new(0))
        .map_err(|error| format!("couldn't open its copy: {error}"))?;
    drop(converted);
    log.show_as(path.to_path_buf());
    Ok((log, stats))
}

fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
}

/// The summary's rows, each ending in a line break: each module, any part of
/// the dump that couldn't be read, the process, the PC, then what crashed.
/// A log opens at its end, so the crash comes last, where it's seen first.
/// A dump is one moment, so every row takes the time it was written, or
/// `fallback`, the file's own time, if it doesn't say. A row at the time
/// the process started would make summaries report the days it ran as a
/// gap with no rows.
fn rows(dump: &Dump, fallback: i64) -> Vec<String> {
    let at = |unix: i64| {
        events::local_time_text(unix, 0)
            .unwrap_or_else(|| "2000-01-01 00:00:00.000+00:00".to_string())
    };
    let written = at(dump.written.map_or(fallback, i64::from));
    let mut rows = Vec::new();
    let mut add = |level: &str, kind: &str, thread: &str, module: &str, text: &str| {
        rows.push(row(&written, level, kind, thread, module, text));
    };

    for module in &dump.modules {
        let end = module.base.saturating_add(u64::from(module.size));
        let name = match module.name.as_str() {
            "" => name_of(module),
            name => name,
        };
        let text = format!(
            "{name}{} at {:#X} to {end:#X}",
            version_of(module),
            module.base
        );
        add("Information", "Module", "", name_of(module), &text);
    }
    if dump.modules_left_out > 0 {
        let text = format!(
            "{} more modules weren't read, as TraceView reads at most {MAX_MODULES}.",
            dump.modules_left_out
        );
        add("Warning", "Dump", "", "", &text);
    }
    for (part, why) in &dump.unreadable {
        add(
            "Warning",
            "Dump",
            "",
            "",
            &format!("Couldn't read the dump's {part}: {why}."),
        );
    }

    let program = dump
        .program()
        .map(Module::file_name)
        .filter(|name| !name.is_empty());
    let process = dump.process.unwrap_or_default();
    let who = match (program, process.id) {
        (Some(name), Some(id)) => Some(format!("{name}, process {id}")),
        (Some(name), None) => Some(name.to_string()),
        (None, Some(id)) => Some(format!("Process {id}")),
        (None, None) => None,
    };
    if let Some(mut text) = who {
        if let Some(started) = process.started {
            // Times in a dump are whole seconds.
            let started = at(i64::from(started)).replacen(".000", "", 1);
            text.push_str(&format!(", started {started}"));
        }
        add(
            "Information",
            "Process",
            "",
            program.unwrap_or_default(),
            &text,
        );
    }

    if let Some(system) = &dump.system {
        let mut parts = vec![format!(
            "Windows {}.{}.{}",
            system.major, system.minor, system.build
        )];
        parts.extend(system.architecture_name().map(String::from));
        parts.extend(match system.processors {
            0 => None,
            1 => Some("1 processor".to_string()),
            count => Some(format!("{count} processors")),
        });
        parts.extend(system.product_name().map(String::from));
        add("Information", "System", "", "", &parts.join(", "));
    }

    match &dump.exception {
        Some(exception) => {
            let module = dump.module_at(exception.address);
            let place = match module {
                Some(module) => format!(
                    "{}+{:#X}{}",
                    name_of(module),
                    exception.address - module.base,
                    version_of(module)
                ),
                None => format!("{:#X}, in no loaded module,", exception.address),
            };
            let mut text = format!(
                "Exception {:#010X} at {place} on thread {}.",
                exception.code, exception.thread
            );
            if !exception.parameters.is_empty() {
                let parameters: Vec<String> = exception
                    .parameters
                    .iter()
                    .map(|parameter| format!("{parameter:#X}"))
                    .collect();
                text.push_str(&format!(" Parameters: {}.", parameters.join(", ")));
            }
            let thread = exception.thread.to_string();
            let module = module.map(name_of).unwrap_or_default();
            add("Error", "Exception", &thread, module, &text);
        }
        None => add(
            "Information",
            "Exception",
            "",
            "",
            "No exception: the dump was taken while the program ran, as Task Manager's \
             Create dump file does.",
        ),
    }
    rows
}

/// A module's version, as `, version 2.4.1.0,` to go after its name, or
/// nothing if the dump doesn't have it.
fn version_of(module: &Module) -> String {
    module
        .version_text()
        .map(|version| format!(", version {version},"))
        .unwrap_or_default()
}

/// A module's file name, or a stand-in if the dump's name for it couldn't be
/// read.
fn name_of(module: &Module) -> &str {
    match module.file_name() {
        "" => "(no name)",
        name => name,
    }
}

/// One row: its time, level, kind, thread, module and message. Module names
/// are text from the dump, which the reader keeps free of the control
/// characters that could start a row, and `field` keeps each one-line field
/// to one field.
fn row(time: &str, level: &str, kind: &str, thread: &str, module: &str, text: &str) -> String {
    format!(
        "{}{time}\t{level}\t{kind}\t{thread}\t{}\t{}\n",
        char::from(DUMP_START),
        events::field(module),
        events::message_text(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::PoisonError;
    use tv_engine::dumps::{Exception, Process, System};
    use tv_engine::parse::{self, Hint, ParseContext};
    use tv_engine::time::YearHint;
    use tv_engine::{Format, Level};

    fn context() -> ParseContext {
        ParseContext {
            year_hint: YearHint {
                year: 2026,
                month: 12,
            },
            custom: None,
            hint: Hint::None,
        }
    }

    fn module(base: u64, size: u32, version: Option<[u16; 4]>, name: &str) -> Module {
        Module {
            base,
            size,
            version,
            name: name.to_string(),
        }
    }

    fn crash() -> Dump {
        Dump {
            // 2026-12-11 15:26:40 UTC, and the process started 20 minutes
            // before.
            written: Some(1_797_002_800),
            system: Some(System {
                architecture: 9,
                processors: 16,
                product_type: 1,
                major: 10,
                minor: 0,
                build: 26100,
            }),
            process: Some(Process {
                id: Some(4180),
                started: Some(1_797_001_600),
            }),
            exception: Some(Exception {
                thread: 7712,
                code: 0xC000_0005,
                address: 0x7FF6_1001_A2B3,
                parameters: vec![0, 0x10],
            }),
            modules: vec![
                module(0x7FF6_0000_0000, 0x10_0000, None, r"C:\Contoso\contoso.exe"),
                module(
                    0x7FF6_1000_0000,
                    0x20_0000,
                    Some([2, 4, 1, 0]),
                    r"C:\Contoso\contoso.dll",
                ),
            ],
            modules_left_out: 0,
            unreadable: Vec::new(),
        }
    }

    /// Each row's level, kind, thread, module and message.
    fn read(rows: &[String]) -> Vec<(Level, String, String, String, String)> {
        rows.iter()
            .map(|row| {
                assert!(row.starts_with('\u{1D}') && row.ends_with('\n'), "{row:?}");
                assert_eq!(row.matches('\n').count(), 1, "{row:?}");
                let fields = parse::fields(Format::Dump, row.as_bytes(), &context());
                assert!(fields.stamp.is_some(), "{row:?}");
                let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                (
                    fields.level,
                    text(fields.component),
                    text(fields.thread),
                    text(fields.source),
                    text(fields.message),
                )
            })
            .collect()
    }

    #[test]
    fn a_crash_reads_as_its_modules_then_what_crashed_where_and_on_what() {
        let rows = rows(&crash(), 0);
        let read = read(&rows);
        assert_eq!(read.len(), 5);
        assert_eq!(read[0].1, "Module");
        assert_eq!(read[0].3, "contoso.exe");
        assert_eq!(
            read[0].4,
            r"C:\Contoso\contoso.exe at 0x7FF600000000 to 0x7FF600100000"
        );
        assert_eq!(
            read[1].4,
            r"C:\Contoso\contoso.dll, version 2.4.1.0, at 0x7FF610000000 to 0x7FF610200000"
        );
        assert_eq!(read[2].1, "Process");
        assert_eq!(read[2].3, "contoso.exe");
        let started = events::local_time_text(1_797_001_600, 0).unwrap();
        assert_eq!(
            read[2].4,
            format!(
                "contoso.exe, process 4180, started {}",
                started.replace(".000", "")
            )
        );
        assert_eq!(read[3].1, "System");
        assert_eq!(
            read[3].4,
            "Windows 10.0.26100, x64, 16 processors, workstation"
        );
        assert!(read[..4].iter().all(|row| row.0 == Level::Info));
        // The crash comes last, where a log opens.
        assert_eq!(read[4].0, Level::Error);
        assert_eq!(
            (read[4].1.as_str(), read[4].2.as_str()),
            ("Exception", "7712")
        );
        assert_eq!(read[4].3, "contoso.dll");
        assert_eq!(
            read[4].4,
            "Exception 0xC0000005 at contoso.dll+0x1A2B3, version 2.4.1.0, on thread 7712. \
             Parameters: 0x0, 0x10."
        );
        // A dump is one moment, so every row has the time it was written.
        let time = |row: &String| row[1..].split('\t').next().unwrap().to_string();
        assert!(
            rows.iter().all(|row| time(row) == time(&rows[0])),
            "{rows:?}"
        );
        assert_eq!(
            time(&rows[0]),
            events::local_time_text(1_797_002_800, 0).unwrap()
        );
    }

    #[test]
    fn a_dump_with_less_says_what_it_has() {
        let mut dump = crash();
        dump.written = None;
        dump.process = Some(Process {
            id: Some(4180),
            started: None,
        });
        dump.exception = None;
        dump.system = None;
        // The program's name couldn't be read.
        dump.modules[0].name.clear();
        dump.unreadable = vec![("module list", "it's cut short")];
        dump.modules_left_out = 3;
        let read = read(&rows(&dump, 1_797_002_800));
        assert_eq!(read.len(), 6);
        assert_eq!(read[0].3, "(no name)");
        assert!(
            read[0].4.starts_with("(no name) at 0x7FF6"),
            "{}",
            read[0].4
        );
        assert_eq!(read[2].0, Level::Warning);
        assert!(read[2].4.starts_with("3 more modules"), "{}", read[2].4);
        assert_eq!(read[3].0, Level::Warning);
        assert_eq!(
            read[3].4,
            "Couldn't read the dump's module list: it's cut short."
        );
        assert_eq!(read[4].4, "Process 4180");
        assert_eq!(read[4].3, "");
        assert_eq!(read[5].0, Level::Info);
        assert!(read[5].4.starts_with("No exception"), "{}", read[5].4);
    }

    #[test]
    fn a_crash_outside_every_module_says_so() {
        let mut dump = crash();
        dump.exception.as_mut().unwrap().address = 0x10;
        dump.exception.as_mut().unwrap().parameters.clear();
        let read = read(&rows(&dump, 0));
        assert_eq!(read[4].3, "");
        assert_eq!(
            read[4].4,
            "Exception 0xC0000005 at 0x10, in no loaded module, on thread 7712."
        );
    }

    #[test]
    fn only_dmp_files_are_dumps() {
        assert!(is_dump(Path::new(r"C:\CrashDumps\app.exe.4180.dmp")));
        assert!(is_dump(Path::new(r"\\PC1\c$\MEMORY.DMP")));
        assert!(!is_dump(Path::new(r"C:\Logs\app.log")));
        assert!(!is_dump(Path::new("dmp")));
    }

    /// A dump with no parts, the least a dump can be.
    fn empty_dump() -> Vec<u8> {
        let mut bytes = b"MDMP".to_vec();
        bytes.extend(0xA793u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(32u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(1_797_002_800u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes
    }

    #[test]
    fn a_dump_opens_as_a_log_under_its_own_path() {
        let _copies = events::COPIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("app.exe.4180.dmp");
        std::fs::write(&path, empty_dump()).unwrap();
        let (log, _) = open(&path).unwrap();
        assert_eq!(log.format(), Format::Dump);
        assert_eq!(log.format_name(), "Crash dump");
        assert_eq!(log.rows(), 1);
        assert_eq!(log.path(), path);

        let copy = convert(&path).unwrap();
        let copy_path = copy.path.clone();
        assert!(copy_path.exists());
        drop(copy);
        assert!(!copy_path.exists(), "the copy goes when dropped");
    }

    #[test]
    fn files_that_arent_dumps_say_why() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.dmp");
        std::fs::write(&path, b"not a dump").unwrap();
        assert_eq!(open(&path).err().unwrap(), "it isn't a crash dump");
        let mut blue = b"PAGEDU64".to_vec();
        blue.resize(4096, 0);
        std::fs::write(&path, blue).unwrap();
        assert!(open(&path).err().unwrap().contains("blue-screen"));
    }
}
