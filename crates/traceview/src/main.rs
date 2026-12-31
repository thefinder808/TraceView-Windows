//! `traceview`: one EXE with several front ends over the same engine. Subcommands
//! run the headless CLI. Otherwise it opens the viewer.

#![forbid(unsafe_code)]

mod cli;
mod dumps;
mod events;
mod gui;
mod setup;
mod symptoms;
mod updates;
mod zipped;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Logs written in UTC, such as IIS's, are shown in this PC's time zone,
    // so they line up with other logs.
    tv_engine::time::set_local_zone(tv_engine::time::LocalZone {
        offset_at: tv_platform::time_zone::offset_at,
        key: tv_platform::time_zone::key(),
    });

    #[cfg(feature = "bench")]
    if args.first().is_some_and(|arg| arg == "--gui-bench") {
        return gui::run_bench(&args[1..]);
    }

    // Setup says what it will change and asks first, so it's left to do any
    // update to the skills and the launcher itself.
    if args.first().is_none_or(|command| command != "setup") {
        setup::refresh();
    }

    match args.as_slice() {
        [] => gui::run(None),
        [path] if !path.starts_with('-') && !cli::is_command(path) => {
            let path = PathBuf::from(path);
            if path.exists() {
                gui::run(Some(path))
            } else {
                // A typo in a shell should say so, not open a window.
                cli::run(args.into_iter())
            }
        }
        _ => cli::run(args.into_iter()),
    }
}
