//! Starts the viewer for `tracevieww.exe`, the small windowed program that
//! the Start menu shortcut and registered file types open.
//!
//! `traceview.exe` is a console program, so that shells and AI agents wait
//! for its commands and read its exit codes. Windows older than 11 24H2 opens
//! a console window for a console program started from Explorer, which shows
//! for a moment before the viewer can close it. Started from here it's given
//! no console at all, so there's nothing to show.
//!
//! A release's `traceview.exe` carries `tracevieww.exe` inside it, as
//! resource data, so that one copied EXE can install both. Reading it back
//! out is here too.

use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LoadResource, LockResource, SizeofResource,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetStartupInfoW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTF_TITLEISAPPID,
    STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

/// Names TraceView to the taskbar. A viewer started from `tracevieww.exe`
/// runs as `traceview.exe`, and the taskbar tells programs apart by their
/// EXE, so without a name of its own the window wouldn't be taken for the
/// shortcut that opened it: a pinned TraceView would get a second button.
/// The Start menu shortcut carries the same name.
pub const APP_ID: &str = "NathanielGraham.TraceView";

/// The longest command line Windows takes, in UTF-16 units, ending zero
/// included.
const LONGEST: usize = 32_767;

/// Resource data, as Windows numbers the kinds of resource. Windows takes a
/// small number in place of a name's address, for both of these.
const RT_RCDATA: PCWSTR = PCWSTR(std::ptr::without_provenance(10));
/// Which resource of `traceview.exe` holds `tracevieww.exe`. Packaging a
/// release adds it, in `scripts/build-release.ps1`, which uses this number
/// too.
const LAUNCHER_RESOURCE: PCWSTR = PCWSTR(std::ptr::without_provenance(1));

/// The `tracevieww.exe` this EXE carries, so that one copied EXE can still
/// install both. A release's packaging puts it in once it's signed, so a
/// build from source has none.
pub fn embedded_launcher() -> Option<&'static [u8]> {
    // SAFETY: a resource of this process's own EXE stays mapped, and is
    // never written to, for as long as the process runs, and the length is
    // the one Windows gives for it.
    unsafe {
        let found = FindResourceW(None, LAUNCHER_RESOURCE, RT_RCDATA);
        if found.is_invalid() {
            return None;
        }
        let length = SizeofResource(None, found) as usize;
        let data = LockResource(LoadResource(None, found).ok()?);
        (!data.is_null() && length > 0)
            .then(|| std::slice::from_raw_parts(data.cast::<u8>(), length))
    }
}

const QUOTE: u16 = b'"' as u16;
const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;

/// What follows the program's name on a command line, exactly as written.
/// Windows ends the name at the first space or tab outside quotes, and
/// reads no escapes in it.
fn arguments(command_line: &[u16]) -> &[u16] {
    let mut quoted = false;
    let name_ends = command_line
        .iter()
        .position(|&unit| {
            if unit == QUOTE {
                quoted = !quoted;
            }
            !quoted && (unit == SPACE || unit == TAB)
        })
        .unwrap_or(command_line.len());
    let rest = &command_line[name_ends..];
    let starts = rest
        .iter()
        .position(|&unit| unit != SPACE && unit != TAB)
        .unwrap_or(rest.len());
    &rest[starts..]
}

/// The command line that starts `viewer` with `arguments`, ending in zero.
/// The arguments are passed on as they came rather than split and quoted
/// again, so the viewer reads exactly what this program was given.
fn command_line(viewer: &Path, arguments: &[u16]) -> Vec<u16> {
    let mut line = vec![QUOTE];
    line.extend(viewer.as_os_str().encode_wide());
    line.push(QUOTE);
    if !arguments.is_empty() {
        line.push(SPACE);
        line.extend_from_slice(arguments);
    }
    line.push(0);
    line
}

/// This process's own command line.
fn own_command_line() -> Vec<u16> {
    // SAFETY: Windows keeps the command line, ending in zero, for as long as
    // the process lives, and it's copied before anything else can run.
    unsafe { GetCommandLineW().as_wide().to_vec() }
}

/// Starts `viewer` with this process's arguments and no console, and
/// returns without waiting for it. It gets this process's place in front,
/// its folder, and how its shortcut said to show the window.
pub fn start_viewer(viewer: &Path) -> io::Result<()> {
    let application: Vec<u16> = viewer.as_os_str().encode_wide().chain([0]).collect();
    let mut line = command_line(viewer, arguments(&own_command_line()));
    if line.len() > LONGEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the command line is too long",
        ));
    }
    let mut app_id: Vec<u16> = APP_ID.encode_utf16().chain([0]).collect();
    let mut ours = STARTUPINFOW::default();
    // SAFETY: the struct is a local, which Windows only fills in.
    unsafe { GetStartupInfoW(&mut ours) };
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpTitle: PWSTR(app_id.as_mut_ptr()),
        dwFlags: STARTF_TITLEISAPPID | (ours.dwFlags & STARTF_USESHOWWINDOW),
        wShowWindow: ours.wShowWindow,
        ..Default::default()
    };
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: every string ends in zero and outlives the call, the command
    // line is a buffer Windows may write to, and both handles returned are
    // closed.
    unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            DETACHED_PROCESS,
            None,
            None,
            &startup,
            &mut started,
        )?;
        // The person started this process, so it may let the viewer, or the
        // window the viewer hands a log to, come forward.
        let _ = AllowSetForegroundWindow(started.dwProcessId);
        let _ = CloseHandle(started.hThread);
        let _ = CloseHandle(started.hProcess);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn arguments_of(line: &str) -> String {
        String::from_utf16(arguments(&wide(line))).unwrap()
    }

    #[test]
    fn arguments_are_what_follows_the_programs_name() {
        let name = r#""C:\Program Files\TraceView\tracevieww.exe""#;
        assert_eq!(arguments_of(name), "");
        assert_eq!(arguments_of(&format!("{name}  ")), "");
        assert_eq!(
            arguments_of(&format!(r#"{name} "C:\Logs\a b.log""#)),
            r#""C:\Logs\a b.log""#
        );
        assert_eq!(arguments_of("tracevieww.exe\tC:\\a.log"), r"C:\a.log");
        assert_eq!(arguments_of("tracevieww"), "");
        assert_eq!(arguments_of(""), "");
        // A name quoted only in part ends at the first space outside quotes.
        assert_eq!(
            arguments_of(r#"C:\"Program Files"\tracevieww.exe a.log"#),
            "a.log"
        );
    }

    #[test]
    fn arguments_are_passed_on_as_written() {
        // Quotes, doubled backslashes and spaces between arguments all stay,
        // so the viewer splits them exactly as it would have.
        let rest = r#""C:\Logs\a b\"  --text "say \"hi\""   C:\x\\"#;
        assert_eq!(arguments_of(&format!("tracevieww.exe {rest}")), rest);
        assert_eq!(arguments_of("t.exe größe 日本.log"), "größe 日本.log");
    }

    #[test]
    fn the_viewers_command_line_quotes_its_path() {
        let viewer = Path::new(r"C:\Program Files\TraceView\traceview.exe");
        let line = |arguments: &str| {
            let line = command_line(viewer, &wide(arguments));
            assert_eq!(line.last(), Some(&0));
            String::from_utf16(&line[..line.len() - 1]).unwrap()
        };
        assert_eq!(line(""), r#""C:\Program Files\TraceView\traceview.exe""#);
        assert_eq!(
            line(r#""C:\Logs\a b.log""#),
            r#""C:\Program Files\TraceView\traceview.exe" "C:\Logs\a b.log""#
        );
    }

    #[test]
    fn a_build_from_source_carries_no_launcher() {
        // Only a release's packaging adds one, and a test program isn't one.
        assert_eq!(embedded_launcher(), None);
    }

    #[test]
    fn a_viewer_that_isnt_there_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(start_viewer(&dir.path().join("traceview.exe")).is_err());
    }
}
