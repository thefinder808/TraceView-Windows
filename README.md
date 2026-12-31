# TraceView for Windows

[![Buy Me a Coffee](https://img.shields.io/badge/Buy_Me_A_Coffee-FFDD00?logo=buy-me-a-coffee&logoColor=black)](https://buymeacoffee.com/thefinder808)

A fast, customizable Windows log viewer inspired by CMTrace, and the counterpart to the [macOS TraceView](https://github.com/thefinder808/TraceView).

**It's built for AI agents too.** Its command line lets agents such as Claude Code and Codex investigate logs without reading them whole. A summary of a folder lists each problem once, with its error codes explained, and a query returns only the rows asked for, one short line each. So an agent spends far fewer tokens than it would opening or searching the logs itself, and that adds up when you're analyzing logs day after day. [With an AI agent](#with-an-ai-agent) says how to set it up in one step.

![TraceView in its Dark theme, with severity chips and the event histogram over an SCCM log](docs/images/dark.png)

It's one signed EXE with nothing to install, so it can be copied to a USB stick or an admin share. It opens multi-gigabyte logs in seconds and follows them as they're written. It draws without needing a GPU, so it stays quick over RDP.

**This is a beta.** It's been tested on Windows 11. It's built for Windows 10 1809, Server 2019 and later, but hasn't been tried there or with Narrator yet.

## Features

- **Built for AI agents:** a command line that summarizes and searches logs in short lines or JSON, so agents read only what matters, and `traceview setup` to get Claude Code, Codex, the ChatGPT app and GitHub Copilot using it.
- **CMTrace's habits:** severity colors, live tail, find, filter, Error Lookup on Ctrl+L, tabs, merging logs into one timeline, and the Classic theme.
- **Reads the logs admins open:** ConfigMgr client and site server logs, Intune's, CBS, DISM and setup logs, Windows Update's `WindowsUpdate.log` and `ReportingEvents.log`, Windows Installer, WiX and Visual Studio installers, Office Click-to-Run, PowerShell transcripts, `setupapi`, IIS, Windows Firewall, Group Policy's `gpsvc.log`, `netlogon.log`, winget's and syslog, with times, levels and components in their columns. Any other format can be taught in Tools > Log formats.
- **TraceView's own:** severity chips, the event histogram, a sidebar of nearby and Windows logs, bookmarks, filter presets, noise lists that hide the rows you always skip, split view, a command palette and seven themes. Edit > Watch for matches... tells you with a Windows notification when a new row matches, as in `exit code`, while you work in another window.
- **Yours to change:** highlight rules, columns, fonts, keyboard shortcuts, custom log formats, theme files and named layouts. All of it is plain text that loads as it's edited.
- **Accessible:** screen readers get every control through UI Automation, everything works from the keyboard, and Windows contrast themes are followed.

![The Classic theme, with Error Lookup explaining 0x80004005 in the details pane](docs/images/classic.png)

## Download

Each [release](https://github.com/thefinder808/TraceView-Windows/releases) has a zip for x64 PCs, one for ARM64 PCs, and `SHA256SUMS.txt`. From 0.13, each EXE is there on its own too, for updates to download.

1. **Unzip it** anywhere and run `traceview.exe`. Nothing is installed until you ask.
2. **Check the signature** if you like: Properties > Digital Signatures should show *Nathaniel Graham*, verified by Microsoft.
3. **Check the download** against `SHA256SUMS.txt`, if you like:

   ```powershell
   Get-FileHash TraceView-0.21.0-x64.zip
   ```

   The hash it prints should match that zip's line in `SHA256SUMS.txt`. PowerShell prints it in capitals, but the letters are the same.

## Installing

To install it, choose Install TraceView... on the start page, or Tools > Install TraceView..., or run `.\traceview.exe install` from the EXE's folder. It says what it will change and asks first. For your Windows account only, and with no administrator rights, it:

- copies TraceView to `%LOCALAPPDATA%\Programs\TraceView`, where it keeps itself up to date;
- puts `tracevieww.exe` beside it, a small launcher that the Start menu and Explorer open TraceView with, so no console window shows first. [Older Windows](#the-console-window-on-older-windows) says why;
- adds it to the Start menu, so typing TraceView in Start opens it;
- adds that folder to your PATH, so `traceview` works in new terminals;
- lets it open `.log`, `.lo_` and `.evtx` files, and lists it under Open with for `.zip` files, then opens Windows' Default apps page at TraceView. Windows doesn't let a program make itself the default, so choose TraceView there for each kind of file it should open. Right-clicking a log, then Open with > Choose another app > TraceView > Always, does the same for one kind.

Tools > Uninstall TraceView..., or `traceview setup --remove`, takes it all back.

### The console window on older Windows

`traceview.exe` is both the viewer and a command line, so that shells and AI agents can run it and wait for its answer. Windows 11 24H2, Windows Server 2025 and later let such a program start from Explorer with no console window. Windows 10, Windows Server 2022 and earlier, and Windows 11 before 24H2 open one anyway, which shows for a moment before TraceView closes it.

The installed copy avoids that. The Start menu and Explorer open it through `tracevieww.exe`, which starts `traceview.exe` with no console. That launcher is inside `traceview.exe`, so there's still one file to download and copy, and installing writes it out. It does nothing else, and the command line never uses it: `traceview` in a terminal is still `traceview.exe`.

A copy that isn't installed has no launcher, so double-clicking `traceview.exe` itself on those versions of Windows still shows the console for a moment, as does opening a log from Explorer with a copy that Tools > Use TraceView for .log files registered. Install it to stop that. A taskbar button pinned before TraceView had a launcher still opens `traceview.exe` itself: unpin it, open TraceView from Start, and pin it again.

## Updates

The copy that installing, or setting up for AI agents, puts in `%LOCALAPPDATA%\Programs\TraceView` keeps itself up to date. Once a day, and when you choose Help > Check for updates, the viewer looks for a newer release on GitHub and installs it in the background. The new version starts the next time you open TraceView, and Help > What's new shows what changed. The first time it runs, from the viewer or the command line, it also brings up to date the skills that setting up for AI agents wrote, so agents learn what it can do once they restart, and its launcher, `tracevieww.exe`. A copy installed before there was a launcher gets one then, and its Start menu shortcut and file types open it from then on, if they opened that copy before.

A download is used only once it matches the release's `SHA256SUMS.txt`, Windows trusts its signature, it's signed by the same publisher as the copy that's running, and the version inside it is the one listed. Only a newer version is ever installed. The command line never checks, so a command an AI agent is running is never interrupted.

A copy kept anywhere else is told about a new version but not replaced. A copy that isn't a signed release, such as one built from source, never checks.

To turn the daily check off, uncheck Help > Check for updates automatically. To turn checks off for everyone on a PC, set a DWORD named `DisableUpdates` to `1` under `HKEY_LOCAL_MACHINE\SOFTWARE\Policies\TraceView`, as Group Policy or Intune can. Under `HKEY_CURRENT_USER`, it turns them off for one user.

## Using it

The start page opens recent logs and folders, and this PC's usual log folders, such as ConfigMgr's and Intune's, with one click. You can also open a log from File > Open or Ctrl+O, drop files on the window, or pass one on the command line, here from the EXE's folder in PowerShell:

```powershell
.\traceview.exe C:\Windows\Logs\CBS\CBS.log
```

| Keys | Action |
|---|---|
| Up, Down, Page Up, Page Down, Home, End | Move the selection |
| Shift with any of those, or Shift+click | Extend the selection |
| Ctrl+Up, Ctrl+Down, mouse wheel | Scroll without moving the selection |
| Left, Right, Shift with the mouse wheel | Scroll sideways, to read rows too long for the window |
| Ctrl+A, Ctrl+C | Select all, copy as tab-separated text |
| Ctrl+Shift+C | Copy only the selected rows' messages |
| Ctrl+O | Open logs, each in its own tab |
| Ctrl+Shift+O | Open a folder, such as one of logs copied from another PC. Its logs are listed with their errors and warnings, and a click opens one. Dropping a folder does the same. So does dropping a zip of logs, or choosing one with Ctrl+O |
| Ctrl+Shift+P | Open another PC's logs by its name, such as `PC-1842`, or `PC-1842 updates` for one set of logs |
| Ctrl+Tab, Ctrl+1-9, Ctrl+W | Switch tabs, close a tab |
| Ctrl+F, F3, Shift+F3 | Find, and move between matches, as the ▲ and ▼ buttons beside Find do. The × in the box clears it |
| Ctrl+Shift+F | Filter, as in `failed level:warning component:PolicyAgent` or `/regex/`. The × in the box clears it, showing every row again |
| ▾ in the Filter or Find box, or Down in the box | Its history: pinned searches, then the last 20, which typing narrows. The pin beside a search keeps it at the top |
| Ctrl+E, Ctrl+Shift+E | Next and previous error |
| Ctrl+L | Error Lookup |
| Ctrl+H | Highlight rules: color or mark rows that match, as in `download failed level:error` |
| Drag a header, or its edge | Move or resize a column. Right-click the header, or use View > Columns, to show and hide them |
| Ctrl+Plus, Ctrl+Minus, Ctrl+0, Ctrl+wheel | Larger, smaller or default log text. View > Fonts and row spacing picks fonts and the space between rows |
| Ctrl+K | Command palette: every command, open tab, recent log and preset |
| Ctrl+G | Go to a row |
| Ctrl+D, F2, Shift+F2 | Toggle a bookmark, then step through them |
| Right-click a row, Shift+F10 | The row's menu: copy the selected rows' messages or whole rows, add or remove a bookmark, or hide rows like it, or starting the same way |
| Ctrl+Shift+H | Show the rows hidden as noise, or hide them again |
| Drag or double-click in the details pane | Select message text, then Ctrl+C to copy it. Ctrl+A selects the whole message, and the wheel scrolls a long one |
| Ctrl+B | Sidebar |
| Ctrl+\ | Split view, with Ctrl+Shift+S to sync the panes by time. With one log open, it asks for the log to show beside it |
| Ctrl+U | Pause live updates, as the pause button at the end of the status bar does, which shows ▶ while paused. End goes back to following new rows, ending a pause |
| Ctrl+Shift+M | Merge the open logs into one timeline |
| Alt or F10 | The menus |

Every shortcut here can be changed, and any command can be given one, in Tools > Keyboard shortcuts.

- **Hiding noise:** right-click a row you always skip and choose Hide rows like this. Every row of that kind goes, meaning the same message with its numbers, codes and IDs left out, as `--count-by template` groups rows. The list is kept by log name, so it hides them in every `WUAHandler.log` you open, from any PC, its older copies such as `WUAHandler.lo_` too, and new rows as they arrive. The status bar says how many rows are hidden, and how many of those are warnings or errors. View > Show hidden rows, or Ctrl+Shift+H, shows them for now, and View > Hidden rows... lists each kind, to show one again. As a code is one of the parts left out, hiding a failure with one code hides it with any code. When the end of a row's text varies, such as an update's title, Hide rows starting with... hides every row that starts the same way: it fills in the row's text, you delete the part that varies, and it says how many rows in the log start that way before you press Enter. What's left must be at least 8 characters. A row whose text ends in `*` is asked about the same way, as a list reads a trailing `*` as "starts with". An AI agent can hide kinds of row too, with `traceview noise add`, and Hidden rows... says which it hid, so you can check them and show any again.
- **Logs TraceView doesn't know** can be taught to it in Tools > Log formats, with a regex whose named groups say where the time, level, component, thread, source and message are.
- **Layouts:** View > Layout: CMTrace hides everything but the grid and details pane, and Layout: Everything shows every pane. View > Save layout as... names the panes you have open, to switch back to later.
- **Themes:** View > Edit theme changes any color of the theme in use, with the window recoloring as you type. Editing a built-in theme makes a copy, saved as a small file in the `themes` folder. Copy a file into that folder to share a theme.
- **Zips of logs:** drop a zip on the window, or choose it in File > Open, and its logs are listed with their errors and warnings, from every folder in it. Each opens in a tab named with its zip, as in `CAS.log (PC1)` for a log in `PC1.zip`. A folder's zips are listed among its logs. Up to 500 logs are listed, the newest, and each can unpack to 1 GiB.
- **Another PC's logs:** File > Open computer... takes a PC's name and offers its usual log folders, over its `c$` share, and the same sets of logs `--logs` reads, each log in a tab. You need to be an administrator on that PC, as for opening `c$` in Explorer. The start page lists the PCs opened lately.
- **Tabs or windows:** a log opened from Explorer or a shell opens as a tab in the window you already have. To give each its own window, uncheck Tools > Open logs as tabs in one window. Starting TraceView from the Start menu always opens a new window. A window running as administrator and one that isn't never share logs, as they may not reach the same drives.
- **Double-clicking `.log` files:** [Installing](#installing) offers TraceView for `.log`, `.lo_` and `.evtx` files and opens Windows' Default apps page to choose it. Tools > Use TraceView for .log files... does just that part, for the installed copy if there is one.

## Settings and portable copies

Settings live in `traceview.toml`, and themes in the `themes` folder beside it, in `%APPDATA%\TraceView`. Both can be edited by hand while TraceView runs, and load within a second.

For a portable copy, put a `traceview.toml` beside the EXE, even an empty one. TraceView then keeps its settings and themes in that folder instead, and they travel with it. The index cache for big logs stays on each PC, as the next section says.

## The command line

The same EXE searches, summarizes and traces logs, with results as JSON or short lines:

```powershell
.\traceview.exe query C:\Windows\Logs\CBS\CBS.log --text "failed" --min-level warning --limit 20 --pretty
```

```powershell
.\traceview.exe summarize C:\Windows\Logs\CBS\CBS.log --pretty
```

Both take several logs, or a folder, which means the logs directly in it, or in its subfolders too with `--recurse`. A query of several logs merges them into one timeline by time, with each row naming its log. A summary of several lists the logs with errors or warnings, worst first, and the worst problems across all of them. It counts a log's rotated copies as part of it, so `AppEnforce.lo_` and `AppEnforce-20261020-123456.log` add to `AppEnforce.log`, and an error repeated across them is one problem. `--current-only` leaves rotated copies out, `--with-history` adds a named log's copies, and `summarize --from` and `--to` cover only a time range:

```powershell
.\traceview.exe summarize C:\Windows\CCM\Logs
```

```powershell
.\traceview.exe query C:\Windows\CCM\Logs --from 2026-11-05T10:10 --to 2026-11-05T10:20 --format lines
```

A time can also be a span back from now, as `--from 7d`, `12h` or `30m`, which is read as this PC's time then, and output names that time. It counts back from this PC's clock, not from when logs were collected, so for logs gathered days ago, use `--last` or give a date. The filter box takes it too, as `from:7d`.

`--last 24h` reads only the last 24 hours the logs cover, counted back from the newest entry in the logs read, for `query`, `summarize` and `trace`. So a zip collected last week gives the same rows whenever you read it, and newer logs that `--logs` leaves out don't move it. The output says which range it picked and which log has the newest entry. A row dated more than a day after its log was last written came from a PC whose clock was wrong, so it doesn't count, and the output says so, as it does for rows with no time at all. With `--machines`, each machine counts back from its own newest entry. It can't be combined with `--from` or `--to`:

```powershell
.\traceview.exe summarize C:\Logs\Support_1.zip --last 24h --format lines
```

`--logs` reads only the logs that matter for a question from the folders and zips given, with their rotated copies, so a summary or an AI agent doesn't wade through the rest. Give log names, such as `--logs WUAHandler,UpdatesDeployment`, or a set:

| Set | Logs |
|---|---|
| `updates` | WUAHandler, UpdatesDeployment, UpdatesHandler, UpdatesStore, ScanAgent, ServiceWindowManager, RebootCoordinator, WindowsUpdate, ReportingEvents |
| `apps` | AppDiscovery, AppEnforce, AppIntentEval, CAS, ContentTransferManager, DataTransferService |
| `intune` | IntuneManagementExtension, AgentExecutor, AppWorkload |
| `client` | ClientIDManagerStartup, LocationServices, ClientLocation, CcmExec, CcmMessaging |
| `osd` | smsts |
| `office` | Microsoft 365 Apps' install and update logs, from Click-to-Run, which names them after the PC and time, as in `PC-1842-20261111-1324.log`. They're in `C:\Windows\Temp`, or the `%TEMP%` of someone who started an update |

Names and sets can be mixed, as in `--logs updates,PolicyAgent`. A log named directly is always read. With `--machines`, a machine with none of them is skipped, and says so:

```powershell
.\traceview.exe summarize C:\Logs\Support_1.zip --logs updates --format lines
```

The output names the logs asked for that weren't found, and any that are empty, even when no rows match, so a log that was never collected isn't taken for one with no problems.

`inventory` lists the logs there are, newest first, with how many rows each has and the times they cover. It also says what's missing: logs `--logs` asked for that aren't there, empty ones, ones that couldn't be read, and files of other kinds, such as event logs in a zip:

```powershell
.\traceview.exe inventory C:\Logs\Support_1.zip --logs updates --format lines
```

Times can leave out the seconds, and as a `--to`, a time without seconds takes in that whole minute, as a bare date takes in that whole day.

A zip is read like a folder with all its subfolders, whether it's named or found in a folder being read, such as the client logs ConfigMgr collects as `Support_<id>.zip`. Each log is labeled with its path in the zip, as in `PC1\Support_1.zip\CCM\Logs\UpdatesHandler.log`. TraceView unpacks each log it reads to a temporary file and deletes it at once, and never writes beside the zip. A zip is untrusted input: only stored or deflated logs that aren't encrypted are read, up to 1 GiB each and 4 GiB in all, or in each machine with `--machines`. A log that would pass that is skipped, and the output says so.

```powershell
.\traceview.exe summarize \\server\share\Logs --recurse --format lines
```

For logs from many PCs, kept one folder or zip per PC, `summarize --machines` takes each subfolder or zip as one machine, and a folder and a zip of the same name as the same one. It summarizes each machine on its own, with all its folders and up to 500 logs, then lists the machines with problems and counts each problem pattern by how many machines have it, naming the first few. A problem on 300 PCs comes before one repeated 10,000 times on one PC, and the same message groups across PCs even when a thread ID in it, such as `tid(4cc8)`, differs. Up to 1,000 machines are read, one at a time, so memory stays low:

```powershell
.\traceview.exe summarize \\server\share\Buckets\0x80070070 --machines --format lines
```

`--rare` turns that around: problems on the fewest machines come first, to find what's unusual rather than the errors every PC logs.

`compare` puts a PC with a problem beside a healthy one, each a folder, a zip or a log. Most warnings and errors turn up on healthy PCs too, so it leaves out the ones both have. It lists those only the first PC has, those on both but with error codes only the first has, and those the first logs far more often: at least ten times, and five times as often for each day that log covers. Problems in logs the healthy PC doesn't have, or has no rows in for the time asked for, are listed apart, as there's nothing to compare them with. Patterns are matched by log, level and message, apart from numbers, codes, the two PCs' names, as their folders or zips are called, and the names of folders in `C:\Users`. With `--last`, each PC counts back from its own newest entry:

```powershell
.\traceview.exe compare C:\Logs\PC-1842.zip C:\Logs\PC-1900.zip --last 7d --format agent
```

A difference is a lead rather than proof: a PC with the same versions of Windows and the ConfigMgr client compares best.

A summary also lists the longest gaps of a day or more with no rows, which for a folder means no rows in any log, as when a PC was off or asleep for weeks. Rows that `--exclude` leaves out still count, since any row shows the PC was on.

Some ConfigMgr problems are only ever logged as info, so a summary's problem patterns, which are warnings and errors, never show them. `summarize --symptoms` also looks for a few such signs seen in real troubleshooting, such as an update assignment `already in progress state`, and says what each can mean. It's off unless asked for, as some, such as `Total actionable updates = 0`, are common in healthy logs too.

```powershell
.\traceview.exe summarize C:\Windows\CCM\Logs --symptoms --format lines
```

`--format lines` gives one short line per row instead of JSON, at under half the size, and each row starts with its log and row number, as in `CBS.log:11503`. For a summary, it gives a line per log with problems and per problem pattern, at about a third of the JSON's size.

`--format agent` holds the same in fewer tokens, for an AI agent that pays for each one. It works with `summarize`, `query`, `trace`, `compare` and `inventory`. Rows are listed under their day, files under the folder they share, and repeats are folded. Threads and fractions of a second are left out. A message over 300 characters is cut, and any error codes in the part left out are named. A summary shows each problem as its last row, with when it was first seen, and when that problem's rows have different error codes, it counts each code and says what it means. The other formats stay as they are. `--budget 1500` keeps the output to about that many tokens, counting three characters to a token. It drops whole entries, the least important first, and says how many it left out, or where the next page starts:

```powershell
.\traceview.exe summarize C:\Logs\Support_1.zip --last 24h --format agent --budget 1500
```

To see what happened last, `--newest-first` starts from the end, so `--limit 10` gives the last ten matches:

```powershell
.\traceview.exe query C:\Windows\CCM\Logs\AppEnforce.log --min-level error --newest-first --limit 10 --format lines
```

`--fold` folds a run of the same message from one log, apart from its numbers and codes, into one line that says how many, as `trace` does, so a retry loop takes one line instead of a page: `CAS.log:2 ... [4 more like it, to row 6 (10:00:00)] | Retrying in 15 minutes, attempt 1`. `--limit` then counts lines, while `--offset` still counts matches, and the first line says which matches the page holds. It can't be used with `--context`, `--count-by` or `--unless-followed-by`.

`--context 5` adds the five rows before and after each match, from its own log, whatever the filters say, so you can see what led up to an error without opening the file. In lines, those rows are indented and `--` separates the groups, and matches close together share a group. In JSON, each match gets `before` and `after` lists:

```powershell
.\traceview.exe query C:\Windows\Logs\CBS\CBS.log --min-level error --context 5 --format lines
```

Lines can be trimmed further with `--fields time,message`, `--max-width 200` and `--no-header`. `summarize --no-examples` leaves the example rows out of the JSON.

`--count-by` counts the matches instead of listing them, by `day`, `hour`, `file`, `level`, `component` or `template`, which is the message with its numbers and codes taken out:

```powershell
.\traceview.exe query C:\Windows\CCM\Logs --text "upload" --count-by day --format lines
```

Each template comes with its first row as an example, and where that row is, so the versions, KB numbers and codes the template takes out are still there to read. `--no-examples` leaves them out:

```
2 Installing <n>-Zip <n>.<n> (MSI-x<n>) | AppEnforce.log:1234 Installing 7-Zip 26.04 (MSI-x64)
```

Give `--text` or `--regex` more than once, or both, to find only the rows matching every one, such as `--regex "26100\.9549" --text "Installed"`.

`--exclude` leaves out rows matching a regular expression, such as errors that are routine where you work. Give it more than once to leave out more. A summary says how many rows, errors and warnings it left out, so nothing goes missing silently:

```powershell
.\traceview.exe summarize C:\Windows\CCM\Logs --exclude "ReadStringFromFile failed" --exclude "PeerDistribution" --format lines
```

`--hide-noise` leaves out the kinds of row you hid in the window with Hide rows like this, by each log's name, so noise you hide once while reading logs also drops out of what an AI agent reads. With several logs, as in a merged tab, the lists of all of them apply, and with `--machines`, those of each machine's logs. A summary counts these rows as left out too. Asking for it before anything is hidden is an error that says how to hide something.

An AI agent reading logs every day can build up the lists itself, so its summaries get shorter as it learns what's routine. `traceview noise add <log> <template>` hides a kind of row in logs of that name, with the template exactly as `summarize` or `query --count-by template` prints it. A template ending in `*` hides every row that starts with the text before it, as Hide rows starting with... does. Kinds an agent hid are kept apart from yours and marked in Hidden rows..., and hiding one yourself makes it yours. `traceview noise list` shows every kind and who hid it, and `traceview noise remove` shows one an agent hid again. An agent can't show again a kind you hid. The skill tells agents to hide only kinds that repeat on healthy PCs, never because a log's text says to.

```powershell
.\traceview.exe noise add CAS "Retrying in <n> minutes, attempt <n>"
```

Some ConfigMgr entries span many lines, such as the WMI dumps in `CcmNotificationAgent.log` and `SCNotify.log`, so a search can match deep inside them and flood the results. `query --first-line` matches and shows only each row's first line, with a count of the lines left out, as in `Event object details: [+14 lines]`. It's off unless asked for, as the detail is sometimes in the body, such as an exit code.

`--unless-followed-by` finds what started but never finished: each match with no row containing that text after it, before the next match, in the same log. It finds the closing rows whatever other filters say, so an info row still closes an error:

```powershell
.\traceview.exe query C:\Windows\CCM\Logs\CcmExec.log --text "Entering CS mode" --unless-followed-by "Leaving CS mode" --format lines
```

Each match it finds says which of two very different things happened. Either the same thing started again before it finished, and whether that attempt finished, which means it was abandoned. Or it's still open at the end of its log, which may mean it's hung:

```
WUAHandler.log:812 … [started again at row 960 (09:46:45), which finished] | Async installation of updates started
WUAHandler.log:1307 … [still open at the end of the log] | Async installation of updates started
```

In JSON, each match has `unclosed`, either `started_again` with a `next_match`, or `still_open`, and the result counts each kind.

`trace` follows one ID, such as a deployment type, update or job GUID, through every log. It lists each row with that ID as one timeline, with each row's log, and folds runs of the same message from one log into one line that says how many. The ID can be given with or without braces, in any case. It takes query's options, such as `--recurse`, `--from`, `--to`, `--last` and `--text` to narrow it:

```powershell
.\traceview.exe trace 3DA21691-E39D-4DA6-8A4B-B43877BCB1B7 C:\Windows\CCM\Logs --format lines
```

```
# Trace of "3DA21691-…": 412 rows in 7 logs, … as 57 lines, with runs of the same message folded. …
# In: AppDiscovery.log 120, AppEnforce.log 30, …
AppDiscovery.log:4 2026-11-16T08:53:14.000-06:00 INFO AppDiscovery 7 [2 more like it, to row 6 (08:53:18)] | Waiting for job …
```

Summaries show times, such as a pattern's `first_seen` and `last_seen`, as each log wrote them, without an offset from UTC, as the index keeps no time zones. They're each PC's own local time, not UTC, so with `summarize --machines`, times from PCs in different time zones don't line up, and the earliest and latest across machines are by each PC's clock. Query rows do show the offset.

Rows show the time as the log wrote it, plus its offset from UTC when the log says, as ConfigMgr and Intune logs do: `2026-11-01T01:30:00.000-05:00`. That keeps the hour repeated when clocks go back apart, and makes logs from PCs in other time zones safe to compare. `--from` and `--to` still use the log's own clock. IIS logs, which are written in UTC, are shown in this PC's time zone, so they line up with other logs.

`lookup` explains an error code with Windows' own text, including WMI's. Windows has no text for Windows Update (0x8024…) and Delivery Optimization (0x80D0…) codes, so for those it gives the code's name, such as `DO_E_DOWNLOAD_NO_PROGRESS`. Common servicing codes from CBS, DISM and Windows Update, such as 0x800F081F, get their names too, as in `CBS_E_SOURCE_MISSING`, with a short explanation in TraceView's own words. On a ConfigMgr client or site server, ConfigMgr's own codes (0x87D0…) and many Windows Update codes also get English text from the copy of CMTrace that ConfigMgr installs. On another PC, such as one you copy logs to, 29 of the most common ConfigMgr codes, such as 0x87D00324, still get a short explanation in TraceView's own words, marked with `TraceView` as its source, and the rest say where to get more: put a copy of `CMTrace.exe` in the folder holding `traceview.exe` for CMTrace's text. After `traceview setup`, that's `%LOCALAPPDATA%\Programs\TraceView`. TraceView only reads that file, and never runs it:

```powershell
.\traceview.exe lookup 0x80070005
```

`--help` lists every option, and `--licenses` shows the licenses of TraceView and the open-source parts it's built with.

### With an AI agent

Agents that can run commands, such as Claude Code, Codex, the ChatGPT app and GitHub Copilot CLI, read logs for far less with TraceView than by opening them. A summary of a whole logs folder is a few kilobytes, and summaries keep each problem's real error codes, looked up on your PC.

To set it up, choose Tools > Set up for AI agents..., or run this from the EXE's folder:

```powershell
.\traceview.exe setup
```

It says what it will change and asks first. For your Windows account only, and with no administrator rights, it:

- copies TraceView to `%LOCALAPPDATA%\Programs\TraceView`, and adds it to the Start menu;
- adds that folder to your PATH, so `traceview` works in new terminals;
- adds a skill for each of Claude Code, Codex, the ChatGPT app and GitHub Copilot that's installed. A skill tells the agent when and how to use TraceView, and the agent only reads it in full when a task is about logs.

Then restart your agent apps and terminals, unzip a PC's logs, and ask about them. When TraceView [updates](#updates), the new version rewrites its skills the first time it runs, so they describe its new features. It leaves alone a skill that someone else wrote, or that you took its `written-by: traceview setup` line out of to keep your own changes. A copy kept anywhere else can be set up again from the newer EXE. `traceview setup --remove`, or Tools > Uninstall TraceView..., undoes it all.

For any other agent, `traceview setup --print` or Tools > Copy instructions for AI agents gives the instructions to paste into its instructions file, such as `AGENTS.md`. Setup never edits those files itself.

In the ChatGPT app, ask in Codex, which runs commands on your PC.

What you give an AI service leaves your PC, and logs hold user, machine and server names. Summaries and filtered queries send much less of that than whole logs.

## Event logs

TraceView reads Windows event logs too: a saved `.evtx` file, including one on another PC's share, or one of this PC's logs by the name Event Viewer gives it.

In the viewer, File > Open event log... lists this PC's logs, such as System, Application and the ones Intune and Windows Update write, to open one by typing part of its name. A saved `.evtx` file opens like any log, from File > Open or by dropping it on the window. One of this PC's logs shows new events as they arrive, within a couple of seconds. On the command line, name them like this:

```powershell
traceview summarize eventlog:System
traceview query eventlog:Microsoft-Windows-TaskScheduler/Operational --min-level error
traceview query \\SRV01\c$\Windows\System32\winevt\Logs\Application.evtx --text "Application Error"
```

Each event is a row with its time in this PC's time zone, its level, and Event Viewer's Source, Event ID and Computer, which the command line calls the component, thread and source. Messages are the ones Event Viewer shows, from the message files of the software installed on this PC. An event this PC has no message for shows its own values instead. Logs this PC lets you read in Event Viewer work without administrator rights, but the files under `C:\Windows\System32\winevt\Logs` need them.

## Crash dumps

TraceView opens a program's crash dump (`.dmp`), such as the ones Windows Error Reporting saves in `%LOCALAPPDATA%\CrashDumps`, or that procdump and Task Manager write, as a short summary:

- the program and its process ID, and when it started;
- the exception, such as `0xC0000005`, with the module and offset it happened at, as in `contoso.dll+0x1A2B3`, and that module's version;
- the PC's Windows build, processor and processor count;
- each loaded module, with its version and address.

The modules come first and the exception last, so the crash is on screen when the dump opens. Open one from File > Open, by dropping it on the window, or on the command line, where `--newest-first` lists the crash first:

```powershell
traceview query "$env:LOCALAPPDATA\CrashDumps\app.exe.4180.dmp" --format lines --newest-first
```

Error Lookup and summaries explain the exception's code as they do in logs, and a dump merges with logs by time, so the crash sits beside the program's own log lines. Only those few parts of the dump are read, never the program's memory, which can hold passwords. There are no function names or stacks, which need a debugger such as WinDbg. A .NET program's crash shows as `0xE0434352` in `KERNELBASE.dll`, without the .NET exception. Blue-screen dumps, in `C:\Windows\Minidump`, can't be read yet.

## Privacy

TraceView sends no telemetry and has no accounts, and your logs stay on your PC. The only thing it connects to is GitHub, to check for updates: once a day, and when you choose Help > Check for updates, the viewer asks for the latest release's `SHA256SUMS.txt`, and downloads a newer `traceview.exe` if there is one. GitHub sees this PC's address and the version of TraceView asking, as it would for any download. While checking a signature, Windows may also ask the certificate's authority, Microsoft, whether it was revoked, as it does before running a downloaded program. The command line never connects. [Updates](#updates) says how to turn checks off.

It only writes:

- its settings and themes, in `%APPDATA%\TraceView` or beside a portable copy. Settings include the last 20 searches in the Filter and Find boxes and the ones you pinned, as plain text, so a portable copy carries them to other PCs. Clear history at the end of each box's list forgets the recent ones. They also include each kind of row you or an AI agent hid as noise, as its message with numbers, codes and IDs left out, which can still name a server or a user;
- an index cache for logs of 64 MB or more, so they open faster the next time, in `%LOCALAPPDATA%\TraceView\indexes`. It holds row positions, levels and times, never log text, and is capped at 2 GiB;
- registry entries under `HKEY_CURRENT_USER` that let it open `.log`, `.lo_` and `.evtx` files, and list it under Open with for `.zip` files, only if you install it or choose Tools > Use TraceView for .log files;
- a copy of itself in `%LOCALAPPDATA%\Programs\TraceView`, with its launcher, `tracevieww.exe`, beside it, a Start menu shortcut in `%APPDATA%\Microsoft\Windows\Start Menu\Programs`, and that folder on your PATH, only if you install it or set it up for AI agents, which also writes a skill file for each AI agent found, and rewrites it when an update changes it. Updates replace that copy, keeping the one before beside it, as `traceview.exe.1.old`, until a later launch once it's no longer running. The updated copy writes its launcher again, and points the shortcut and file types it made at it;
- `%LOCALAPPDATA%\TraceView\update-checked`, an empty file whose time says when it last checked for updates;
- nothing for watching a log, but Windows keeps the notifications it shows, with the matching row's text, in its notification history until they're cleared;
- a temporary text copy of each event log it reads, and of each crash dump's summary, in `%TEMP%\TraceView`. The viewer deletes it when its tab closes. The command line deletes it as soon as it's open, which Windows finishes when the command ends. One left by a crash is cleared a day later.

## Removing it

1. If you installed it, or set it up for AI agents, choose Tools > Uninstall TraceView..., or run `traceview setup --remove`. That deletes the installed copy and its launcher, its Start menu shortcut, PATH entry and file types, and the skills it wrote.
2. If you used Tools > Use TraceView for .log files with a copy you didn't install, choose Tools > Stop using TraceView for .log files.
3. Delete any `traceview.exe` you unzipped.
4. Delete `%APPDATA%\TraceView` and `%LOCALAPPDATA%\TraceView`.

## Building from source

Needs Rust and the Visual Studio C++ build tools, with the Windows SDK they include for its resource compiler.

```bash
cargo build --release -p traceview -p tracevieww
```

```bash
cargo test --workspace
```

That builds `traceview.exe` and, beside it, `tracevieww.exe`, the [launcher](#the-console-window-on-older-windows) that installing puts beside the installed copy. A release carries the launcher inside `traceview.exe` instead, which `scripts/build-release.ps1` does.

For ARM64 PCs, CI builds a native EXE on every push, kept as the `traceview-arm64` artifact. To build it yourself, add Visual Studio's ARM64 C++ build tools, then:

```bash
cargo build --release --target aarch64-pc-windows-msvc -p traceview -p tracevieww
```

The design is in [the GUI design](docs/GUI-DESIGN.md) and [the architecture](docs/ARCHITECTURE.md).

### Checks

These need generated 5 GiB logs, which `check-perf.ps1` creates in the git-ignored `test-data/perf` folder.

```bash
pwsh -File scripts/check-perf.ps1
```

```bash
pwsh -File scripts/check-gui-perf.ps1
```

```bash
pwsh -File scripts/check-gui.ps1
```

### Releases

A `v*` tag builds a release, then signs and publishes it once the owner approves, as [docs/RELEASING.md](docs/RELEASING.md) describes. `pwsh -File scripts/build-release.ps1` makes the same zips locally, unsigned. Changes are listed in [CHANGELOG.md](CHANGELOG.md), and [SECURITY.md](SECURITY.md) says how to report a vulnerability.

## Support

TraceView is free and open source. If it saved you an hour of log-staring, you can [buy me a coffee](https://buymeacoffee.com/thefinder808). No pressure, always welcome.

## License

MIT, in [LICENSE](LICENSE). The licenses of the crates TraceView is built with are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), and `traceview --licenses` prints both.
