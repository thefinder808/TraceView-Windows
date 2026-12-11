//! Crash dumps: the minidump files Windows Error Reporting, procdump, Task
//! Manager and debuggers write for a program that crashed or was dumped.
//! This reads what crashed, where, on which Windows, and which modules were
//! loaded, from a few small parts of the file: its header, its list of
//! parts (streams), and its system, process, exception and module streams.
//! Even a full dump of several gigabytes takes a handful of small reads.
//!
//! The program's memory, handles and token are never read, as they can hold
//! passwords and secrets. A dump is untrusted input: every offset and length
//! is checked against the file, and lists and names are capped. A part that
//! can't be read is left out and named in [`Dump::unreadable`], so a damaged
//! dump still shows what it can.
//!
//! Blue-screen dumps are another format, which this doesn't read yet.

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// What every minidump starts with.
const SIGNATURE: &[u8; 4] = b"MDMP";
/// What blue-screen dumps start with, from 32-bit and 64-bit Windows.
const BLUE_SCREEN: [&[u8; 8]; 2] = [b"PAGEDUMP", b"PAGEDU64"];
const HEADER_SIZE: u64 = 32;
const DIRECTORY_ENTRY: usize = 12;
/// Far more parts than a real dump has, which is about 20.
const MAX_STREAMS: u32 = 1_000;
/// Far more modules than a real process loads.
pub const MAX_MODULES: usize = 10_000;
const MODULE_SIZE: usize = 108;
/// The longest module name read, in bytes: 1,024 characters, far longer than
/// a real module's path. A damaged dump could otherwise point every module
/// at one huge name, and make a gigabyte of names.
const MAX_NAME_BYTES: u32 = 1_024 * 2;
/// The most read at once for module names, which writers keep together.
const NAME_SPAN: u64 = 8 << 20;
/// The most parameters an exception has.
const MAX_PARAMETERS: usize = 15;
/// Stream types, as Windows numbers them.
const MODULE_LIST: u32 = 4;
const EXCEPTION: u32 = 6;
const SYSTEM_INFO: u32 = 7;
const MISC_INFO: u32 = 15;
/// The misc info flags that say it holds a process ID, and process times.
const HAS_PROCESS_ID: u32 = 1;
const HAS_PROCESS_TIMES: u32 = 2;
/// What a module's version information starts with.
const VERSION_SIGNATURE: u32 = 0xFEEF_04BD;
const PAST_END: &str = "a part of it runs past the end of the file";
const TOO_SHORT: &str = "a part of it is shorter than it should be";

/// What a crash dump says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dump {
    /// When it was written, in seconds since 1970 in UTC, if it says.
    pub written: Option<u32>,
    pub system: Option<System>,
    pub process: Option<Process>,
    /// What crashed. A dump taken while the program ran, as Task Manager
    /// takes them, has none.
    pub exception: Option<Exception>,
    /// The loaded modules, in the order the dump lists them.
    pub modules: Vec<Module>,
    /// Modules past [`MAX_MODULES`], which aren't read.
    pub modules_left_out: usize,
    /// The parts that couldn't be read, with why.
    pub unreadable: Vec<(&'static str, &'static str)>,
}

/// The PC the dump was written on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct System {
    /// Windows' number for the processor, as 9 for x64.
    pub architecture: u16,
    pub processors: u8,
    /// 1 for a workstation, 2 for a domain controller and 3 for a server.
    pub product_type: u8,
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl System {
    pub fn architecture_name(&self) -> Option<&'static str> {
        match self.architecture {
            0 => Some("x86"),
            5 => Some("ARM"),
            6 => Some("Itanium"),
            9 => Some("x64"),
            12 => Some("ARM64"),
            _ => None,
        }
    }

    pub fn product_name(&self) -> Option<&'static str> {
        match self.product_type {
            1 => Some("workstation"),
            2 => Some("domain controller"),
            3 => Some("server"),
            _ => None,
        }
    }
}

/// The process that was dumped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub id: Option<u32>,
    /// When it started, in seconds since 1970 in UTC.
    pub started: Option<u32>,
}

/// What crashed: the exception's code, the address it happened at, and the
/// thread it happened on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exception {
    pub thread: u32,
    pub code: u32,
    pub address: u64,
    pub parameters: Vec<u64>,
}

/// A loaded module: the program's EXE or a DLL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub base: u64,
    pub size: u32,
    /// Its file version, as `[10, 0, 26100, 1]`, if the dump has it.
    pub version: Option<[u16; 4]>,
    /// Its path as the program loaded it, or empty if that couldn't be
    /// read. It's text from the dump, so untrusted, but it never holds a
    /// control character.
    pub name: String,
}

impl Module {
    /// Its name without folders, as `ntdll.dll`.
    pub fn file_name(&self) -> &str {
        self.name.rsplit(['\\', '/']).next().unwrap_or(&self.name)
    }

    pub fn version_text(&self) -> Option<String> {
        self.version.map(|[a, b, c, d]| format!("{a}.{b}.{c}.{d}"))
    }

    /// Whether an address is inside it.
    pub fn contains(&self, address: u64) -> bool {
        address
            .checked_sub(self.base)
            .is_some_and(|offset| offset < u64::from(self.size))
    }
}

/// Why a dump can't be read.
#[derive(Debug)]
pub enum DumpError {
    NotADump,
    /// A blue-screen dump, which isn't read yet.
    BlueScreen,
    Damaged(&'static str),
    Io(io::Error),
}

impl fmt::Display for DumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DumpError::NotADump => f.write_str("it isn't a crash dump"),
            DumpError::BlueScreen => {
                f.write_str("it's a blue-screen dump, which TraceView can't read yet")
            }
            DumpError::Damaged(why) => write!(f, "it's damaged: {why}"),
            DumpError::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DumpError {}

impl From<io::Error> for DumpError {
    fn from(error: io::Error) -> Self {
        // A read can only run out early if the file shrank while it was read.
        if error.kind() == io::ErrorKind::UnexpectedEof {
            DumpError::Damaged(PAST_END)
        } else {
            DumpError::Io(error)
        }
    }
}

impl Dump {
    /// Reads a dump. A part that's damaged is left out and named in
    /// `unreadable`, but a header that's damaged, or a read that fails, is
    /// an error.
    pub fn read<R: Read + Seek>(mut reader: R) -> Result<Dump, DumpError> {
        let len = reader.seek(SeekFrom::End(0))?;
        let mut source = Source { reader, len };
        let start = source.bytes(0, len.min(8))?;
        if BLUE_SCREEN
            .iter()
            .any(|signature| start == signature.as_slice())
        {
            return Err(DumpError::BlueScreen);
        }
        if !start.starts_with(SIGNATURE) {
            return Err(DumpError::NotADump);
        }
        let header = source.bytes(0, HEADER_SIZE)?;
        let streams = u32_at(&header, 8);
        if streams > MAX_STREAMS {
            return Err(DumpError::Damaged("it lists more parts than a dump has"));
        }
        let directory = source.bytes(
            u64::from(u32_at(&header, 12)),
            u64::from(streams) * DIRECTORY_ENTRY as u64,
        )?;
        let written = u32_at(&header, 20);
        let mut dump = Dump {
            written: (written != 0).then_some(written),
            ..Dump::default()
        };
        // A dump that lists a part twice is read by its first.
        let mut seen = Vec::new();
        for entry in directory.as_chunks::<DIRECTORY_ENTRY>().0 {
            let kind = u32_at(entry, 0);
            if seen.contains(&kind) {
                continue;
            }
            seen.push(kind);
            let at = Location {
                size: u32_at(entry, 4),
                rva: u32_at(entry, 8),
            };
            match kind {
                SYSTEM_INFO => {
                    dump.system = dump.keep("system information", system(&mut source, at))?
                }
                MISC_INFO => {
                    dump.process = dump.keep("process information", process(&mut source, at))?
                }
                EXCEPTION => dump.exception = dump.keep("exception", exception(&mut source, at))?,
                MODULE_LIST => {
                    if let Some((modules, left_out)) =
                        dump.keep("module list", modules(&mut source, at))?
                    {
                        dump.modules = modules;
                        dump.modules_left_out = left_out;
                    }
                }
                _ => {}
            }
        }
        Ok(dump)
    }

    /// The program's own EXE: the first module named `.exe`, or else the
    /// first module.
    pub fn program(&self) -> Option<&Module> {
        self.modules
            .iter()
            .find(|module| {
                Path::new(module.file_name())
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
            })
            .or_else(|| self.modules.first())
    }

    /// The module an address is in.
    pub fn module_at(&self, address: u64) -> Option<&Module> {
        self.modules.iter().find(|module| module.contains(address))
    }

    /// A part's value, or none with the part named as unreadable if it's
    /// damaged. A read that fails stops the whole dump.
    fn keep<T>(
        &mut self,
        part: &'static str,
        read: Result<T, DumpError>,
    ) -> Result<Option<T>, DumpError> {
        match read {
            Ok(value) => Ok(Some(value)),
            Err(DumpError::Damaged(why)) => {
                self.unreadable.push((part, why));
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Where a part is in the file.
#[derive(Clone, Copy)]
struct Location {
    size: u32,
    rva: u32,
}

struct Source<R> {
    reader: R,
    len: u64,
}

impl<R: Read + Seek> Source<R> {
    /// `len` bytes from `offset`, all of which must be in the file. Callers
    /// cap `len`, so a damaged dump can't make this allocate much.
    fn bytes(&mut self, offset: u64, len: u64) -> Result<Vec<u8>, DumpError> {
        let end = offset
            .checked_add(len)
            .ok_or(DumpError::Damaged(PAST_END))?;
        if end > self.len {
            return Err(DumpError::Damaged(PAST_END));
        }
        let len = usize::try_from(len).map_err(|_| DumpError::Damaged(PAST_END))?;
        let mut buffer = vec![0; len];
        self.reader.seek(SeekFrom::Start(offset))?;
        self.reader.read_exact(&mut buffer)?;
        Ok(buffer)
    }

    /// The first `needed` bytes of a part, which must hold that many.
    fn part(&mut self, at: Location, needed: usize) -> Result<Vec<u8>, DumpError> {
        if (at.size as usize) < needed {
            return Err(DumpError::Damaged(TOO_SHORT));
        }
        self.bytes(u64::from(at.rva), needed as u64)
    }

    /// The name at `rva`, read on its own: its length in bytes, then its
    /// UTF-16 text. A name past the end of the file is empty.
    fn name_at(&mut self, rva: u32) -> Result<String, DumpError> {
        let start = u64::from(rva) + 4;
        let read = self.bytes(u64::from(rva), 4).and_then(|length| {
            let end = (start + u64::from(u32_at(&length, 0).min(MAX_NAME_BYTES))).min(self.len);
            self.bytes(start, end - start)
        });
        match read {
            Ok(text) => Ok(utf16(&text)),
            Err(DumpError::Damaged(_)) => Ok(String::new()),
            Err(error) => Err(error),
        }
    }
}

fn system<R: Read + Seek>(source: &mut Source<R>, at: Location) -> Result<System, DumpError> {
    let info = source.part(at, 20)?;
    Ok(System {
        architecture: u16_at(&info, 0),
        processors: info[6],
        product_type: info[7],
        major: u32_at(&info, 8),
        minor: u32_at(&info, 12),
        build: u32_at(&info, 16),
    })
}

fn process<R: Read + Seek>(source: &mut Source<R>, at: Location) -> Result<Process, DumpError> {
    let info = source.part(at, 16)?;
    let flags = u32_at(&info, 4);
    let started = u32_at(&info, 12);
    Ok(Process {
        id: (flags & HAS_PROCESS_ID != 0).then(|| u32_at(&info, 8)),
        started: (flags & HAS_PROCESS_TIMES != 0 && started != 0).then_some(started),
    })
}

fn exception<R: Read + Seek>(source: &mut Source<R>, at: Location) -> Result<Exception, DumpError> {
    // The thread, then the exception record: its code, flags, a nested
    // record, its address, how many parameters it has, and room for 15.
    let info = source.part(at, 40 + MAX_PARAMETERS * 8)?;
    let parameters = (u32_at(&info, 32) as usize).min(MAX_PARAMETERS);
    Ok(Exception {
        thread: u32_at(&info, 0),
        code: u32_at(&info, 8),
        address: u64_at(&info, 24),
        parameters: (0..parameters).map(|n| u64_at(&info, 40 + n * 8)).collect(),
    })
}

/// The modules, and how many past [`MAX_MODULES`] were left out.
fn modules<R: Read + Seek>(
    source: &mut Source<R>,
    at: Location,
) -> Result<(Vec<Module>, usize), DumpError> {
    let count = u32_at(&source.part(at, 4)?, 0) as usize;
    let listed = count as u64 * MODULE_SIZE as u64;
    // Some writers put 4 bytes after the count, so the list is aligned.
    let first = if u64::from(at.size) == 8 + listed {
        8
    } else {
        4
    };
    if first + listed > u64::from(at.size) {
        return Err(DumpError::Damaged(
            "its module list is shorter than it says",
        ));
    }
    let read = count.min(MAX_MODULES);
    let list = source.bytes(u64::from(at.rva) + first, (read * MODULE_SIZE) as u64)?;
    let mut modules = Vec::with_capacity(read);
    let mut names = Vec::with_capacity(read);
    for entry in list.as_chunks::<MODULE_SIZE>().0 {
        // Each entry's version information starts 24 bytes in, and its
        // file version is 8 bytes into that.
        let version = (u32_at(entry, 24) == VERSION_SIGNATURE).then(|| {
            let (high, low) = (u32_at(entry, 32), u32_at(entry, 36));
            [
                (high >> 16) as u16,
                high as u16,
                (low >> 16) as u16,
                low as u16,
            ]
        });
        names.push(u32_at(entry, 20));
        modules.push(Module {
            base: u64_at(entry, 0),
            size: u32_at(entry, 8),
            version,
            name: String::new(),
        });
    }
    for (module, name) in modules.iter_mut().zip(module_names(source, &names)?) {
        module.name = name;
    }
    Ok((modules, count - read))
}

/// The modules' names. Writers keep them together, so they're read in one
/// go when they're close, which keeps a dump on a network share to a few
/// reads, and otherwise one at a time.
fn module_names<R: Read + Seek>(
    source: &mut Source<R>,
    rvas: &[u32],
) -> Result<Vec<String>, DumpError> {
    let (Some(&low), Some(&high)) = (rvas.iter().min(), rvas.iter().max()) else {
        return Ok(Vec::new());
    };
    let low = u64::from(low);
    let end = (u64::from(high) + 4 + u64::from(MAX_NAME_BYTES)).min(source.len);
    if end > low && end - low <= NAME_SPAN {
        let block = source.bytes(low, end - low)?;
        return Ok(rvas
            .iter()
            .map(|&rva| name_in(&block, (u64::from(rva) - low) as usize))
            .collect());
    }
    rvas.iter().map(|&rva| source.name_at(rva)).collect()
}

/// The name at `at` in a block read from the file: its length in bytes,
/// then its UTF-16 text, cut off where the block ends.
fn name_in(block: &[u8], at: usize) -> String {
    let Some(name) = block.get(at..) else {
        return String::new();
    };
    let length = u32_at(name, 0).min(MAX_NAME_BYTES) as usize;
    let text = name.get(4..).unwrap_or_default();
    utf16(&text[..length.min(text.len())])
}

/// UTF-16 text, with anything that isn't text, such as a control character
/// that could start a row, replaced.
fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
        .chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

/// Little-endian numbers. Callers check that the bytes are there, so past
/// the end only gives 0, never a panic.
fn u16_at(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..at + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::io::Cursor;

    type ModuleSpec = (u64, u32, Option<[u16; 4]>, &'static str);

    enum Part {
        System,
        Misc {
            id: u32,
            started: u32,
        },
        Exception {
            thread: u32,
            code: u32,
            address: u64,
            parameters: Vec<u64>,
        },
        Modules(Vec<ModuleSpec>),
        /// A part that isn't read, such as the program's memory.
        Other(u32, usize),
        /// Raw bytes for a part, with the size the directory gives.
        Raw(u32, Vec<u8>, u32),
    }

    /// A dump with these parts, laid out as Windows lays them out.
    fn dump_of(written: u32, parts: &[Part]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"MDMP");
        out.extend_from_slice(&0xA793u32.to_le_bytes());
        out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
        out.extend_from_slice(&32u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&written.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        let directory = out.len();
        out.resize(directory + DIRECTORY_ENTRY * parts.len(), 0);
        for (n, part) in parts.iter().enumerate() {
            let rva = out.len() as u32;
            let (kind, data, size) = match part {
                Part::System => {
                    let mut info = vec![0; 56];
                    info[0..2].copy_from_slice(&9u16.to_le_bytes());
                    info[6] = 16;
                    info[7] = 1;
                    info[8..12].copy_from_slice(&10u32.to_le_bytes());
                    info[16..20].copy_from_slice(&26100u32.to_le_bytes());
                    (SYSTEM_INFO, info, 56)
                }
                Part::Misc { id, started } => {
                    let mut info = vec![0; 24];
                    info[0..4].copy_from_slice(&24u32.to_le_bytes());
                    info[4..8].copy_from_slice(&3u32.to_le_bytes());
                    info[8..12].copy_from_slice(&id.to_le_bytes());
                    info[12..16].copy_from_slice(&started.to_le_bytes());
                    (MISC_INFO, info, 24)
                }
                Part::Exception {
                    thread,
                    code,
                    address,
                    parameters,
                } => {
                    let mut info = vec![0; 168];
                    info[0..4].copy_from_slice(&thread.to_le_bytes());
                    info[8..12].copy_from_slice(&code.to_le_bytes());
                    info[24..32].copy_from_slice(&address.to_le_bytes());
                    info[32..36].copy_from_slice(&(parameters.len() as u32).to_le_bytes());
                    for (p, value) in parameters.iter().enumerate() {
                        info[40 + p * 8..48 + p * 8].copy_from_slice(&value.to_le_bytes());
                    }
                    (EXCEPTION, info, 168)
                }
                Part::Modules(modules) => {
                    let (data, size) = module_list(rva, modules);
                    (MODULE_LIST, data, size)
                }
                Part::Other(kind, size) => (*kind, vec![0xAB; *size], *size as u32),
                Part::Raw(kind, data, size) => (*kind, data.clone(), *size),
            };
            let entry = directory + DIRECTORY_ENTRY * n;
            out[entry..entry + 4].copy_from_slice(&kind.to_le_bytes());
            out[entry + 4..entry + 8].copy_from_slice(&size.to_le_bytes());
            out[entry + 8..entry + 12].copy_from_slice(&rva.to_le_bytes());
            out.extend(data);
        }
        out
    }

    /// A module list at `rva`, with each module's name after the list, as
    /// Windows writes them. The size covers the list alone.
    fn module_list(rva: u32, modules: &[ModuleSpec]) -> (Vec<u8>, u32) {
        let size = 4 + modules.len() * MODULE_SIZE;
        let mut list = vec![0; size];
        list[0..4].copy_from_slice(&(modules.len() as u32).to_le_bytes());
        let mut names = Vec::new();
        for (n, (base, image, version, name)) in modules.iter().enumerate() {
            let entry = 4 + n * MODULE_SIZE;
            list[entry..entry + 8].copy_from_slice(&base.to_le_bytes());
            list[entry + 8..entry + 12].copy_from_slice(&image.to_le_bytes());
            let name_rva = rva + (size + names.len()) as u32;
            list[entry + 20..entry + 24].copy_from_slice(&name_rva.to_le_bytes());
            if let Some([a, b, c, d]) = version {
                list[entry + 24..entry + 28].copy_from_slice(&VERSION_SIGNATURE.to_le_bytes());
                let high = (u32::from(*a) << 16) | u32::from(*b);
                let low = (u32::from(*c) << 16) | u32::from(*d);
                list[entry + 32..entry + 36].copy_from_slice(&high.to_le_bytes());
                list[entry + 36..entry + 40].copy_from_slice(&low.to_le_bytes());
            }
            let text: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            names.extend_from_slice(&(text.len() as u32).to_le_bytes());
            names.extend(text);
            names.extend_from_slice(&[0, 0]);
        }
        list.extend(names);
        (list, size as u32)
    }

    fn crash() -> Vec<u8> {
        dump_of(
            1_765_450_000,
            &[
                Part::System,
                Part::Misc {
                    id: 4180,
                    started: 1_765_449_000,
                },
                Part::Exception {
                    thread: 7712,
                    code: 0xC000_0005,
                    address: 0x7FF6_1001_A2B3,
                    parameters: vec![0, 0x10],
                },
                Part::Modules(vec![
                    (
                        0x7FF6_0000_0000,
                        0x10_0000,
                        Some([1, 0, 0, 0]),
                        r"C:\Program Files\Contoso\contoso.exe",
                    ),
                    (
                        0x7FF6_1000_0000,
                        0x20_0000,
                        Some([2, 4, 1, 0]),
                        r"C:\Program Files\Contoso\contoso.dll",
                    ),
                    (
                        0x7FFE_0000_0000,
                        0x1F_0000,
                        None,
                        r"C:\Windows\System32\ntdll.dll",
                    ),
                ]),
            ],
        )
    }

    fn read(bytes: Vec<u8>) -> Result<Dump, DumpError> {
        Dump::read(Cursor::new(bytes))
    }

    #[test]
    fn reads_what_crashed_and_where() {
        let dump = read(crash()).unwrap();
        assert_eq!(dump.written, Some(1_765_450_000));
        assert_eq!(
            dump.system,
            Some(System {
                architecture: 9,
                processors: 16,
                product_type: 1,
                major: 10,
                minor: 0,
                build: 26100,
            })
        );
        let system = dump.system.unwrap();
        assert_eq!(system.architecture_name(), Some("x64"));
        assert_eq!(system.product_name(), Some("workstation"));
        assert_eq!(
            dump.process,
            Some(Process {
                id: Some(4180),
                started: Some(1_765_449_000)
            })
        );
        let exception = dump.exception.as_ref().unwrap();
        assert_eq!(
            (exception.thread, exception.code, exception.address),
            (7712, 0xC000_0005, 0x7FF6_1001_A2B3)
        );
        assert_eq!(exception.parameters, vec![0, 0x10]);
        assert_eq!(dump.modules.len(), 3);
        let crashed = dump.module_at(exception.address).unwrap();
        assert_eq!(crashed.file_name(), "contoso.dll");
        assert_eq!(crashed.version_text().as_deref(), Some("2.4.1.0"));
        assert_eq!(dump.modules[2].version, None);
        assert_eq!(dump.program().unwrap().file_name(), "contoso.exe");
        assert!(dump.unreadable.is_empty());
    }

    #[test]
    fn a_dump_taken_while_running_has_no_exception() {
        let dump = read(dump_of(1, &[Part::System])).unwrap();
        assert_eq!(dump.exception, None);
        assert!(dump.modules.is_empty());
        assert_eq!(dump.program(), None);
    }

    #[test]
    fn other_files_are_not_dumps() {
        for bytes in [&b""[..], b"MDM", b"hello, world", b"PAGE"] {
            assert!(matches!(read(bytes.to_vec()), Err(DumpError::NotADump)));
        }
    }

    #[test]
    fn blue_screen_dumps_say_so() {
        for signature in BLUE_SCREEN {
            let mut bytes = signature.to_vec();
            bytes.resize(4096, 0);
            assert!(matches!(read(bytes), Err(DumpError::BlueScreen)));
        }
    }

    #[test]
    fn a_cut_short_header_is_damaged() {
        let mut bytes = crash();
        bytes.truncate(20);
        assert!(matches!(read(bytes), Err(DumpError::Damaged(_))));
    }

    #[test]
    fn too_many_parts_is_damaged() {
        let mut bytes = crash();
        bytes[8..12].copy_from_slice(&(MAX_STREAMS + 1).to_le_bytes());
        assert!(matches!(read(bytes), Err(DumpError::Damaged(_))));
    }

    #[test]
    fn a_damaged_part_is_left_out_and_the_rest_read() {
        // A module list that says it has a million modules in 4 bytes.
        let bytes = dump_of(
            1,
            &[
                Part::System,
                Part::Raw(MODULE_LIST, 1_000_000u32.to_le_bytes().to_vec(), 4),
            ],
        );
        let dump = read(bytes).unwrap();
        assert!(dump.system.is_some());
        assert!(dump.modules.is_empty());
        assert_eq!(dump.unreadable.len(), 1);
        assert_eq!(dump.unreadable[0].0, "module list");
    }

    #[test]
    fn a_part_past_the_end_is_left_out() {
        let mut bytes = crash();
        // The exception is the third entry in the directory.
        let rva = 32 + DIRECTORY_ENTRY * 2 + 8;
        bytes[rva..rva + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let dump = read(bytes).unwrap();
        assert_eq!(dump.exception, None);
        assert_eq!(dump.unreadable, vec![("exception", PAST_END)]);
        assert_eq!(dump.modules.len(), 3);
    }

    #[test]
    fn a_module_list_with_padding_is_read() {
        let (list, size) = module_list(0, &[(0x1000, 0x100, None, "a.exe")]);
        // The same module, after 4 bytes of padding, with its name moved
        // along to match.
        let rva = 32 + DIRECTORY_ENTRY as u32;
        let mut padded = list[..4].to_vec();
        padded.extend_from_slice(&[0; 4]);
        let mut entry = list[4..size as usize].to_vec();
        let name_rva = rva + size + 4;
        entry[20..24].copy_from_slice(&name_rva.to_le_bytes());
        padded.extend(entry);
        padded.extend_from_slice(&list[size as usize..]);
        let dump = read(dump_of(1, &[Part::Raw(MODULE_LIST, padded, size + 4)])).unwrap();
        assert_eq!(dump.modules.len(), 1);
        assert_eq!(dump.modules[0].base, 0x1000);
        assert_eq!(dump.modules[0].name, "a.exe");
    }

    #[test]
    fn names_never_hold_control_characters() {
        let bytes = dump_of(
            1,
            &[Part::Modules(vec![(
                0,
                1,
                None,
                "evil\n\u{1D}\u{1E}\tname.dll",
            )])],
        );
        let dump = read(bytes).unwrap();
        assert!(!dump.modules[0].name.chars().any(char::is_control));
        assert!(dump.modules[0].name.ends_with("name.dll"));
    }

    #[test]
    fn a_name_past_the_end_is_empty() {
        let mut bytes = dump_of(1, &[Part::Modules(vec![(0, 1, None, "a.dll")])]);
        let entry = 32 + DIRECTORY_ENTRY + 4;
        bytes[entry + 20..entry + 24].copy_from_slice(&u32::MAX.to_le_bytes());
        let dump = read(bytes).unwrap();
        assert_eq!(dump.modules[0].name, "");
        assert_eq!(dump.modules[0].file_name(), "");
    }

    #[test]
    fn names_far_apart_are_read_one_at_a_time() {
        let mut bytes = dump_of(
            1,
            &[Part::Modules(vec![
                (0, 1, None, "a.dll"),
                (2, 1, None, "b.dll"),
            ])],
        );
        // Move b.dll's name to past NAME_SPAN.
        let name = "far.dll"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let far = bytes.len() + NAME_SPAN as usize + 1024;
        bytes.resize(far, 0);
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend(name);
        let entry = 32 + DIRECTORY_ENTRY + 4 + MODULE_SIZE;
        bytes[entry + 20..entry + 24].copy_from_slice(&(far as u32).to_le_bytes());
        let dump = read(bytes).unwrap();
        assert_eq!(dump.modules[0].name, "a.dll");
        assert_eq!(dump.modules[1].name, "far.dll");
    }

    #[test]
    fn modules_past_the_cap_are_counted_not_read() {
        let count = MAX_MODULES + 5;
        let mut data = vec![0; 4 + count * MODULE_SIZE + 8];
        data[0..4].copy_from_slice(&(count as u32).to_le_bytes());
        let size = (4 + count * MODULE_SIZE) as u32;
        let dump = read(dump_of(1, &[Part::Raw(MODULE_LIST, data, size)])).unwrap();
        assert_eq!(dump.modules.len(), MAX_MODULES);
        assert_eq!(dump.modules_left_out, 5);
    }

    /// Counts the bytes read, to show memory is never read.
    struct Counted {
        inner: Cursor<Vec<u8>>,
        read: usize,
    }

    impl Read for Counted {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buffer)?;
            self.read += read;
            Ok(read)
        }
    }

    impl Seek for Counted {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn the_programs_memory_is_never_read() {
        // A memory list of 4 MiB, as a full dump would have.
        let parts = [
            Part::System,
            Part::Other(9, 4 << 20),
            Part::Modules(vec![(0, 1, None, "a.exe")]),
        ];
        let mut counted = Counted {
            inner: Cursor::new(dump_of(1, &parts)),
            read: 0,
        };
        let dump = Dump::read(&mut counted).unwrap();
        assert_eq!(dump.modules.len(), 1);
        // The names are read in one block, up to the longest a name can be.
        assert!(counted.read < 10_000, "read {} bytes", counted.read);
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(DumpError::NotADump.to_string(), "it isn't a crash dump");
        assert_eq!(
            DumpError::Damaged(PAST_END).to_string(),
            "it's damaged: a part of it runs past the end of the file"
        );
    }

    proptest! {
        /// Any bytes, and any dump with bytes changed, read to an answer or
        /// an error, never a panic, and names never hold control characters.
        #[test]
        fn any_bytes_are_read_safely(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
            check(bytes);
        }

        #[test]
        fn a_changed_dump_is_read_safely(
            changes in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..12),
        ) {
            let mut bytes = crash();
            let len = bytes.len();
            for (at, value) in changes {
                bytes[at % len] = value;
            }
            check(bytes);
        }
    }

    fn check(bytes: Vec<u8>) {
        if let Ok(dump) = read(bytes) {
            assert!(dump.modules.len() <= MAX_MODULES);
            for module in &dump.modules {
                assert!(!module.name.chars().any(char::is_control));
                let _ = module.file_name();
            }
            if let Some(exception) = &dump.exception {
                assert!(exception.parameters.len() <= MAX_PARAMETERS);
                let _ = dump.module_at(exception.address);
            }
        }
    }
}
