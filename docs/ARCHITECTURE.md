# Architecture

TraceView for Windows is a fast, customizable log viewer in the spirit of CMTrace. It's the Windows counterpart to the [macOS TraceView](https://github.com/thefinder808/TraceView), and it shares that app's behavior and spec but not its code.

**Status:** the engine, headless CLI and foundations of the GUI are built (milestones 1 and 2). The GUI opens a log and shows it in a fast, accessible grid, but it has no live tail, search or tabs yet. The stack was agreed on 2026-10-30, and the evidence for it is in [spike-results.md](spike-results.md). WinPE is out of scope for v1, because logs from WinPE are normally moved elsewhere to read. It can be revisited for v2, and a GDI renderer might be needed then.

## Goals, in priority order

1. **Never make someone wait.** Instant launch, multi-gigabyte files, no UI stalls.
2. **Run anywhere an admin needs it.** One copyable EXE, with no installer or runtime, and usable over RDP and on VMs with no GPU.
3. **Be very customizable.** Themes, columns, highlight rules and parsers.
4. **Never get in the way of the system being diagnosed.** Opening a log must not affect the app writing it.

## Layout

```
crates/
  engine/       tv-engine: all log logic, with no UI dependency and no unsafe code
    reader.rs     positional file reads and change detection
    encoding.rs   UTF-8, UTF-16 and Windows-1252 handling
    level.rs      severity levels and the keyword fallback
    time.rs       timestamp parsing
    parse.rs      splits one row into fields, for every supported format, and finds the hint
                  some plain formats give in their first lines, such as a #Fields line
    custom.rs     formats defined by a regex, and choosing one for a file
    dumps.rs      crash dumps: what crashed and where, and the loaded modules, read from a .dmp file
    index.rs      parallel scan into compact per-row arrays
    cache.rs      on-disk index cache
    file.rs       an open log: row reading, and live refresh split into prepare and apply
    query.rs      search, with serializable query and result types
    merge.rs      the merged timeline of several logs
    overview.rs   counts by level and over time, for the severity chips and histogram
    summary.rs    severity counts, repeated message patterns, error spikes, gaps
    activity.rs   when logs had rows, and the gaps of a day or more between, such as a PC that was off
    examples/     gen_log (test data), evict_cache (cold-disk testing)
    tests/        robustness (random input), perf_budgets (speed limits)
  tv-ui/        our toolkit: geometry, the Canvas interface, theme tokens and seven themes, input,
                scroll bar, text field, menu bar, context menu, tab bar, list view, splitter, chip bar,
                command palette with fuzzy matching. No unsafe, no Windows
  tv-render/    Canvas on Direct2D and DirectWrite, through a flip-model swap chain on WARP
  tv-platform/  Win32: window, message loop, input, DPI, clipboard, dialogs, UI Automation, console handling,
                contrast themes, per-user file type registration, the user's PATH (user_path.rs),
                and the time zone's offset at a moment, for logs written in UTC (time_zone.rs).
                handoff.rs opens a log in the window already open, for a second process
                drives.rs finds the share a drive letter is mapped to, so tabs can name its machine.
                shortcuts.rs makes and reads Start menu shortcuts, with IShellLinkW
                notify.rs shows notifications through the notification area and flashes the
                taskbar button, for watched logs
                events.rs reads event logs with Windows' event log API (wevtapi)
                updates.rs downloads with WinHTTP, hashes with BCrypt and checks signatures with
                WinVerifyTrust, for auto-updates
                The window class asks for double-clicks, which reach the app as a press and then a
                DoubleClick event, so code that only wants presses sees every one
  tv-errors/    Error Lookup: finds codes in text and asks Windows what they mean. Its only unsafe code is in messages.rs.
                names.rs holds Windows Update and Delivery Optimization code names, written by scripts/code-names.ps1
                cbs_names.rs holds servicing (CBS and PSFX) code names, from Microsoft Learn
                explained.rs holds short explanations, in TraceView's own words, of common ConfigMgr and
                servicing codes nothing on the PC explains
  traceview/    the EXE. No unsafe
    cli.rs        query, summarize, trace, lookup and setup
    cli/          coverage.rs: --last, missing logs and inventory
                  agent.rs: --format agent and --budget
                  compare.rs: a PC with a problem beside a healthy one
    symptoms.rs   summarize --symptoms: signs of trouble ConfigMgr logs at info level
    setup.rs      installs TraceView, or sets it up for AI agents, for the command line, the
                  Tools menu and the start page, and takes both back
    updates.rs    auto-updates: checks GitHub, checks a download and swaps it in
    events.rs     event logs: writes a .evtx file or named log as rows the engine reads
    dumps.rs      crash dumps: writes a .dmp file's summary as rows the engine reads
    gui/          app (connects the window and renderer to the workspace)
                  workspace (menus, tabs, focus, layout, input routing, and the
                  find and pause buttons, which run the same commands as F3,
                  Shift+F3 and Ctrl+U, and the × that clears the filter or find
                  box, drawn in room the text field keeps clear with set_trailing)
                  tab (one log or a merged set: filter, find, details, live tail)
                  log_view (grid), row_cache (background row loading), details (pane under the grid)
                  search (filter syntax, and matches kept current as logs grow), watch (live tail)
                  sidebar and places (open tabs, bookmarks, nearby logs, Windows log folders, recent logs)
                  computer (Open computer: what to offer for a PC's name, and reaching for its logs)
                  home (the start page, and a folder's logs with their error counts)
                  overview (severity chips and histogram), command_palette (Ctrl+K, Go to row, presets)
                  rules (highlight rules) and rules_panel (their editor, Ctrl+H)
                  columns (per-format column layouts) and columns_panel (their editor)
                  fonts (fonts, sizes and row spacing) and fonts_panel (their editor)
                  keymap (shortcuts) and shortcut_panel (waits for a new one's keys)
                  formats_panel (the log formats editor)
                  themes (theme files) and themes_panel (the theme editor)
                  layouts (named arrangements of panes), reload (live reload of edited files)
                  settings (traceview.toml), export (CSV)
                  lookup (Error Lookup panel), accessibility (screen reader tree)
                  snapshots (whole-window pixel tests), bench (scripted checks, feature-gated)
  d2d-probe/    an earlier grid, kept only for run-presentation-test.ps1
fuzz/           coverage-guided fuzz targets, run on Linux in CI
scripts/        check-perf.ps1 (engine budgets), check-gui-perf.ps1 (GUI budgets),
                check-gui.ps1 (end to end), run-presentation-test.ps1 (RDP delivery),
                make-icon.ps1 (the icon, from the Mac app's), third-party-notices.ps1,
                build-release.ps1 (release zips, which release.yml signs)
licenses/       license files for crates published without them
docs/images/    README screenshots, drawn by the snapshot tests
LICENSE, THIRD-PARTY-NOTICES.txt, deny.toml (license and advisory rules)
CHANGELOG.md, SECURITY.md (how to report a vulnerability)
```

The design for the GUI, and how it was measured, is in [GUI-DESIGN.md](GUI-DESIGN.md).

## How a log is opened

0. A log of 16 MiB or less, as nearly every ConfigMgr log is, is read whole in one read, and every step below works from that copy (`reader::Source::Bytes`). A slow network share then answers once: opening an 845 KB log on a share took 1 read, where it took 5 reads and 16% more bytes. The copy is dropped once the log is open.
1. Read the start of the file to find its encoding and format.
2. Look for a cached index:
   - **Hit:** path, size and modified time all match, so it's used as is.
   - **Extended:** the file grew and its fingerprint still matches, so only new rows are scanned.
   - **Miss:** anything else, including any damage to the entry, causes a full scan.
3. Otherwise split the file into 16 MiB chunks and scan them in parallel. The chunk holding a row's first byte owns that row, so rows can safely span chunks. A blank line, holding only spaces and line breaks, starts no row: it's part of the row before it, so logs that put a blank line between entries, as some Windows setup logs do, or end their lines with a line feed before the carriage return, don't show an empty row after each. Blank lines at the start of a file belong to no row. A chunk reads 1 MiB past its end, so a row it sees only blanks of, as after more than a megabyte of spaces, is read on to its end, a block at a time, before it's called blank. Otherwise the text after the blanks would join the row before, or belong to no row, depending on where the chunks fell.
4. Store 10 bytes per row in three compact arrays: a 5-byte file offset (up to 1 TiB), a severity byte, and a 4-byte timestamp. Row text stays on disk.
5. Parse fields only when a row is displayed, searched or summarized.

## Key rules

**File access.** The engine uses positional reads, never memory maps. While a file is mapped, a writer can't truncate or shrink it (OS error 1224), and a viewer must not break the app writing a log. A test enforces this. Reads were also about 40% faster than mapping on a cold disk, though warm text searches are about twice as slow because bytes get copied. A log's fingerprint, which tells one that grew from one that was replaced, hashes its first 8 KiB and the 4 KiB before its old end. Live tail reads it on every refresh, so it's kept small for logs on slow network shares.

**Rows.** A row is a line in plain logs and a whole `<![LOG[...]LOG]!>` entry in SCCM logs, because SCCM messages can span lines. An SCCM row number can therefore differ from a text editor's line number, so results also report the byte offset.

**Hints.** Each row is read on its own, so indexing can split a file into chunks and read them in parallel. A few plain formats only say how to read their rows in their first lines, so `parse::hint_for` looks at the start of the file once when it opens, and `ParseContext.hint` carries what it finds. A Windows Installer log's rows give only a time of day, so they take the date logging started, or the day after for a time before that. A PowerShell transcript's error records are marked as errors, which would be guesses in other logs. A `setupapi` log's `!!!` and `!` set the level rather than its words. A W3C log's `#Fields:` line says which column is which, and its rows are read by those columns. A W3C log that changes its fields partway, as when IIS's logging is reconfigured, is still read by its first `#Fields:` line. IIS's UTC times are shown in this PC's time zone, so they sort among other logs' local times: `tv-platform` asks Windows for the zone's offset at each moment, by its rules for that year, and the app hands that to the engine at startup, as the engine has no `unsafe` code. It's asked once per quarter hour of log time on each thread. The zone is part of such a log's cache key, so its index is rebuilt in another zone. A log made of several installs appended together still takes the first one's date.

**Encodings.** UTF-8 and UTF-16 (both byte orders, with or without a BOM) are recognized. UTF-16 rows split only on real newlines, never on a stray `0x0A` byte. Text that isn't valid UTF-8 displays as Windows-1252, though searches on those files only match ASCII reliably.

**Severity.** Structured levels win: SCCM's `type` attribute, or a stated `ERROR:` or `[WARN]`. Otherwise whole-word keywords decide, using the same lists as the Mac app. Two deliberate exceptions: CBS and DISM lines can be raised above their stated level, because CBS writes real failures at `Info`, and `setupapi` logs go by their `!!!` and `!` markers alone, as their settings include words such as `Error Control`. Severity comes from the first 64 KiB of a message, and from at most about 1 MiB of a row while indexing.

**Timestamps.** Stored as wall-clock time as the log wrote it. Time zones are read but not applied, so times only compare correctly within one zone. Formats with no year take it from the file's modified date. Merging relies on this, so files written in different time zones won't line up. Summaries read times from the index, which keeps no zones, so theirs have no offset, while query rows add the offset a row states. `summarize --machines` compares each PC's local times as text, so machines in different zones mix, which the README and `--help` say.

**Filtering.** The `regex` crate runs directly on bytes, in parallel, and guarantees linear-time matching, so a bad pattern can't hang the app. Level and time filters use only the index, with no file reads. Scans can be cancelled.

**Long rows.** Rows are read up to 1 MiB and results flag anything cut off, so one enormous row can't exhaust memory. Messages in results are capped at 4,096 characters.

**Live tail.** A watcher thread per file checks it every 250 ms by opening it and reading its size, which also works on network shares and on files a writer holds open, where change notifications are late or missing. It reads and indexes new rows itself (`prepare_refresh`), then the UI thread puts them in place (`apply_refresh`, about 15 µs) only if it can take the write lock at once. A search holding the log just delays the update to the next check, so the window never waits. The path is reopened on each change, so SCCM's rename-and-recreate rotation shows the new file. Filters and finds then search only the changed rows, and cached rows from the change on are dropped, with a generation number so a block read before the change is never stored after it.

**Merging.** A merged tab orders rows from several logs by time. A row with no time, or one earlier than the row before it, keeps its place after that row, so multi-line output and clock jumps stay together. Each merged row names its file and row, and the grid, filter, find, copy and details all work through that. When live tail changes a file, the timeline is merged again in the background.

**Error codes.** Messages come from Windows at run time through `FormatMessageW`: the system table, plus message tables in `ntdll.dll`, `winhttp.dll` and `qmgr.dll`, loaded as data from full System32 paths so none of their code runs. ConfigMgr codes use `srsresources.dll` from an installed console, which is never bundled. ConfigMgr and Windows Update codes also get text from `CMTrace.exe`, which ConfigMgr keeps in `%windir%\CCM` on clients and in its `tools` folder on site servers, or from a copy in TraceView's own folder, which is already trusted for its DLLs and portable settings. That message table is inside the program CMTrace embeds, where `FormatMessageW` can't reach it, so `resources.rs` reads it from the file's bytes in safe Rust, with every offset checked, and never loads or runs the file. It's in English, the only language CMTrace has. No message text is copied into TraceView, so Windows' text is in the user's language and matches their Windows. Codes Windows has no text for, such as Windows Update's, still show their hex, signed and facility forms.

**Settings.** One TOML file, `traceview.toml`, holds the theme, layout, recent logs, filter presets, bookmarks, highlight rules, column layouts, fonts, changed shortcuts, custom log formats, named layouts and noise lists. Themes are files of their own, beside it. It lives in `%APPDATA%\TraceView`, unless a `traceview.toml` sits beside the EXE, which makes that copy portable. It's read before the first frame, so the window opens in the right theme, again whenever it's edited elsewhere (see live reload), and saved on a background thread because `%APPDATA%` can be a network share. Each save writes a new file and swaps it in, so a crash never leaves half a file. A file with a mistake gives the defaults and a message, and it's never overwritten, so the mistake can be fixed by hand, and it loads as soon as it's fixed. Lists are capped, so a hand-edited or shared file can't make the menus unusable.

**Other PCs.** Open computer is the command palette in `Mode::Computer`, which lists what a PC of the name typed can have (`computer::offers`): the folders in `places::PLACES_ON_C`, joined to `\\name\c$`, and the sets in `places::LOG_SETS`, which `--logs` uses too. The palette keeps their order, so Enter opens the client's logs. Nothing is reached for until one is chosen. A PC that's off can take most of a minute to say so, so the window never waits for one: a folder is listed in the background, as any is, and `computer::Reaching` finds a set's logs, or whether a path on a share or mapped drive is a folder, on its own thread, then `Workspace::poll_reaching` opens them. A set asks for the share first, so a PC that's off is waited for once. Choosing something else on a PC drops a set still being looked for, so it can't open late over it. No credentials are asked for or kept.

**One window.** Windows starts a new process for each log double-clicked, so a process given a path first looks for a TraceView window, by its class, and sends it the full path in a `WM_COPYDATA` message (`tv-platform`'s `handoff.rs`). The window answers at once, opens the path as a dropped file, from a message of its own, and comes to the front, and the new process ends. Several logs opened together start several processes, so each takes a turn, through a named mutex, to find a window or open one, and one opening its window keeps its turn until that window can be handed logs. Only a window of the same sign-in (the token's `AuthenticationId`) is sent a path, as mapped drives belong to a sign-in, and an elevated window has another. A window that doesn't answer in 3 seconds, or is an older version's, is passed over, and the log gets its own window. Any program can send the message, so the window takes only a full path, and does no more with it than with a dropped file. The new process reads `open_in_tabs` from its own settings.

**Start page.** With no log open, or when a folder is opened, `home` takes the place of the panes below the tabs. It's the sidebar's list widget with two drawn buttons above it, rebuilt every frame from settings and the Windows folders the sidebar's background job found, with each folder's key logs that exist. A folder is listed on a background thread, then another thread opens its logs one at a time and counts errors and warnings from each index, sending each count as it's done. Dropping the folder, or opening another, stops the counting. The workspace routes all input below the tabs to the page while it shows, so the grid and boxes never see it.

**Severity chips and histogram.** Both cover the whole log and come from the index alone: counting 26.9M rows and a histogram takes about 17 ms. They're counted on a background thread when a log opens and at most once a second during live tail. Chips filter to one exact level, which the engine's query gained for them. The histogram places each untimed row at the time of the row before it, as merging does, so its buckets add up to the chip counts, and it keeps the shadows of earlier spikes as a live log's range stretches, as the Mac app does.

**Highlight rules.** A rule is filter box text, such as `download failed level:error`, with a color and a style: the whole row, or a marker beside the row number that leaves the severity color alone. Rules run in order and the first match wins. They're checked as the row cache reads rows, using the engine's matcher on one row at a time, so they never scan the log: 10 rules add about 0.1 ms per 128 rows read, on the cache's thread. Changing a rule re-reads only the rows on screen, and they keep their old colors until then, so nothing blanks out while a pattern is typed. Colors come from six per-theme palette entries (row, text and marker shades), and a test holds each one to contrast limits in every theme, including markers on CMTrace's red and yellow rows. Find matches and the selection draw over a rule's color.

**Columns.** Each format keeps its own list of columns in `traceview.toml`: Time, Level, Component, Thread, Source (the file an SCCM row names) and Message, each with an order, a width and whether it shows. A merged tab uses its first file's. Widths are in characters of the grid font, so they'll still fit when fonts become adjustable. The row number always comes first, because bookmark and rule markers sit beside it, and the message always shows. The last shown column runs to the grid's edge. The grid takes its columns from the workspace each frame, except during a header drag, when it keeps its own copy so the drag can preview live, and the result is saved when the mouse is released. A file with odd entries still gives every column once: unknown names are skipped, repeats ignored, widths clamped to 3–400, and anything left out goes at the end as it would by default. Copying rows and the screen reader's row text follow the shown columns in order, while CSV export always writes every field.

**Scrolling sideways.** The grid moves its columns left by a number of pixels, and the row numbers stay put. How far they can go is set by the widest text the last column has shown, measured with the real font after each frame's layout. Rows still on screen from the frame before keep their widths, so only rows that just came on screen are measured. The reach only grows, until the last column or the font changes. The scroll bar under the rows appears with the first text too wide to fit and takes room from them, so the workspace lays that view out a second time in that frame. The window turns a tilted wheel or a sideways touchpad swipe (`WM_MOUSEHWHEEL`), and Shift with the wheel, into one `SideWheel` event.

**Selecting details text.** The details pane asks the canvas where its message wraps, and the renderer answers from a DirectWrite layout's line metrics, so the lines break exactly where DirectWrite would draw them. The pane then draws each line on its own, and finds the character under a point by measuring the line's text with the real font, as the text boxes place their caret. Lines are wrapped again only when the message, the width or the font changes. A message that doesn't fit is wrapped once more, beside its scroll bar. The workspace sends the pane clicks and the wheel over it, and Ctrl+A, Ctrl+C, Esc and the menu keys while it was clicked last. Every other key still goes to the grid, so focus stays where it was.

**Watching for matches.** A tab's `Watch` (`gui/alerts.rs`) is one more search, like the find box's, which live tail keeps current by searching only the rows that changed, and which starts over on a merged tab's new timeline. For each file it keeps the first row that can still be new: at first the rows the file had, then one past the last row alerted about, so a row counts only once a search has looked at it, however new rows and searches interleave. A file replaced by rotation starts again from 0. Alerts wait out 10 seconds after the last one, with a thread to wake the window when the time is up, and the row's message is read on another thread, as it may be on a network share. The workspace turns an alert into `Command::Alert`, and the window shows it only while it isn't in front. Choosing the notification calls `Handler::alert_chosen`, and the workspace finds the tab by its paths, since tabs may have moved or closed by then.

**Search history.** Each box's history is a `SearchHistory` in the settings: pinned searches, and the 20 latest that aren't pinned. The workspace adds a search when one runs, and saves only when that changed the list, so pressing F3 over and over writes nothing. The list that drops down is the sidebar's `ListView`, kept clear at each row's end for a pin button and drawn on the menus' color. It's open for one box at a time and closes whenever that box loses focus, which the workspace checks as it lays out each frame, so no way of moving focus can leave it open. A search's right-click menu is the row menu, with what it's for kept beside it: a row, the details pane's text, or a search.

**Fonts.** The log grid and the rest of the window each have a font family and size in `traceview.toml`, and the grid has a row spacing. Families are any installed font, listed through DirectWrite's system collection with fixed-width ones marked. Rows are the font's measured line height plus the spacing's padding (1, 3 or 8 pixels), so they always fit their text, and the grid's header and the status bar grow the same way. Log text runs from 8 to 28 pixels. Window text stops at 15, because its bars have fixed heights, and Windows' display scale covers larger. The renderer replaces a family that isn't installed, as when a portable copy moves to another PC, with Consolas or Segoe UI rather than letting Windows pick a font that may not be fixed width, and it checks only when the fonts change, so launch stays at 49 ms. Headings use the window font in semibold, and titles and icons are sized in proportion to it, so they follow its setting. Icons are characters of Windows' own icon font, Segoe Fluent Icons on Windows 11 and Segoe MDL2 Assets on Windows 10, so the EXE carries no images for them.

**Custom formats.** A format a person defines is a name, a regex with named groups (`time`, `level`, `component`, `thread`, `source`, `message`), optional file names with `*` and `?`, and whether dates are day first. Opening a log picks one: a custom format whose file names match comes first, then SCCM, then a custom format whose pattern matches at least 80% of the first 20 lines, then plain text. Each line that isn't blank is a row. A line the pattern doesn't match is shown whole, with no time and its level from its words. The `time` part understands ISO dates, syslog's `Jan 31 10:22:01`, and dates with the year last, as `01/31/2026 1:22:01 PM`. Indexing runs the regex on every line, in parallel, which takes about 2.7 s for the 5 GiB plain log where the built-in reader takes 1.3 s. Patterns run in the `regex` crate's linear-time engine with a 1 MiB size limit, so a shared definition can't hang a scan or use much memory. The index cache records a key for the pattern (version 3 of the cache added it), so an index made with an older pattern is never reused. The CLI reads the same formats from `traceview.toml`.

**Theme files.** Every color a theme has is a named token, such as `grid_background`, and the six rule colors each have row, text and marker shades. A theme file is TOML in a `themes` folder beside `traceview.toml`, so a portable copy carries its themes. It names a built-in theme to start from (or says whether it's dark) and lists only the colors it changes, so a shared one can be a few lines. Files are read at launch and whenever one changes, at most 50 of up to 64 KiB each, and one with a mistake, an unknown color name, or another theme's name is skipped with a message rather than stopping the others. Views take themes as `&'static`, as the built-in ones are, so a theme read from a file, or each version of one being edited, is kept for as long as the app runs. Each distinct version is kept once, which costs a few hundred bytes per change. The editor never changes a built-in theme: the first change makes a copy and saves it, and every later change is saved at once. Renaming a theme renames its file, and a name is refused if another theme has it, or if its file name matches any file in the folder, even one with a mistake, so nothing is written over. A test holds every built-in theme to WCAG contrast limits (4.5 to 1 for text, 3 to 1 for bars and the bookmark marker), and the editor uses the same check to point out weak pairs in a theme being edited, without refusing them. The title bar is recolored whenever the theme's values change, not only its name.

**Noise lists.** `Settings::noise` maps a log's name, in lower case and with any rotation left out by `places::current_name` (`settings::noise_key`), to the templates of the kinds of row hidden in it. A template is `query::template_of`: `summary::normalize` of the row's message, read for display, which `--count-by template` uses too, so the two always agree. Hide rows like this reads the row's template with `query::read_template`, adds it with `Settings::hide`, and gives every tab its logs' lists again (`Workspace::noise_changed`), so all logs of that name follow. A tab keeps its list in `Tab::hidden`, the union of its logs' lists. While it isn't showing hidden rows, `Tab::refilter` puts the list in the filter's `Query::hide_templates`, so the filter runs even with an empty box, and everything that follows the filter, such as find, Next error and export, skips hidden rows. A second search, `Tab::noise`, finds the hidden rows themselves with `Query::templates`, for the status bar's count and how many of them are warnings or errors, read from the index. Both are restarted and extended by live tail like the other searches. In the engine, `Matcher` keeps both lists as sets and makes each row's template in a buffer kept per thread, only when a list is given. `Settings::agent_noise` holds, in the same shape, the kinds an AI agent hid with `traceview noise add`, apart from the window's own so the palette can say who hid them. `hidden_for` and the CLI's `gui::saved_noise` join the two. `Settings::hide` moves an agent's kind into the window's list, `unhide` removes a kind from both, and `unhide_by_agent` only from the agent's. The CLI's `noise` command changes the file through `settings::change_saved`, which opens the same `Store`, so an edit made elsewhere is never written over, then reads the file back to say whether the change was saved. A running window loads the change by live reload, and `take_settings` gives open tabs their new lists. A list entry ending in `*` stands for every template that starts with the text before it: the engine's `Kinds` keeps whole templates in a set and those starts in a list, for both `templates` and `hide_templates`, and `settings::check_start` refuses one shorter than 8 characters. Hide rows starting with... opens the palette in `Mode::HideStarting` with the row's template, and a background thread counts the row's log's kinds with `query::template_counts`, cancelled when the palette closes (`Starting`). It counts only kinds starting with the row's first 8 characters, the shortest a start can be, and keeps at most `MOST_COUNTED_KINDS` (100,000), marking the count partial past that. The palette sums the counts of the kinds that start with what's typed, as it's typed, as `Counted`. Hide rows like this on a row whose template ends in `*` opens that palette instead, as the list would read the kind as a start. A log's name as an agent or `--logs` types it goes through `places::typed_log_name`, which adds `.log` unless it already ends in a log's extension, so `setupapi.dev` is `setupapi.dev.log`.

**Live reload.** A thread checks `traceview.toml` and the themes folder every second, by size and modified time only, as live tail does, since change notifications from network shares are unreliable. When the settings file changes, it's read and compared with the text TraceView last read or wrote, so its own saves never come back as reloads, and parsed on that thread. The window then puts the result in place as it does at launch: theme, panes, rules, columns, fonts, shortcuts, presets, layouts and bookmarks. Changed log formats apply to logs opened afterwards, as with in-app edits. An editor of settings that's open is closed, since what it shows is out of date. A file with a mistake keeps the settings in use and says what's wrong, and fixing it loads it, even when the mistake was there at launch. A deleted file is left alone, and the next save writes it again.

The edited file wins over the window. The writer thread knows the text the file held when it was last read or written, and before each save it checks the file still holds that. If it doesn't, the file was edited elsewhere and not yet loaded, so the save is dropped and the edit is loaded instead. The window tells the writer it has loaded new text through the same queue saves use, after any save sent before it, so the window never waits on the file, even on a slow share. The new text is written beside the file before the check, so the check comes just before the swap. An edit saved elsewhere in the instant between the check and the swap would still be replaced, which no file API can rule out without the other program's help.

Theme files reload as a set when any of them changes. The menu lists them again, and the theme in use updates if its file changed, except while the theme editor is open, since it decides the theme then. The editor's own saves are read back too, which is harmless because each distinct theme is kept once. Problems with theme files are said only when they change, so a broken file isn't announced on every keystroke in the editor.

**Layouts.** A layout is a name and whether the sidebar, severity chips, histogram and details pane show, with the sidebar's width. CMTrace (the grid and details pane) and Everything are built in, and saved ones follow them in `traceview.toml`, up to 50. Each is a menu command numbered from `command::LAYOUTS`, so the View menu, the palette and screen readers all get them the way they get themes, and the built-in two have stable shortcut names (`layout_cmtrace`, `layout_everything`). Nothing records which layout is in use: the menu checks every layout that matches what the window shows now, so changing a pane by hand simply unchecks it. The status bar isn't part of a layout, since it carries row counts, live state and every message. The sidebar's width is saved as the width chosen, not the width it's laid out at, because a sidebar not yet shown has no width, and a narrow window shrinks it only for as long as it's narrow.

**File types.** Registering for `.log` and `.lo_` writes only under `HKEY_CURRENT_USER`: a `TraceView.Log` file type whose open command is this EXE's path, quoted, with `"%1"`; an entry in each extension's `OpenWithProgids`, so other programs listed there stay; and capabilities under `Software\TraceView` named in `RegisteredApplications`, which is what puts TraceView on Windows' Default apps page. Windows keeps the default choice itself, behind a hash a program can't forge, so TraceView registers and then opens that page. Taking it back removes exactly those keys and values. The window runs both as commands and reports back, so the workspace and its tests never touch the registry, and the registry code's own tests write under a scratch key they remove.

**Contrast themes.** The window reads whether a Windows contrast theme is on, and its six colors, at launch and whenever Windows says settings or system colors changed. While one is on, the workspace draws with a theme made from those colors in place of the chosen one, kept once per set of colors as file themes are. Its backgrounds are all the background color and only highlights are filled, so every pair a view draws is one the contrast theme defines, and a test holds the mapping to the same contrast limits as the built-in themes for palettes like Windows' own four. A `contrast` flag on the theme does the rest: text on a highlight takes the selected-text color through `Theme::on_highlight`, rules draw as markers, find matches are framed, and the title bar is left to Windows.

**The EXE's resources.** `build.rs` compiles one resource file into the `traceview` binary with the Windows SDK's `rc.exe`, through the `winresource` crate: the manifest (per-monitor DPI, long paths and the console policy), the icon, and version info whose numbers come from `Cargo.toml`. The icon is the Mac app's, rebuilt by `scripts/make-icon.ps1`: sizes the Mac set has are used as they're drawn, and the in-between sizes Windows wants are scaled from the next larger one. The window class and a registered `.log` file both point at it, as resource 1.

**Licenses.** TraceView is MIT. `THIRD-PARTY-NOTICES.txt` holds the license files of every crate built into the EXE for x64 and ARM64, made by `scripts/third-party-notices.ps1` from `cargo metadata`, with each distinct text once. The script fails if a crate has no license file. Crates published without theirs, as AccessKit's are, use copies from the repository at the released tag, kept in `licenses/`. The EXE carries both files, so `traceview --licenses` shows them wherever it's copied. CI checks the notices are current, and `cargo deny` fails on a license not in `deny.toml`, a crate with a RustSec advisory, or a crate from anywhere but crates.io.

**Menus.** A menu taller than the window wraps into more columns, as Windows' own can, so long lists of themes and layouts stay reachable. Items are found by their rectangles, so clicks, hovering and screen reader bounds needed no change.

**Shortcuts.** Every command has a stable name, such as `find`, and a default shortcut, and `traceview.toml` holds only the ones changed, as `find = "Ctrl+J"` or `""` for none, so better defaults can still arrive later. A changed shortcut wins over a default with the same keys. Shortcuts run before text boxes see a key, so each needs Ctrl or a function key, and typing can never run a command. The keys Windows and the app use for editing (Ctrl+A, C, V, X, Y and Z), for picking a tab (Ctrl+1 to 9) and for the menus (Alt and F10) can't be taken, and neither can arrows and other movement keys, which the grid and boxes use with Ctrl. Plus and minus ignore Shift, since many keyboards need it to type them. Menus and the palette read every shortcut from the keymap, so they always show the current ones.

**CSV export.** Log text is untrusted, so any cell that starts like a spreadsheet formula (`=`, `+`, `-`, `@`) gets a leading apostrophe and stays plain text. Files are UTF-8 with a byte order mark, which Excel needs, and cells are capped at what Excel can hold. The file appears only once it's complete.

**Untrusted input.** Log files can contain anything. The engine forbids `unsafe` code, cached offsets are bounds-checked so a damaged cache can only produce wrong rows, and random-input tests and fuzzing check that nothing panics. The index cache holds offsets, levels, times and the log's path, never log text, and its size is capped at 2 GiB with the oldest entries removed first.

## Supported formats

| Format | Example | Notes |
|---|---|---|
| SCCM / CMTrace | `<![LOG[msg]LOG]!><time="..." ...>` | Multi-line entries are one row |
| Windows events, as TraceView writes them | `␞2026-11-20 09:51:57.123-06:00⇥Error⇥Disk⇥7⇥SRV01⇥msg` | `Format::Event`. Each row starts with a record separator, U+001E, which is taken out of events' own text when it's written, so a message can take several lines and a crafted event can't start a row of its own. The provider is the component, the event ID the thread, and the computer the source. The levels are Event Viewer's, and Verbose is debug. Searches cover the provider, ID, computer and message |
| Crash dumps, as TraceView writes them | `␝2026-12-11 09:26:40.000-06:00⇥Error⇥Exception⇥7712⇥contoso.dll⇥Exception 0xC0000005 at contoso.dll+0x1A2B3 on thread 7712.` | `Format::Dump`. A `.dmp` file's summary, laid out as event rows but starting with a group separator, U+001D, which the dump reader takes out of a dump's text. The kind of row (Process, Exception, System, Dump or Module) is the component, the exception's thread the thread, and the module the source. The grid calls them Kind, Thread and Module, and hides Thread at first |
| CBS and DISM | `2026-04-23 14:25:00, Info  CBS  msg` | Windows servicing logs |
| Windows Update `ReportingEvents.log` | `{GUID}⇥2026-11-02 15:37:25:598-0500⇥…⇥Failure⇥Software Synchronization⇥msg` | Tab-separated, UTF-16. The operation is the component, the program that asked the thread, the event's name the source, and `Failure` an error. A colon comes before the milliseconds |
| ConfigMgr site server | `msg  $$<SMS_EXECUTIVE><11-18-2026 09:30:12.123+300><thread=5112 (0x13F8)>` | As CMTrace reads them. There's no level, so the words decide. The part from `$$<` on isn't searched, as SCCM's attributes aren't |
| `WindowsUpdate.log` from `Get-WindowsUpdateLog` | `2026/11/11 14:24:21.1458910 47996 51540 Misc  msg` | The thread ID is the thread, and the process ID the source |
| winget | `2026-11-11 15:40:09.381 <I> [CORE] msg` | `<V>`, `<I>`, `<W>`, `<E>` and `<C>` are levels, and the brackets hold the component |
| Windows Installer verbose logs | `MSI (s) (A4:B8) [15:42:16:698]: msg`, `Action ended 9:43:25: InstallFinalize. Return value 3.` | The date comes from the `=== Logging started:` line, in the PC's own order. `MSI (s)` is the component and `A4:B8`, the process and thread, the thread. `Return value 3` is an error and 2 a warning. Properties have no time |
| PowerShell transcripts | `Get-Item : Cannot find path…`, `+ CategoryInfo : …` | Windows PowerShell and PowerShell 7. Only `Start time:`, `End time:` and `Command start time:` give times. An error record's first line, which starts with a cmdlet named for an approved verb, `PS>TerminatingError(`, `+ CategoryInfo` and `+ FullyQualifiedErrorId` are errors |
| `setupapi.dev.log` and `setupapi.setup.log` | `>>>  Section start 2026/10/14 09:59:16.183`, `!!!  dvi: msg` | `!!!` is an error, `!` a warning, and other rows information. A section's start and end give its time, `[Exit status: FAILURE(…)]` is an error, and the short name before a colon is the component |
| ULS: Office Click-to-Run and SharePoint | `11/11/2026 13:24:09.703⇥OFFICEC2 (0x8cf8)⇥0x6a00⇥⇥Activity⇥bjtcw⇥Medium⇥msg` | Tab-separated, with the date month first. The category is the component, the process the source. `Unexpected` is an error, `Monitorable` and `High` notices, `Medium` information and `Verbose` debug |
| WiX Burn and the Visual Studio installer | `[0A1C:0B2C][2026-11-18T12:31:32]i001: msg` | The process and thread are the thread. The letter of Burn's message code is the level: `i` information, `w` a warning, `e` an error. The Visual Studio installer writes no code, so its words decide |
| W3C extended: IIS and Windows Firewall | `2026-11-18 14:05:09 10.0.0.5 GET /SMS_MP/.sms_aut MPLIST 80 - 10.0.0.9 … 500 0 0 15` | Read by the columns the `#Fields:` line names. The rest of the row after the date and time is the message, and the client's address the source. IIS: the page is the component, a 5xx status an error and 4xx a warning, except 401, the challenge every Windows-authenticated request gets first. Its times are UTC and shown in this PC's time zone, so rows give that zone's offset at their time, such as `-06:00`. Windows Firewall: the action is the component, `DROP` and `INFO-EVENTS-LOST` warnings, and the process ID the thread. Its `#Time Format: Local` keeps its times local |
| Group Policy debug logs, such as `gpsvc.log` | `GPSVC(188c.25d8) 2026-01-30 11:13:17:216 ProcessGPOs(Machine): msg` | The name before the brackets is the component, and the process and thread IDs the thread. Windows 11 added the date in late 2025, and the month and day can be one digit. Older rows give only a time of day, which stays at the start of the message, as it can't be placed on a timeline. The words decide the level, except that `Verbose` isn't debug |
| Netlogon, `netlogon.log` | `01/31 13:56:53 [LOGON] [2632] CONTOSO: SamLogon: … Returns 0xC000006A` | Year from the file's date. The category is the component, and the number some versions write after it the thread. `[CRITICAL]` is an error, and a request that returns an NTSTATUS error, `Returns 0xC…`, such as a failed logon, a warning |
| Classic syslog | `Apr 23 14:25:00 host proc[1]: msg` | Year from the file's date |
| Dated syslog | `2026-03-08 13:46:47-07 host proc[1]: msg` | |
| Bracketed timestamp | `[2026-04-19 19:54:24.115] [info] msg` | |
| Prefix-tagged | `[VM] 2026-03-28 15:17:57 [info] msg` | |
| logfmt | `time="..." level=info msg="..."` | Message escapes are left as written |
| Timestamp first | `2026-04-23T14:32:01 [WARN] msg` | Slashed dates work too |
| Custom | Defined by a pattern in `traceview.toml` or Tools > Log formats | One row per line that isn't blank |
| Anything else | Bare text | Severity from keywords |

Not yet supported, from testing against real logs and the Mac app's list: JSON lines and CSV. `netlogon.log` and `gpsvc.log` were written from Microsoft's published examples, as their debug logging is off by default and turning it on changes the PC's settings. In `setupapi` logs, rows inside a section have no time. `DirectX.log`'s `MM/DD/YY` dates aren't parsed, so its rows have no time.

## Command line

```bash
traceview query app.log --regex "error 0x[0-9a-f]{8}" --min-level warning --limit 50
```

```bash
traceview summarize app.log --top 20
```

Filters: `--text`, `--regex`, `--case-sensitive`, `--min-level`, `--level` (exactly that level), `--component`, `--thread`, `--from` and `--to`.

Results are JSON on stdout. Errors are JSON on stderr, with exit code 1, or exit code 2 for incorrect usage. Pages are capped at 1,000 rows, and `next_offset` gives the next page. Output marks log text as untrusted (`"log_text_trust": "untrusted"`).

## Measured performance

Ryzen 9 5900X (24 threads), NVMe, 5 GiB logs with 26.9M (SCCM) and 47.8M (plain) rows. `scripts/check-perf.ps1` enforces limits scaled to file size, and they assume a warm disk.

| Operation | SCCM | Plain | Limit (warm) |
|---|---|---|---|
| First open, cold disk | 2.8 s | 3.0 s | Not enforced |
| First open, warm disk | 1.18 s | 1.30 s | 5 s |
| Reopen with cached index, warm | 0.05 s | 0.11 s | 0.5 s |
| Reopen with cached index, cold | 0.13 s | 0.24 s | Not enforced |
| Text or regex search | 0.85 s | 0.93 s | 2.5 s |
| Level filter | 3 ms | 5 ms | 0.5 s |
| Summary | 1.2 s | 1.5 s | 5 s |
| Read 60 visible rows, p99 | Under 0.5 ms | Under 0.5 ms | 2 ms |
| 100 checks of an unchanged live log | 3 ms | 3 ms | 50 ms |
| Merge two copies (10 GiB in all) | 2.2–2.4 s | 2.3–2.8 s | 0.5 s per GiB |
| Level counts and a 1,000-bucket histogram | 17 ms | 28 ms | 10 ms per GiB |
| Put a live refresh in place | 0.015 ms | | Not enforced |
| Index memory | 257 MB | 456 MB | 10 bytes per row |

The EXE, CLI and GUI together, is 2.6 MB and needs only DLLs that ship with Windows. A cold open can't beat the disk's read speed, so slower drives will take longer.

## Decisions

| Decision | Choice | Why |
|---|---|---|
| Language | Rust | Regex on raw bytes, no GC pauses, no runtime to ship |
| Code sharing with the Mac app | None | Mac app logic and views share one library, so port from its spec and behavior |
| File access | Positional reads | Memory maps block a writer's truncate and were slower cold |
| Text | DirectWrite | Windows's own text stack: system fonts, ClearType, shaping and fallback |
| Drawing | Direct2D behind a renderer boundary | About 80x faster than egui without a GPU, 49 ms launch, about 3.8 ms at 4K. The boundary keeps the choice below reversible |
| Presenting frames | Flip-model swap chain on a D3D11 WARP device | Measured over real RDP: 60 ms launch, about 1.5 ms per frame, no skipped frames. Same behavior on every machine, with no GPU driver dependency. If WARP can't be created, fall back to the HWND software target (untested) |
| GPU use | None in v1, possible later behind the renderer boundary | Hardware halves CPU while scrolling but adds about 190 ms to launch. One option is to start on WARP and move to hardware in the background |
| Scroll and dirty hints | Not used | No measurable benefit over RDP in testing, and they add complexity. Worth retesting on a slow link |
| Controls | Our own themeable toolkit, native only for OS dialogs | Full control of theming, with accessibility and input built in from the start |
| C runtime | Static | The EXE runs without the VC++ redistributable |

### Alternatives considered

| Option | Why not, for now |
|---|---|
| WinUI 3 | Best native look, with accessibility and IME included. Costs the single copyable EXE and limits theming. This is the one real alternative |
| Direct3D 11 glyph atlas (Windows Terminal, Zed) | Built for maximum throughput, but software drawing already fits the budget at 4K. Zed warns of "awful performance" on the software GPU. Can be added behind the renderer boundary if ever needed |
| egui | Failed the no-GPU test |
| Skia | Adds megabytes and offers no Windows-specific advantage over the system's own stack |
| GDI | Available nearly everywhere, but weaker for text and themed drawing. Only relevant if WinPE support is added later |

### Costs of the UI choice

Direct2D draws only what we tell it to, so these all become our work:
- Tabs, menus, sidebar, settings and dialogs
- Text input with IME support through the Text Services Framework
- Accessibility through UI Automation, which must be built deliberately rather than added later (AccessKit is worth evaluating)
- High-DPI handling

The upside is that no framework limits theming or layout on anything we draw ourselves, which directly serves the customization goal.

## Quality gates

- **Every push:** formatting, lint with warnings as errors, and all tests, in GitHub Actions on Windows. That includes real frames drawn into memory and checked pixel by pixel. An ARM64 EXE is also built, and kept for 14 days for testing on ARM64 PCs. A ruleset on `main`, "Require CI on main", requires the `test`, `arm64` and `deny` jobs to pass before a pull request merges, with a bypass for repository admins, and auto-merge is on, so a pull request queued with `gh pr merge --auto --rebase` merges itself once CI passes.
- **Robustness:** random and log-shaped bytes go through the whole pipeline on every test run. Set `PROPTEST_CASES` for longer runs.
- **Fuzzing:** coverage-guided on Linux in CI, because `libFuzzer` doesn't link with the MSVC toolchain here. The logic it covers isn't platform-specific, except for file access. Each target fuzzes for five minutes, about eight with building, so it runs once for each change to the engine or fuzz targets, when the change reaches `main`, and by hand from the Actions tab. The fuzz crate is outside the workspace, so check it builds with `cargo check --manifest-path fuzz/Cargo.toml` before merging an engine change.
- **Performance:** `scripts/check-perf.ps1` and `scripts/check-gui-perf.ps1`, run locally, because shared CI machines are too variable for timing limits. The GUI benchmark sizes its window in physical pixels, not scaled by the display, so its budgets mean the same at any display scale.
- **End to end:** `scripts/check-gui.ps1`, run locally, drives the real window through UI Automation.
- **Releases:** a `v*` tag tests and builds with no access to signing, then, once the owner approves it, a separate job in the `release` environment signs with Azure Artifact Signing through OpenID Connect, checks the signatures, and publishes the release as the latest, with the version's section of `CHANGELOG.md` as its notes. Every workflow pins its actions to exact commits. See [RELEASING.md](RELEASING.md).

## AI-agent access

The goal is one engine with several front ends in the same EXE:

1. **Headless CLI with JSON output.** Built, as `traceview query`, `traceview summarize` and `traceview lookup`, in `crates/traceview/src/cli.rs`.
   - Both `query` and `summarize` take files and folders. A folder means the logs directly in it, listed as the sidebar lists a folder, at most 500. A log named on the command line that can't be opened is an error, but one listed from a folder is skipped and reported, so one locked file doesn't stop the rest.
   - With several logs, `query` finds each log's matches, then merges only the logs with matches through `merge::merge_order`, since merging reads every row. Each row names its log.
   - With several logs, `summarize` summarizes each one, then lists the logs with warnings or worse and the worst patterns across all of them.
   - Rotated copies count as part of their log. `places::current_name` reads a rotated copy's name back to the log it came from: `X.lo_` and `X-YYYYMMDD-HHMMSS.log` from ConfigMgr and the Intune Management Extension, `X.YYYYMMDD_HHMMSS.log` from setupapi, and `CbsPersist_YYYYMMDDHHMMSS.log` from CBS. A summary groups files by folder and that name. Counts add up, and patterns with the same template and level merge into one. A template seen at several levels is a pattern at each, so a pattern's count is how many rows it had at its level, as with IIS requests, whose status sets the level but leaves the template the same. Its rows, example and `file` come from the file it was seen in last.
   - `--current-only` drops rotated copies from folder listings, and `--with-history` adds a named log's copies. Copies that can't be read are skipped, as a folder's logs are.
   - `--logs` keeps only the logs it names from folders and zips, by `log_kind`: the file's name in lower case without its extension, with a rotated copy named as its log, so `WUAHandler-20261130-101500.log` is `wuahandler`. `LOG_SETS` lists the built-in sets, which `parse_log_names` turns into names. A folder's listing filters as it lists, with `places::logs_in_where`, before it keeps its newest 500, so the logs asked for are never crowded out, and `expand` filters logs found in zips the same way. Logs named directly aren't filtered. Finding none is the usual `no_logs` error, which then names what was asked for and the sets, and with `--machines` it skips that machine.
   - `--recurse` walks subfolders breadth first, without following links or junctions, reading at most 1,000 folders and the newest 500 logs. Their logs are labeled by their path within the folder given. Without it, a note names the subfolders that weren't read.
   - A zip, given or in a folder read, counts as a folder with all its subfolders: `zipped.rs` lists its `.log`, `.lo_` and `.txt` files with the engine's `zips` module, and each log's path is the zip's path, then its path in the zip, as in `PC1\Support_1.zip\CCM\Logs\UpdatesHandler.log`. So labels, rotated copies and the 500-log limit work as for files. Opening one unpacks it to a temporary file in `%TEMP%\TraceView`, named by TraceView, opens that with `LogFile::open_copy`, without an index cache, deletes it at once, as `.evtx` copies are, and shows it under its path in the zip. `open_copy` picks a custom format by the log's own name, not the copy's, so a format meant for `MyAgent*.log` reads that log from a zip too. Each zip is opened once however many of its logs are read.
   - A zip is untrusted input. The `zip` crate reads it, with only deflate turned on, through `flate2`'s pure-Rust backend, `miniz_oxide`. A name is only shown, never used as a path on disk, and one that would lead outside the zip, such as `..\x.log`, is left out. Only stored and deflated files are unpacked, and encrypted ones are passed by with a note. A log is unpacked up to 1 GiB, counted as it's written, so a zip bomb stops there, and a file whose checksum doesn't match is an error. A command keeps every log it reads open, with its copy, until it's done, so `Archives` also counts what all the logs opened through it unpack to, and skips a log that would take that past 4 GiB. `summarize --machines` closes each machine's logs before the next, so the limit is for each machine. Random-input tests and the `open_zip` fuzz target cover listing and unpacking.
   - `summarize --machines` (`run_machines`) takes each subfolder or zip in the folders given as a machine, named by the folder or the zip's name without `.zip`, at most 1,000. Folders and zips of the same name, ignoring case, are one machine, as unzipping leaves `PC1` beside `PC1.zip`, and a path given twice is read once. Each machine is listed with `expand` and `--recurse`, opened, summarized with `summarize_logs`, and closed before the next, so memory stays flat and the 500-log limit is per machine. Its summary keeps every problem pattern, up to `summary::MAX_PROBLEMS` (5,000), not the 200 a summary shows, as one seen once on each machine would rank too low on a busy one to be kept. Patterns across machines are capped at 200,000, with a note. A log that can't be read partway through, as when a share drops, skips its machine, not the whole summary. Patterns merge across machines by the log's name, with rotated copies named as their log, level and template. Each counts its machines, once each however many of a machine's logs have it, its rows, and the first five machines' names, and keeps the first machine's example and log. They sort by level, then machines, then rows, so a problem many machines share comes first, or with `--rare`, fewest machines first. `--symptoms` counts signs the same way. Logs loose in a folder given belong to no machine, and a note says so.
   - A time given as a span back from now, such as `--from 7d`, `12h` or `30m`, or `from:7d` in the filter box, is turned into this PC's wall-clock time then, as `YYYY-MM-DDTHH:MM:SS`, by `time::time_ago` as it's read, so the engine only ever sees absolute times, and output names the time used. `time::local_now` reads the clock in UTC and applies the zone `main` set.
   - `--last` (`cli/coverage.rs`) finds the newest entry in the logs opened, from the index's times, before any filter, then sets the request's `from` and `to` to the span ending there, so everything after sees an ordinary time range. A row dated more than a day after its log was last written, by the file or by the zip, is taken as written by a wrong clock: it doesn't count, and a note says so. The day allows for logs keeping local time and files UTC. With nothing left to count from, it's an error (`no_times`), not a guess. `run_machines` does this for each machine.
   - `--format agent` (`cli/agent.rs`) writes the same results as lines do, from `row_entries` and `SummaryView`, so what a query matches never depends on the format. It folds a query's repeats where `--fold` can. A template takes error codes out, so rows that failed for different reasons share one: for the patterns a summary shows, `codes_by_pattern` reads their rows again, 50,000 at most, and counts each code.
   - `compare` (`cli/compare.rs`) summarizes each PC with `summarize_logs`, keeping up to `summary::MAX_PROBLEMS` patterns, and matches them by log, level and template. Click-to-Run's logs count as one log, as their names hold the PC's, and two logs given on their own are taken as the same log. The healthy PC is read first and its logs closed, keeping only its counts and codes, so the limit on what zips unpack to is for each PC. A pattern in a log the healthy PC doesn't have is `not_comparable`, never a difference. How often is per day between each PC's first and last rows, at least one day.
   - `--budget` counts three characters to a token, and one for each character outside ASCII, as there's no one tokenizer to match, and logs' numbers and codes take more tokens than words do. The first lines, with what's missing or skipped, are always kept. A summary's sections are filled in order, problems first, and an entry is kept or dropped whole, with its codes. A query or trace is cut to the rows that fit, and its next page starts at the first one dropped.
   - `missing_logs` compares what `--logs` asked for with what `expand` found. Logs in zips that can't be unpacked aren't missing, as notes already name them. `Passed` collects what listing passes by: those, the logs `--logs` left out, and files of other kinds, counted by extension. `inventory` reports all of it, with each log's rows and times, and the other commands report missing and empty logs, and event logs, dumps and zips in a zip.
   - Click-to-Run names each log after its PC and time, so the `office` set is one name, `OfficeClickToRun`, which `places::is_click_to_run` matches by the name's shape.
   - `summarize --from`, `--to` and `--exclude` go to the engine's `summary::summarize_matching`, which summarizes the rows a `Query` matches. Filters the index can answer, such as times, are checked row by row. Filters on text find their rows with `matching_rows` first. Rows not kept aren't counted, and a stretch of rows with none kept isn't read.
   - `Query::exclude` holds regular expressions for rows to leave out. `Matcher` joins them into one, with `query::any_of`, and rejects a row whose searchable text matches it. A summary also counts what `--exclude` left out, as a query for those same patterns, and reports it as `excluded`, so routine errors are hidden openly, never silently.
   - `--hide-noise` reads the window's noise lists from the saved settings (`gui::saved_noise`), and `without_noise` puts the templates that the lists of the command's logs name into `Query::hide_templates`, as a merged tab does. With `--machines` that's done for each machine's logs. `excluded_in` counts those rows too, with a query for the same `templates`, a row both leave out counting once, and `excluded.by` says which option left rows out. With no lists saved at all, it's an error (`no_noise_lists`), so it never seems to work when it can't.
   - `query --unless-followed-by` is a filter on each log's matches, in the CLI's `Search`. It finds the closing rows with their own matcher, by text alone, read as `--text` or `--regex` is, so filters such as `--min-level` or `--to` never hide a closing row. It keeps a match when no closing row falls after it and before the next match, a binary search per match. Paging, `--newest-first` and `--count-by` all work on what's kept. `Search::found` also says what came after each one kept (`Unclosed`): the next match, and whether that one was closed, for one started again before finishing, or nothing, for one still open at the end of its log. These are two very different findings, an abandoned attempt and a hung one. JSON rows carry `unclosed` and `next_match`, lines a bracketed label before the message so `--max-width` rarely cuts it, and the result totals both kinds over every match, not just the page.
   - `query --count-by` counts the matches of each log in groups instead of paging rows: by day or hour from the index's times, by level, by file, or by component or template, the message as `summary::normalize` writes it, from one read across the matches. Days and hours list in time order, the rest biggest first, at most 1,000 groups. Each template keeps the log and row of its first match while counting, and only the groups listed read that row, as their `example`, so the real values a template takes out, such as a version or KB number, stay readable without changing how rows group. Lines show the example's first line, as the template comes from it.
   - `summarize --symptoms` runs `symptoms.rs`: a short list of signs of trouble ConfigMgr logs at info level, each a pattern from real logs with what it can mean in our own words. Each log is scanned once, in the summary's time range, for a pattern matching any sign, and only the rows found are read, with `query::read_records`, and sorted into their signs by a `RegexSet`. That adds about 1 s to a summary of the 5 GB test log. Rotated copies count under their log's name. It's opt-in because some signs, such as `Total actionable updates = 0`, are common in healthy logs. Add a sign only from text seen in real logs.
   - `trace <id>` is a query for the ID, as literal text, with braces taken off so `{GUID}` and `GUID` match alike. It puts every log's matches into one timeline with the same `timeline` function `query` uses, and reads at most 20,000 of them, earliest first. Each log's rows are read with `query::read_records`, which reads rows within 256 of each other as one stretch, so a log on a share is asked once per stretch rather than once per row. Consecutive rows in the timeline from the same log with the same template are folded into one line with `repeats`, `last_row` and `last_timestamp`. Paging is over those lines, and the result lists the logs the ID is in, in the order it first turns up.
   - Each summary pattern keeps its first row as an example, and the CLI looks up the error codes in the problem patterns' examples with `tv-errors`. Without this, an exit code of 1603 would read only as `<n>`.
   - Error codes:
     - WMI codes, 0x80041000 to 0x80042FFF, read from `System32\wbem\wmiutils.dll`, loaded as data like every other table. Other codes in the same facility, number 4, belong to other components, so only that range goes there.
     - Windows has no text for Windows Update and Delivery Optimization codes. `tv-errors/src/names.rs` maps them to their names, and a lookup carries the name in `Decoded::name`, on its reading with text if any, or else on a reading of its own. `scripts/code-names.ps1` writes that file from the Windows SDK's `wuerror.h` and `deliveryoptimizationerrors.h`. It keeps only names, which are the codes' identifiers, not Microsoft's descriptions. Servicing codes, 0x800F08xx and 0x800F09xx such as `CBS_E_SOURCE_MISSING`, aren't in the SDK, and `servicing\CbsMsg.dll` has no text for them, so `tv-errors/src/cbs_names.rs` holds 21 names, each taken from a Microsoft Learn page that gives code and name together. The file names those pages. `tv-errors/src/explained.rs` holds short explanations in TraceView's own words, written for it rather than copied, for those 21 and 29 common ConfigMgr codes. A lookup uses one only when no reading has text from Windows or CMTrace, with `OWN_WORDS` (`TraceView`) as its source. `configmgr_text_hint` tells someone looking up a ConfigMgr code where to get CMTrace's text when neither CMTrace nor a console is found, and `lookup` and summaries show it once.
     - The SDK has no names for CBS's `CBS_E_*` codes, but CBS logs write the name themselves.
   - Rows carry `utc_offset` when the row says what zone its time is in: SCCM rows' bias, such as `+360` for six hours behind UTC, or an ISO time's `Z` or `+hh:mm`. `parse::utc_offset` reads it only for rows being output, since the index keeps no zones, so filters, merging and summaries still use the log's own clock, except for a W3C log in UTC, whose times are this PC's local time and whose offset is that zone's. Lines output adds it after the time.
   - `--format lines` writes one line per row, `file:row time level component thread | message`, for agents that pay by the token. `--fields` picks which of those show, always in that order, `--max-width` cuts lines with an ellipsis, and `--no-header` drops the `#` lines.
   - `--first-line` sets `Query::first_line`, so the `Matcher` tests text, patterns and `--exclude` against `query::first_line` of the searchable text, the part up to the first line break after any leading space. Only SCCM entries span lines. The CLI then calls `RowRecord::keep_first_line` on the page's rows and their context, which cuts each message the same way and counts the non-blank lines left out as `more_lines`, shown in lines as `[+N lines]`.
   - One log and several go through the same `merged_query`, so rows read the same either way, and JSON rows always name their log. A log's matches stay in file order, and only two or more logs with matches go through `merge::merge_order`, since that reads every row's time.
   - `--newest-first` reverses the matches before paging, so `--offset` pages back in time. It's done in the CLI, so the engine's `Query` is unchanged.
   - `--fold` is also done in the CLI, by `folded_page`, after the timeline is built and reversed if asked. From `--offset`, it reads matches 1,000 at a time, each log's together with `read_records`, and folds a match into the line before when it's from the same log with the same template, `summary::normalize` of its message, as `trace` does. It stops before the line after `--limit`, or after 20,000 matches, so a very long run still ends a page. `--offset` keeps counting matches, so `next_offset` is the first match not read, and `matches_shown` says how many the page's lines hold. Lines carry `repeats`, `last_row` and `last_timestamp`, shown as trace's bracketed label.
   - `--context N` is also done in the CLI, after paging: `merged_query` reads the N rows either side of each match on the page with `query::read_record`, unfiltered, as its JSON `before` and `after`. Lines output (`row_lines`) puts consecutive matches from one log whose rows touch or overlap into one group, keyed by row number, so no row prints twice, and indents the rows that aren't matches. It's capped at 50 rows a side.
   - `summarize --format lines` turns either kind of summary into `#`-headed sections: logs with problems, problem patterns as `count level last_seen file | template`, error spikes and error codes. A code's readings with the same text, such as an HRESULT and the Win32 code it wraps, show once. `--no-examples` empties each pattern's `example`, which the engine then leaves out of the JSON. Codes are looked up from the examples first.
   - Summaries list gaps of a day or more with no rows, the five longest in time order, for a PC that was off or asleep. `activity::Activity` keeps stretches of time with rows, where rows less than a day apart are one stretch, and only sorts and joins them when asked for gaps, when another log's are added, or past 4096 stretches. So a row written out of time order adds a stretch rather than a false gap, and memory stays small. The summary's row loop feeds it every row in the time range, even rows `--exclude` leaves out, since any row shows the log was written. A summary of several logs absorbs each log's `Activity`, kept in `Summary` but not serialized, so a gap there means no log wrote anything.
   - **Setup** (`traceview setup`, or Tools > Set up for AI agents...) gets agents using the CLI with no editing by hand. It's in `crates/traceview/src/setup.rs`, and works for this Windows user only, with no administrator rights:
     - It copies the EXE to `%LOCALAPPDATA%\Programs\TraceView`, through a `.new` file swapped in, so a failed copy never leaves half an EXE.
     - It adds that folder to the end of the user's PATH, through `tv_platform::UserPath`. That reads and writes `HKEY_CURRENT_USER\Environment` as stored, so `%USERPROFILE%` entries keep their variables and the value keeps its type, then broadcasts `WM_SETTINGCHANGE` so new programs see it. Tests use a scratch key instead.
     - It writes one skill, `SKILL.md`, for each agent whose folder it finds: `%USERPROFILE%\.claude\skills\traceview` for Claude Code, `%USERPROFILE%\.agents\skills\traceview` for Codex and the ChatGPT app, found by `%USERPROFILE%\.codex` or `CODEX_HOME`, and `%USERPROFILE%\.copilot\skills\traceview` for GitHub Copilot. All follow the Agent Skills standard, so the file uses only its fields. Copilot CLI also reads `.agents\skills`, so with Codex there too it finds the same skill twice. The skill names the installed EXE's full path, for agents started before PATH changed, and sends agents to `--help` for options, so new options don't make it stale.
     - A `metadata` line marks the skill as TraceView's. Setup updates and removal deletes only a skill with that mark, never one someone else wrote.
     - `setup::refresh_skills` keeps the skills current after an update, as the skill text is built into the EXE. `main` calls it on every run, from the viewer or the command line, except `traceview setup`, which asks first. It does nothing unless the running EXE is the installed copy, so a build or a portable copy never touches them. It reads the three skill files and rewrites only one that has the mark and differs. It never adds one, as that's a new change setup asks about. A skill is written beside itself as `SKILL.md.<pid>.new` and renamed into place, so an agent reading it, or two commands refreshing it at once, never see half a file. Errors are ignored, and it's tried again on the next run.
     - Both setup and removal describe the change first. The CLI asks on the console, where no answer, as when an agent runs it, means no, and `--yes` skips asking. The app asks with `Command::Confirm`, an OK and Cancel box, and runs the confirmed command only on OK.
     - Removal can't delete a running EXE, so when it runs from the installed copy, it moves that EXE to the temp folder, which Windows allows, and removes the folder.
     - `setup --print` and Tools > Copy instructions for AI agents give the same instructions as text, for any other agent's instructions file. Setup never edits a `CLAUDE.md` or `AGENTS.md`, since those are the user's own.
2. **Local stdio MCP server** (`traceview mcp`), a thin layer over the CLI's functions. Not built. Tools:
   - `open_log`
   - `summarize`: groups repeated messages into patterns with counts, first and last seen, and spikes
   - `query`: always paged and capped
   - `get_context`, `lookup_error`, `correlate`, `tail`
3. **Links between tech and agent.** Not built. Findings cite a file and row, and a `traceview://` link or `traceview open --line` jumps there in the GUI. A "Copy for AI" action packages selected rows with context, format and looked-up error codes.

### Rules

- The engine crate must not depend on any UI code.
- Query and result types must be serializable with `serde`, so every front end shares them.

### Security requirements for the MCP work

- Log text is untrusted and can contain prompt injection, so tool results must mark it as data.
- The server is read-only over logs.
- Redaction of sensitive data is available as an option.
- Stdio only, with no network listener.
- Access is limited to folders the tech allows.
- Agent control of the GUI is opt-in.

## Event logs

Windows event logs are binary, and read through Windows' own event log API, so `tv-platform::events` does the reading and the engine never sees the format.

- **What's read:** a saved `.evtx` file, here or on another PC's share, or one of this PC's logs by name, written `eventlog:System` where a path would go. The files under `C:\Windows\System32\winevt\Logs` need administrator rights, but most logs read by name without them, as in Event Viewer.
- **Messages:** `EvtFormatMessage` writes each message as Event Viewer does, from the message files of the providers installed on this PC, which Windows loads as data. When this PC has none for a provider, as for a log from a PC with other software, the event's own values are shown instead, in TraceView's words.
- **Rows:** `traceview::events` writes the events to a temporary text file as `Format::Event` rows, which the engine then opens like any log, so filters, find, merging, summaries and the command line work on events with nothing else to learn. Times are converted to this PC's time zone with its offset, as for IIS. Event text is untrusted, as any program can write events: the record separator that starts rows is taken out of it, as are tabs and line breaks in the one-line fields, so a crafted event can't make rows of its own.
- **Speed:** writing out the messages takes about 90% of the time, so the log is split evenly across up to 16 threads, each with its own query that seeks to its stretch, and the stretches are written in order. The System log of 53,000 events reads in about 1.7 s on 24 threads, against 5.2 s on one.
- **The copy is temporary,** so logs such as Security don't stay behind in the user's profile. The command line deletes it as soon as the engine has it open: the engine opens files allowing deletion, so Windows finishes deleting it when the log is closed, even after a crash. A log read this way is shown under its own path or name, with `LogFile::show_as`. The viewer keeps the copy in an `events::Feed` with the tab's source, and deletes it when the tab closes. Copies left by a crash are cleared a day later.
- **Following:** for one of this PC's logs, the feed's thread asks every two seconds for events after the last record written, and appends them to the copy, so the engine's ordinary live tail shows them. A copy is never opened with a custom format or the index cache, since it's TraceView's own text and gone when it closes.

## Crash dumps

A program's crash dump is binary. `tv-engine::dumps` reads it in safe Rust, from Microsoft's published layout, so it's covered by the engine's tests and fuzzing and needs nothing from Windows. `traceview::dumps` writes what it finds as rows.

- **What's read:** minidumps, the one format Windows Error Reporting, procdump, Task Manager and debuggers all write, small or full. The reader takes the header and its list of streams, then four streams: system information (Windows' version and build, the CPU, the processor count, and workstation or server), misc information (the process ID and when it started), the exception (its code, address, thread and parameters) and the module list (each module's base address, size, file version and path). The program's memory, handles and token are never read, as they can hold passwords and secrets, and a test counts the bytes read to hold it to that. Blue-screen dumps start with `PAGEDUMP` or `PAGEDU64`, another format, and are refused with a message for now.
- **Reads:** the reader is generic over `Read + Seek`, like `zips`, and reads only what it needs: the header, the stream list, each stream, and the modules' names in one block when they lie within 8 MiB of each other, as writers keep them. So a full dump of several gigabytes on a share takes a handful of reads.
- **Untrusted input:** every offset and length is checked against the file. At most 1,000 streams and 10,000 modules are read, and names are cut at 1,024 characters, so a crafted dump can't make it allocate much, even by pointing every module at one name. Control characters in names are replaced, so a name can't start a row. A stream that's damaged is left out and named in a Warning row, so the rest still shows, while a damaged header or a failed read is an error. Random-input tests and the `read_dump` fuzz target cover it.
- **Rows:** the summary is written to a temporary text file as `Format::Dump` rows, which the engine opens like any log, as event logs are, so filters, find, merging, summaries and the command line work on dumps. Modules come first, then the process, the PC and the exception, as a log opens at its end, so the crash is the row seen first, and `--newest-first` lists it first. A dump is one moment, so every row takes the time it was written, in this PC's time zone. A row at the time the process started would make summaries report the days it ran as a gap. The program is the first module named `.exe`. The exception's address is shown as `module+offset` with that module's version, or as an address in no loaded module, as for .NET code compiled while it ran. The code is written in hex, so Error Lookup and summaries explain it as they do in logs.
- **The copy is temporary,** as an event log's is: the viewer keeps it in an `events::Feed` that follows nothing and deletes it when the tab closes, and the command line deletes it as soon as it's open. Its file name starts with `dump-`, so copies left by a crash are cleared with event logs'.
- **Not read:** function names and stacks, which need symbols; each thread's top frame, which needs each CPU's register layout and is rarely more than a wait in `ntdll`; and module dates, which Windows' own modules fill with a build hash. A .NET program's crash shows as `0xE0434352` in `KERNELBASE.dll`, since the .NET exception isn't in these streams.

## Updates

The viewer keeps the copy `traceview setup` installs up to date. The command line never checks, so a command an agent is running is never touched, and a copy that isn't a signed release never checks at all.

- **When:** once a day at launch, on a background thread, and from Help > Check for updates. The time of the last daily check is an empty file's time, `%LOCALAPPDATA%\TraceView\update-checked`, so a check that fails isn't tried again at every launch. A day here is 20 hours, so opening TraceView at about the same time each day still checks daily.
- **What it asks for:** `releases/latest/download/SHA256SUMS.txt` on GitHub. That never gives a draft or a pre-release, and isn't held to the API's limit of 60 requests an hour, which a whole office behind one address could reach. The release's EXE for this PC, `TraceView-<version>-<arch>.exe`, is downloaded only if it's newer. Releases publish their EXEs on their own, so TraceView never unpacks a zip. Downloads go through WinHTTP, which uses the PC's proxy settings and Windows' TLS, so no networking or TLS crate is built in.
- **What's checked:** the final address is GitHub's, the SHA-256 matches, Windows trusts the signature, the signer's subject and root match the running copy's, and the version resource matches the listed version. [SECURITY.md](../SECURITY.md) has the full list.
- **Already installed:** before downloading, a check looks whether the installed copy is already the release, or newer, as when the check at launch put it in place and Help > Check for updates follows in the same window. It compares the file's SHA-256 with the release's as well as its version, because Windows reads the version resource of the file a process was started from out of the running copy, not the file now on disk at that path.
- **The swap:** the download is written beside the installed copy, then held open, allowing others to read or rename it but not change it, while it's checked again and renamed into place. Windows lets a running EXE be renamed but not replaced, so the installed copy is first renamed aside, to the first free name of `traceview.exe.1.old`, `traceview.exe.2.old` and so on, which a later launch deletes once nothing runs it. Each gets its own name because a copy renamed aside by an earlier update may still be running, and Windows won't rename a file over it. If putting the new one in place fails, the old one is renamed back.
- **What it says:** in the status bar, only when there's news. A check someone asked for says how it went in a box, including why nothing changed.
- **Turning it off:** Help > Check for updates automatically, the `check_for_updates` setting, or a `DisableUpdates` DWORD under `SOFTWARE\Policies\TraceView` in `HKEY_LOCAL_MACHINE` or `HKEY_CURRENT_USER`, read at launch.
- **Tried for real:** the first update, from 0.13.0 to 0.13.1 on 2026-11-20, installed the release's EXE byte for byte over the copy setup installed, from Help > Check for updates, seconds after the release was published.

## Open questions

- **The GUI** is designed in [GUI-DESIGN.md](GUI-DESIGN.md), including how one EXE serves both the CLI and GUI.
- **A real no-GPU VM and slow RDP links** are still untested.
- **ConfigMgr and Windows Update error text away from ConfigMgr.** CMTrace's text covers clients and site servers. A PC with neither, such as one that logs were copied to, gets it only from a copy of `CMTrace.exe` put in TraceView's folder, and a console's `srsresources.dll` hasn't been tested.
- **Time zones,** which merging files from different zones will need. IIS logs, which are in UTC, are shown in this PC's zone, but a ConfigMgr log from a server in another zone still shows that server's clock.
- **Index memory.** 10 bytes per row is simple, but timestamps could be packed further if large logs need it.
