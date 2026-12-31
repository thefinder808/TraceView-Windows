//! `tracevieww.exe`: opens the viewer with no console window.
//!
//! `traceview.exe` is a console program, so shells and AI agents wait for its
//! commands. Windows older than 11 24H2 shows a console window for a moment
//! when one is started from Explorer. This is a windowed program, which gets
//! no console, and all it does is start the `traceview.exe` in its own folder
//! without one, passing on what it was given. The Start menu shortcut and
//! registered file types open this, and everything else runs `traceview.exe`.

#![forbid(unsafe_code)]
#![windows_subsystem = "windows"]

use std::process::ExitCode;

fn main() -> ExitCode {
    let viewer = std::env::current_exe()
        .ok()
        .and_then(|this| Some(this.parent()?.join("traceview.exe")));
    let Some(viewer) = viewer else {
        tv_platform::show_error("TraceView couldn't start, as it couldn't find its own folder.");
        return ExitCode::FAILURE;
    };
    match tv_platform::start_viewer(&viewer) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tv_platform::show_error(&format!(
                "TraceView couldn't start {}: {error}",
                viewer.display()
            ));
            ExitCode::FAILURE
        }
    }
}
