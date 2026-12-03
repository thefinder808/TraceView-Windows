//! Logs inside zip files, such as the client logs ConfigMgr collects as
//! `Support_<guid>.zip`. This lists a zip's files and unpacks one. The
//! command line writes each log it reads to a temporary file and opens that.
//!
//! A zip is untrusted input, read with the `zip` crate. Only stored and
//! deflated files are unpacked, and only up to a limit counted as they're
//! unpacked, so a small zip can't unpack to fill a disk. The command line
//! also limits what all the logs it reads unpack to. A name in a zip is only
//! ever shown, never used as a path on disk.

use crate::time::Stamp;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path};
use zip::{CompressionMethod, ZipArchive};

/// The most a log is unpacked to.
pub const MAX_UNPACKED: u64 = 1 << 30;

/// A file in a zip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its place among the zip's entries, to unpack it by.
    pub index: usize,
    /// Its path in the zip, with `\` between folders, as in
    /// `CCM\Logs\UpdatesHandler.log`.
    pub name: String,
    /// Its size unpacked, as the zip says.
    pub size: u64,
    /// When it last changed, in the local time a zip keeps.
    pub modified: Option<Stamp>,
    /// Why it can't be unpacked, if it can't.
    pub unreadable: Option<&'static str>,
}

/// A zip being read.
pub struct Zip<R> {
    archive: ZipArchive<R>,
}

impl<R: Read + Seek> Zip<R> {
    /// Reads a zip's list of files.
    pub fn open(reader: R) -> io::Result<Self> {
        let archive = ZipArchive::new(reader).map_err(io::Error::other)?;
        Ok(Self { archive })
    }

    /// The zip's files, leaving out folders, links, and any whose name would
    /// lead outside the zip, as `..\..\x.log` would.
    pub fn entries(&mut self) -> Vec<Entry> {
        let mut entries = Vec::new();
        for index in 0..self.archive.len() {
            let Ok(file) = self.archive.by_index_raw(index) else {
                continue;
            };
            if !file.is_file() {
                continue;
            }
            let Some(name) = file.enclosed_name().map(|path| shown_name(&path)) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let unreadable = if file.encrypted() {
                Some("it's encrypted")
            } else if !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                Some("it's compressed in a way TraceView can't read")
            } else {
                None
            };
            let modified = file.last_modified().and_then(|time| {
                Stamp::from_parts(
                    i32::from(time.year()),
                    u32::from(time.month()),
                    u32::from(time.day()),
                    u32::from(time.hour()),
                    u32::from(time.minute()),
                    u32::from(time.second()),
                    0,
                )
            });
            entries.push(Entry {
                index,
                name,
                size: file.size(),
                modified,
                unreadable,
            });
        }
        entries
    }

    /// Unpacks a file into `out`, up to `limit` bytes, and returns its size.
    /// A file that's larger is a `FileTooLarge` error, and one whose checksum
    /// doesn't match is an error too.
    pub fn unpack(&mut self, index: usize, out: &mut impl Write, limit: u64) -> io::Result<u64> {
        let file = self.archive.by_index(index).map_err(io::Error::other)?;
        let written = io::copy(&mut file.take(limit.saturating_add(1)), out)?;
        if written > limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("it unpacks to more than {}", size_text(limit)),
            ));
        }
        Ok(written)
    }
}

/// A path in a zip as it's shown, with `\` between its folders, and any
/// control characters as `?`.
fn shown_name(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(
                part.to_string_lossy()
                    .chars()
                    .map(|c| if c.is_control() { '?' } else { c })
                    .collect(),
            ),
            Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts.join("\\")
}

/// A size as it's shown in messages, as in `1 GiB` or `300 MiB`.
pub fn size_text(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB {
        format!("{} MiB", bytes.div_ceil(MIB))
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;
    use zip::{DateTime, ZipWriter};

    fn zip_of(files: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes, method) in files {
            if name.ends_with('/') {
                writer
                    .add_directory(*name, SimpleFileOptions::default())
                    .unwrap();
                continue;
            }
            let options = SimpleFileOptions::default()
                .compression_method(*method)
                .last_modified_time(
                    DateTime::from_date_and_time(2026, 11, 30, 10, 15, 20).unwrap(),
                );
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn opened(bytes: Vec<u8>) -> Zip<Cursor<Vec<u8>>> {
        Zip::open(Cursor::new(bytes)).unwrap()
    }

    fn unpacked(zip: &mut Zip<Cursor<Vec<u8>>>, index: usize, limit: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        zip.unpack(index, &mut out, limit)?;
        Ok(out)
    }

    #[test]
    fn lists_files_with_their_folders_and_times() {
        let mut zip = opened(zip_of(&[
            ("CCM/", b"", CompressionMethod::Stored),
            (
                "CCM/Logs/UpdatesHandler.log",
                b"one\n",
                CompressionMethod::Deflated,
            ),
            ("notes.txt", b"two\n", CompressionMethod::Stored),
        ]));
        let entries = zip.entries();
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, [r"CCM\Logs\UpdatesHandler.log", "notes.txt"]);
        assert_eq!(entries[0].size, 4);
        assert_eq!(entries[0].unreadable, None);
        assert_eq!(
            entries[0].modified.map(|stamp| stamp.to_string()),
            Some("2026-11-30T10:15:20.000".to_string())
        );
    }

    #[test]
    fn stored_and_deflated_files_unpack() {
        let text = b"2026-11-30 10:00:00 error 0x80070005\n".repeat(200);
        let mut zip = opened(zip_of(&[
            ("stored.log", &text, CompressionMethod::Stored),
            ("deflated.log", &text, CompressionMethod::Deflated),
        ]));
        for entry in zip.entries() {
            assert_eq!(unpacked(&mut zip, entry.index, MAX_UNPACKED).unwrap(), text);
        }
    }

    #[test]
    fn names_that_lead_outside_the_zip_are_left_out() {
        let mut zip = opened(zip_of(&[
            ("../../escape.log", b"x", CompressionMethod::Stored),
            ("/root.log", b"x", CompressionMethod::Stored),
            ("a/../inside.log", b"x", CompressionMethod::Stored),
            ("tab\there.log", b"x", CompressionMethod::Stored),
        ]));
        let names: Vec<String> = zip.entries().into_iter().map(|entry| entry.name).collect();
        assert!(
            !names.iter().any(|name| name.contains("escape")),
            "{names:?}"
        );
        assert!(names.contains(&"inside.log".to_string()), "{names:?}");
        assert!(names.contains(&"root.log".to_string()), "{names:?}");
        assert!(
            names
                .iter()
                .all(|name| !name.starts_with('\\') && !name.chars().any(char::is_control)),
            "{names:?}"
        );
        assert_eq!(shown_name(Path::new("a\tb/c.log")), r"a?b\c.log");
    }

    #[test]
    fn unpacking_stops_at_the_limit() {
        let text = vec![b'a'; 10_000];
        let mut zip = opened(zip_of(&[("big.log", &text, CompressionMethod::Deflated)]));
        let error = unpacked(&mut zip, 0, 1000).unwrap_err();
        assert_eq!(error.to_string(), "it unpacks to more than 1000 bytes");
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(size_text(MAX_UNPACKED), "1 GiB");
        assert_eq!(unpacked(&mut zip, 0, 10_000).unwrap().len(), 10_000);
    }

    /// Sets a field in every local and central header of the zip's one file.
    fn patch(bytes: &mut [u8], local_at: usize, central_at: usize, value: u16) {
        let find = |bytes: &[u8], signature: [u8; 4]| {
            bytes
                .windows(4)
                .position(|window| window == signature)
                .unwrap()
        };
        let local = find(bytes, [0x50, 0x4B, 0x03, 0x04]);
        bytes[local + local_at..local + local_at + 2].copy_from_slice(&value.to_le_bytes());
        let central = find(bytes, [0x50, 0x4B, 0x01, 0x02]);
        bytes[central + central_at..central + central_at + 2].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn encrypted_files_and_other_compression_are_marked_unreadable() {
        let mut bzip2 = zip_of(&[("a.log", b"text", CompressionMethod::Stored)]);
        patch(&mut bzip2, 8, 10, 12);
        let entries = opened(bzip2).entries();
        assert_eq!(
            entries[0].unreadable,
            Some("it's compressed in a way TraceView can't read")
        );

        let mut encrypted = zip_of(&[("a.log", b"text", CompressionMethod::Stored)]);
        patch(&mut encrypted, 6, 8, 1);
        let mut zip = opened(encrypted);
        assert_eq!(zip.entries()[0].unreadable, Some("it's encrypted"));
        assert!(unpacked(&mut zip, 0, MAX_UNPACKED).is_err());
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        let text = b"2026-11-30 10:00:00 one line\n".repeat(50);
        let mut bytes = zip_of(&[("a.log", &text, CompressionMethod::Stored)]);
        let at = bytes
            .windows(4)
            .position(|window| window == b"one ")
            .unwrap();
        bytes[at] = b'O';
        let mut zip = opened(bytes);
        assert!(unpacked(&mut zip, 0, MAX_UNPACKED).is_err());
    }

    #[test]
    fn a_file_that_isnt_a_zip_is_an_error() {
        assert!(Zip::open(Cursor::new(b"not a zip".to_vec())).is_err());
    }

    proptest! {
        /// Any bytes, and any zip with bytes changed, open, list and unpack
        /// to an answer or an error, never a panic or a hang.
        #[test]
        fn any_bytes_are_read_safely(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            read_everything(bytes);
        }

        #[test]
        fn a_changed_zip_is_read_safely(
            changes in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8),
        ) {
            let mut bytes = zip_of(&[
                ("a/b.log", b"2026-11-30 10:00:00 one\n", CompressionMethod::Deflated),
                ("c.txt", b"two\n", CompressionMethod::Stored),
            ]);
            let len = bytes.len();
            for (at, value) in changes {
                bytes[at % len] = value;
            }
            read_everything(bytes);
        }
    }

    fn read_everything(bytes: Vec<u8>) {
        if let Ok(mut zip) = Zip::open(Cursor::new(bytes)) {
            for entry in zip.entries() {
                let _ = zip.unpack(entry.index, &mut io::sink(), 1 << 20);
            }
        }
    }
}
