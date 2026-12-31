//! The viewer. Almost everything lives in `workspace` and the modules under it,
//! which need no window, so most of it can be tested without a display. `app`
//! only connects the workspace to the window and renderer.

mod accessibility;
mod alerts;
mod app;
#[cfg(feature = "bench")]
mod bench;
mod columns;
mod columns_panel;
mod command_palette;
mod computer;
mod details;
mod export;
mod fonts;
mod fonts_panel;
mod formats_panel;
mod history;
mod home;
mod keymap;
mod layouts;
mod log_view;
mod lookup;
mod overview;
pub(crate) mod places;
mod reload;
mod row_cache;
mod rules;
mod rules_panel;
mod search;
mod settings;
mod shortcut_panel;
mod sidebar;
#[cfg(test)]
mod snapshots;
mod tab;
mod themes;
mod themes_panel;
mod watch;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tv_engine::CustomFormat;
use tv_platform::{prepare_console_for_gui, ConsoleOutcome, WindowOptions};

/// The custom log formats in the saved settings, so the command line reads
/// logs as the window does. A missing or broken settings file gives none.
pub fn saved_formats() -> Vec<Arc<CustomFormat>> {
    settings::location()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| settings::parse(&text).ok())
        .map(|saved| settings::compile_formats(&saved.formats))
        .unwrap_or_default()
}

/// Noise lists: the kinds of row hidden in the window, by log name.
pub type NoiseLists = std::collections::BTreeMap<String, Vec<String>>;

/// The noise lists in the saved settings, so the command line's
/// `--hide-noise` hides what the window does. A missing or broken settings
/// file gives none.
pub fn saved_noise() -> NoiseLists {
    settings::location()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| settings::parse(&text).ok())
        .map(|saved| {
            let mut lists = saved.noise;
            for (key, hidden) in saved.agent_noise {
                let list = lists.entry(key).or_default();
                list.extend(hidden);
                list.sort();
                list.dedup();
            }
            lists
        })
        .unwrap_or_default()
}

/// A kind of row hidden as noise, for `traceview noise list`.
pub struct HiddenKind {
    /// The name its log's list is kept under, such as `wuahandler.log`.
    pub log: String,
    pub template: String,
    /// Whether an AI agent hid it, rather than the window.
    pub by_agent: bool,
}

/// Every kind of row hidden as noise, the window's first, by log.
pub fn hidden_kinds() -> Result<Vec<HiddenKind>, String> {
    let saved = settings::read_saved()?;
    let kinds = |lists: &NoiseLists, by_agent: bool| -> Vec<HiddenKind> {
        lists
            .iter()
            .flat_map(|(log, hidden)| {
                hidden.iter().map(move |template| HiddenKind {
                    log: log.clone(),
                    template: template.clone(),
                    by_agent,
                })
            })
            .collect()
    };
    let mut all = kinds(&saved.noise, false);
    all.extend(kinds(&saved.agent_noise, true));
    all.sort_by(|a, b| a.log.cmp(&b.log).then(a.by_agent.cmp(&b.by_agent)));
    Ok(all)
}

/// Hides a kind of row for an AI agent, in the saved settings, marked as the
/// agent's. Returns false if it was hidden already. A window that's open
/// loads the change, as it loads any edit.
pub fn hide_for_agent(log_name: &str, template: &str) -> Result<bool, String> {
    settings::change_saved(|saved| saved.hide_by_agent(log_name, template))
}

/// Shows again a kind of row an AI agent hid. Returns false if no agent hid
/// it.
pub fn unhide_for_agent(log_name: &str, template: &str) -> Result<bool, String> {
    settings::change_saved(|saved| Ok(saved.unhide_by_agent(log_name, template)))
}

/// The name a log's noise list is kept under, from a name as typed.
pub fn noise_key_for_name(name: &str) -> String {
    settings::noise_key_for_name(name)
}

/// The kinds of row the noise lists hide in any of these logs.
pub fn noise_for(lists: &NoiseLists, logs: &[PathBuf]) -> Vec<String> {
    settings::hidden_in(lists, logs)
}

fn window_options() -> WindowOptions {
    WindowOptions {
        title: "TraceView".to_string(),
        width: 1200.0,
        height: 760.0,
        pixels: false,
    }
}

/// Whether a log opens in the window already open, as the settings say. A
/// missing or broken settings file means it does.
fn opens_in_tabs() -> bool {
    settings::read_saved().map_or(true, |saved| saved.open_in_tabs)
}

/// Opens the window, or hands the path to one that's already open.
pub fn run(path: Option<PathBuf>) -> ExitCode {
    if prepare_console_for_gui() == ConsoleOutcome::Relaunched {
        return ExitCode::SUCCESS;
    }
    // Held until this window is ready, so logs opened together share it.
    let mut turn = None;
    if let Some(path) = path.as_deref().filter(|_| opens_in_tabs()) {
        turn = Some(tv_platform::Turn::wait());
        if tv_platform::open_in_running_window(path) {
            return ExitCode::SUCCESS;
        }
    }
    let result = tv_platform::run(&window_options(), turn, |context| {
        app::App::create(context, path, None).map(|app| Box::new(app) as _)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tv_platform::show_error(&format!("TraceView couldn't start: {error}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "bench")]
pub fn run_bench(args: &[String]) -> ExitCode {
    let Some(options) = bench::Options::parse(args) else {
        eprintln!(
            "usage: traceview --gui-bench <report.json> [log] [--frames N] [--launch-only] [--window WxH] [--presentation warp|hardware|software]"
        );
        return ExitCode::from(2);
    };
    if prepare_console_for_gui() == ConsoleOutcome::Relaunched {
        return ExitCode::SUCCESS;
    }
    let window = WindowOptions {
        width: options.window.0,
        height: options.window.1,
        pixels: true,
        ..window_options()
    };
    let path = options.log.clone();
    let report = options.report.clone();
    let result = tv_platform::run(&window, None, |context| {
        app::App::create(context, path, Some(options)).map(|app| Box::new(app) as _)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = std::fs::write(report.with_extension("err"), error.to_string());
            ExitCode::FAILURE
        }
    }
}
