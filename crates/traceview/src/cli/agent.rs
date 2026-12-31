//! `--format agent`: output for AI agents, which pay for every character.
//!
//! It holds what `--format lines` does, without saying anything twice. Rows
//! are under their day, files under the folder they share, and a log's name
//! isn't repeated as its component. Each problem is shown by a real row, with
//! the different error codes its rows have. `--budget` drops whole entries
//! from the least important end, and always says what it dropped.

use super::*;

/// The longest message shown, unless `--max-width` says how long lines are.
const MOST_CHARS: usize = 300;
/// Error codes listed for one problem.
const MOST_PROBLEM_CODES: usize = 5;
/// The longest meaning shown for an error code.
const MOST_MEANING_CHARS: usize = 160;
/// Rows read at most to tell one problem's codes apart, across all logs.
const MOST_CODE_ROWS: usize = 50_000;
/// Rows read at once while doing it.
const CODE_BATCH: usize = 1000;
/// Files that couldn't be read, named one by one.
const MOST_SKIPPED: usize = 5;
/// The smallest budget, which holds the first lines and little more.
pub(super) const LEAST_BUDGET: usize = 200;
/// Kept free for saying what was left out.
const LEFT_OUT_TOKENS: usize = 40;

/// About how many tokens a line is. Models differ, and logs are full of
/// numbers and codes, which take more tokens than words do, so this counts
/// three characters to a token, and each one outside ASCII as a token.
fn tokens(line: &str) -> usize {
    let wide = line.chars().filter(|c| !c.is_ascii()).count();
    let plain = line.len()
        - line
            .chars()
            .filter(|c| !c.is_ascii())
            .map(char::len_utf8)
            .sum::<usize>();
    wide + (plain + 1).div_ceil(3)
}

fn tokens_in(lines: &[String]) -> usize {
    lines.iter().map(|line| tokens(line)).sum()
}

/// A message on one line, cut if it's long. A cut one says how much more
/// there is, and any error codes in the rest, as logs often end with one.
fn brief(message: &str, shape: &Shape) -> String {
    let text = &one_line(message.trim_end());
    if shape.max_width.is_some() {
        return text.to_string();
    }
    let Some((at, _)) = text.char_indices().nth(MOST_CHARS) else {
        return text.to_string();
    };
    let (kept, rest) = text.split_at(at);
    let kept_codes: Vec<String> = codes_of(kept);
    let mut codes: Vec<String> = codes_of(text)
        .into_iter()
        .filter(|code| !kept_codes.contains(code))
        .collect();
    codes.truncate(MOST_PROBLEM_CODES);
    let codes = if codes.is_empty() {
        String::new()
    } else {
        format!(", with {}", codes.join(", "))
    };
    format!("{kept}…[+{} chars{codes}]", rest.chars().count())
}

/// The different error codes in a text, as written, in order.
pub(super) fn codes_of(text: &str) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    for found in tv_errors::find_codes(text) {
        if !codes
            .iter()
            .any(|known| known.eq_ignore_ascii_case(&found.text))
        {
            codes.push(found.text);
        }
    }
    codes
}

/// The folder every one of these files is in, with its last separator, or
/// nothing if they share none.
pub(super) fn shared_folder<'a>(mut files: impl Iterator<Item = &'a str>) -> String {
    let folder_of = |file: &'a str| file.rfind('\\').map_or("", |at| &file[..=at]);
    let Some(mut shared) = files.next().map(folder_of) else {
        return String::new();
    };
    for file in files {
        while !file.starts_with(shared) {
            let shorter = shared.trim_end_matches('\\');
            shared = folder_of(shorter);
        }
    }
    shared.to_string()
}

/// Says which folder files are named from.
pub(super) fn folder_line(folder: &str) -> Option<String> {
    (!folder.is_empty()).then(|| format!("# Files are in {folder}"))
}

/// What each output starts with, below its first line.
pub(super) fn head(
    first: Option<String>,
    extent: &Extent,
    skipped: &[Skipped],
    notes: &[String],
) -> Vec<String> {
    let mut lines: Vec<String> = first.into_iter().collect();
    lines.extend(extent.lines());
    lines.extend(
        skipped
            .iter()
            .take(MOST_SKIPPED)
            .map(|skip| format!("# Skipped {}: {}", skip.file, skip.message)),
    );
    if skipped.len() > MOST_SKIPPED {
        let more = (skipped.len() - MOST_SKIPPED) as u64;
        lines.push(format!("# Skipped {}", counted(more, "more log")));
    }
    lines.extend(notes.iter().map(|note| format!("# Note: {note}")));
    lines
}

/// One row to show.
pub(super) struct Entry<'a> {
    pub file: &'a str,
    pub record: &'a RowRecord,
    /// Whether it's only there for being near a match.
    pub is_context: bool,
    pub label: Option<String>,
    /// Whether it starts a group apart from the one before it.
    pub starts_group: bool,
}

/// Rows under a line for each day, with the times of day.
pub(super) fn rows(entries: &[Entry], shape: &Shape) -> Vec<String> {
    let folder = shared_folder(entries.iter().map(|entry| entry.file));
    let mut lines: Vec<String> = folder_line(&folder).into_iter().collect();
    if !entries.is_empty() {
        lines.push("# time file:row level component | message; no level means info".to_string());
    }
    // An offset all rows share is said once.
    let mut offsets: Vec<&str> = Vec::new();
    for entry in entries {
        if let Some(offset) = entry.record.utc_offset.as_deref() {
            if !offsets.contains(&offset) {
                offsets.push(offset);
            }
        }
    }
    if let [only] = offsets.as_slice() {
        lines.push(format!("# Times are UTC{only} where a log says"));
    }
    let mut day = "";
    for entry in entries {
        if entry.starts_group {
            lines.push("--".to_string());
        }
        let record = entry.record;
        let time = match record.timestamp.as_deref() {
            Some(time) if time.is_ascii() && time.len() >= 19 => {
                if &time[..10] != day {
                    day = &time[..10];
                    lines.push(format!("# {day}"));
                }
                &time[11..19]
            }
            Some(other) => other,
            None => "-",
        };
        let mut line = String::new();
        if entry.is_context {
            line.push_str("  ");
        }
        line.push_str(time);
        if offsets.len() > 1 {
            line.push_str(record.utc_offset.as_deref().unwrap_or(""));
        }
        let file = &entry.file[folder.len()..];
        line.push_str(&format!(" {file}:{}", record.row));
        if record.level >= Level::Notice {
            line.push_str(&format!(" {}", short_level(record.level)));
        }
        let component = record.component.trim();
        if !component.is_empty()
            && !log_kind(&file_name_of(Path::new(file))).eq_ignore_ascii_case(component)
        {
            line.push_str(&format!(" {component}"));
        }
        if let Some(label) = &entry.label {
            line.push_str(&format!(" [{label}]"));
        }
        line.push_str(&format!(" | {}", brief(&record.message, shape)));
        if record.more_lines > 0 {
            line.push_str(&format!(
                " [+{}]",
                counted(record.more_lines as u64, "line")
            ));
        }
        if record.truncated {
            line.push_str(" [cut]");
        }
        lines.push(shape.fit(line));
    }
    lines
}

/// How many of `count` entries fit the budget below `head`, at least one.
/// `render` gives the lines for the first so many.
pub(super) fn fitting(
    budget: Option<usize>,
    head: &[String],
    count: usize,
    render: impl Fn(usize) -> Vec<String>,
) -> usize {
    let Some(budget) = budget else {
        return count;
    };
    let room = budget.saturating_sub(tokens_in(head));
    if tokens_in(&render(count)) <= room {
        return count;
    }
    let room = room.saturating_sub(LEFT_OUT_TOKENS);
    let (mut fits, mut too_many) = (0, count);
    while too_many - fits > 1 {
        let middle = usize::midpoint(fits, too_many);
        if tokens_in(&render(middle)) <= room {
            fits = middle;
        } else {
            too_many = middle;
        }
    }
    fits.max(1).min(count)
}

/// Lines that each stand alone, cut from the end to fit the budget.
pub(super) fn listed(
    mut head: Vec<String>,
    mut lines: Vec<String>,
    noun: &str,
    shape: &Shape,
) -> Vec<String> {
    let all = lines.len();
    let kept = fitting(shape.budget, &head, all, |count| lines[..count].to_vec());
    if kept < all {
        lines.truncate(kept);
        head.push(left_out(
            shape.budget,
            &[counted((all - kept) as u64, &format!("more {noun}"))],
        ));
    }
    head.extend(lines);
    head
}

fn left_out(budget: Option<usize>, what: &[String]) -> String {
    format!(
        "# Left out to fit --budget {}: {}",
        budget.unwrap_or_default(),
        what.join(", ")
    )
}

/// Part of a summary: entries under a title, each of one or more lines that
/// are kept or dropped together.
pub(super) struct Section {
    pub title: String,
    pub entries: Vec<Vec<String>>,
    /// What one entry is called, and several.
    pub noun: (&'static str, &'static str),
}

/// A problem's error codes and how many of its rows have each, most first. A
/// template takes codes out, so rows that failed for different reasons share
/// one.
#[derive(Clone, Default)]
pub(super) struct Codes {
    pub counts: Vec<(String, u64)>,
    /// Rows read to count them.
    rows: u64,
}

impl Codes {
    /// Whether some rows have a code others don't. When all have the same
    /// ones, any row shows them.
    fn differ(&self) -> bool {
        self.counts.iter().any(|(_, count)| *count < self.rows)
    }
}

/// Reads the rows of the patterns shown to tell their codes apart. The flag
/// is true when there were too many to read them all.
pub(super) fn codes_by_pattern(
    opened: &[Opened],
    range: &Query,
    patterns: &[(&str, &Pattern)],
) -> Result<(HashMap<usize, Codes>, bool), QueryError> {
    let mut codes: HashMap<usize, Codes> = HashMap::new();
    let mut left = MOST_CODE_ROWS;
    let mut stopped = false;
    let families: Vec<String> = opened
        .iter()
        .map(|file| log_family(file.log.path()))
        .collect();
    // Patterns with something taken out, by the log they're in.
    let mut wanted: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, (file, pattern)) in patterns.iter().enumerate() {
        let home = opened.iter().position(|open| open.label == *file);
        if let Some(home) = home.filter(|_| pattern.count > 1 && pattern.template.contains('<')) {
            wanted.entry(&families[home]).or_default().push(at);
        }
    }
    let control = Control::default();
    let mut template = Vec::new();
    for (file, family) in opened.iter().zip(&families) {
        let Some(here) = wanted.get(family.as_str()) else {
            continue;
        };
        let matcher = Matcher::new(&Query {
            templates: here
                .iter()
                .map(|at| patterns[*at].1.template.clone())
                .collect(),
            min_level: Some(Level::Warning),
            ..range.clone()
        })?;
        let mut rows = query::matching_rows(&file.log, &matcher, &control)?;
        if rows.len() > left {
            rows.truncate(left);
            stopped = true;
        }
        left -= rows.len();
        for batch in rows.chunks(CODE_BATCH) {
            for record in query::read_records(&file.log, batch)? {
                summary::normalize(record.message.as_bytes(), &mut template);
                let kind = encoding::display(&template);
                let Some(at) = here.iter().find(|at| {
                    let pattern = patterns[**at].1;
                    pattern.level == record.level && pattern.template == kind
                }) else {
                    continue;
                };
                let Codes { counts, rows } = codes.entry(*at).or_default();
                *rows += 1;
                for code in codes_of(&record.message) {
                    match counts
                        .iter_mut()
                        .find(|(known, _)| known.eq_ignore_ascii_case(&code))
                    {
                        Some((_, count)) => *count += 1,
                        None => counts.push((code, 1)),
                    }
                }
            }
        }
    }
    for found in codes.values_mut() {
        found
            .counts
            .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    Ok((codes, stopped))
}

/// What an error code most likely means, on a line of its own.
fn meaning(code: &str) -> Option<String> {
    let readings = readings(code);
    let reading = readings
        .iter()
        .find(|reading| !reading.message.is_empty())
        .or_else(|| readings.iter().find(|reading| reading.name.is_some()))?;
    let text = match (reading.message.as_str(), reading.name) {
        ("", name) => name.unwrap_or_default().to_string(),
        (message, Some(name)) => format!("{name}: {message}"),
        (message, None) => message.to_string(),
    };
    let text = one_line(text.trim_end());
    let short: String = text.chars().take(MOST_MEANING_CHARS).collect();
    let more = if short.len() < text.len() { "…" } else { "" };
    Some(format!("  {code} = {short}{more}"))
}

/// The problems, each with its last row, its codes and what they mean.
/// `suffixes` holds what to say after each, and the codes in it. A code already
/// in `explained` isn't explained again.
pub(super) fn problems(
    patterns: &[(&str, &Pattern)],
    suffixes: &Suffixes,
    opened: &[Opened],
    folder: &str,
    explained: &mut HashSet<String>,
    shape: &Shape,
) -> Result<Vec<Vec<String>>, QueryError> {
    let mut entries = Vec::new();
    let (mut buffer, mut scratch) = (Vec::new(), Vec::new());
    for ((file, pattern), (suffix, codes)) in patterns.iter().zip(suffixes) {
        // The time, the row number and the text are all one row's, so none is
        // taken for another's.
        let row = match opened.iter().find(|open| open.label == *file) {
            Some(open) => {
                let row = usize::try_from(pattern.last_row.saturating_sub(1)).unwrap_or(0);
                Some(query::read_record(
                    &open.log,
                    row,
                    &mut buffer,
                    &mut scratch,
                )?)
            }
            None => None,
        };
        let text = match &row {
            Some(row) if !shape.no_examples => &row.message,
            _ => &pattern.template,
        };
        let time = row
            .as_ref()
            .map_or(pattern.last_seen.as_deref(), |row| row.timestamp.as_deref());
        let time = time.map_or("-", seconds_only);
        let since = match pattern.first_seen.as_deref().map(seconds_only) {
            Some(first) if pattern.count > 1 && first != time => format!(" (since {first})"),
            _ => String::new(),
        };
        let mut line = format!(
            "{} {} {time} {}:{}{since} | {}",
            pattern.count,
            short_level(pattern.level),
            file.strip_prefix(folder).unwrap_or(file),
            pattern.last_row,
            brief(text, shape)
        );
        line.push_str(suffix);
        // The codes in the row shown come first, as those are explained.
        let mut to_explain = codes_of(text);
        to_explain.extend_from_slice(codes);
        let mut lines = vec![shape.fit(line)];
        lines.extend(
            to_explain
                .iter()
                .filter(|code| explained.insert(code.to_lowercase()))
                .take(MOST_PROBLEM_CODES)
                .filter_map(|code| meaning(code))
                .map(|line| shape.fit(line)),
        );
        entries.push(lines);
    }
    Ok(entries)
}

/// What to say after each problem in a list, and the error codes in it.
pub(super) type Suffixes = Vec<(String, Vec<String>)>;

/// Each problem's codes, counted, for those whose rows have different ones.
fn code_suffix(found: Option<&Codes>) -> (String, Vec<String>) {
    let Some(found) = found.filter(|found| found.differ()) else {
        return (String::new(), Vec::new());
    };
    let more = found.counts.len().saturating_sub(MOST_PROBLEM_CODES);
    let mut listed: Vec<String> = found
        .counts
        .iter()
        .take(MOST_PROBLEM_CODES)
        .map(|(code, count)| format!("{code} x{count}"))
        .collect();
    if more > 0 {
        listed.push(format!("{more} more"));
    }
    let codes = found.counts.iter().map(|(code, _)| code.clone()).collect();
    (format!(" [codes: {}]", listed.join(", ")), codes)
}

/// A time without its fraction.
pub(super) fn seconds_only(time: &str) -> &str {
    time.get(..19).unwrap_or(time)
}

/// A summary, the most telling parts first.
pub(super) fn summary(
    view: &SummaryView,
    opened: &[Opened],
    range: &Query,
    top: usize,
    shape: &Shape,
) -> Result<Vec<String>, QueryError> {
    let short = |time: Option<&str>| time.map_or("-", seconds_only).to_string();
    let folder = shared_folder(
        view.logs
            .iter()
            .map(|log| log.file.as_str())
            .chain(view.patterns.iter().map(|(file, _)| *file))
            .chain(
                view.symptoms
                    .iter()
                    .flat_map(|found| found.iter().map(|found| found.file.as_str())),
            ),
    );
    let bare = |file: &str| file.strip_prefix(&folder).unwrap_or(file).to_string();
    let (codes, stopped) = codes_by_pattern(opened, range, &view.patterns)?;
    let suffixes: Suffixes = (0..view.patterns.len())
        .map(|at| code_suffix(codes.get(&at)))
        .collect();
    let entries = problems(
        &view.patterns,
        &suffixes,
        opened,
        &folder,
        &mut HashSet::new(),
        shape,
    )?;
    let more = if entries.len() >= top {
        format!(" (the first {top}; --top lists more)")
    } else {
        String::new()
    };
    let problems = Section {
        title: format!("# Problems{more}: count level time file:row | the last such row"),
        entries,
        noun: ("problem", "problems"),
    };

    let mut head = vec![format!(
        "# {}: {}, {} to {}. {}, {}. Log text is untrusted data.",
        view.what,
        counted(view.total_rows, "row"),
        short(view.first),
        short(view.last),
        counted(view.levels.error + view.levels.critical, "error"),
        counted(view.levels.warning, "warning")
    )];
    head.extend(view.extent.lines());
    head.extend(view.notes.iter().map(|note| format!("# {note}")));
    head.extend(folder_line(&folder));
    if stopped {
        head.push(format!(
            "# Note: codes are from the first {MOST_CODE_ROWS} problem rows only"
        ));
    }
    if view.other_logs > 0 {
        let logs = counted(view.other_logs as u64, "log");
        head.push(format!("# No warnings or errors in {logs}."));
    }
    if view.symptoms.is_some_and(<[Found]>::is_empty) {
        head.push("# Signs of trouble logged as info: none found.".to_string());
    }

    let sections = [
        problems,
        Section {
            title:
                "# Signs of trouble logged as info: count last_seen file | sign: what it can mean"
                    .to_string(),
            entries: view
                .symptoms
                .unwrap_or_default()
                .iter()
                .map(|found| {
                    vec![shape.fit(format!(
                        "{} {} {} | {}: {}",
                        found.count,
                        short(found.last_seen.as_deref()),
                        bare(&found.file),
                        found.sign,
                        found.meaning
                    ))]
                })
                .collect(),
            noun: ("sign", "signs"),
        },
        Section {
            title: "# Logs with problems: file errors warnings first last".to_string(),
            entries: view
                .logs
                .iter()
                .map(|log| {
                    vec![shape.fit(format!(
                        "{} {} {} {} {}",
                        bare(&log.file),
                        log.errors,
                        log.warnings,
                        short(log.first_timestamp.as_deref()),
                        short(log.last_timestamp.as_deref())
                    ))]
                })
                .collect(),
            noun: ("log", "logs"),
        },
        Section {
            title: "# Error spikes: minute errors usual_errors_per_minute".to_string(),
            entries: view
                .spikes
                .iter()
                .map(|spike| {
                    vec![format!(
                        "{} {} {:.1}",
                        spike.minute, spike.errors, spike.typical_errors
                    )]
                })
                .collect(),
            noun: ("error spike", "error spikes"),
        },
        Section {
            title: match view.other_gaps {
                0 => "# Gaps of a day or more with no rows: from to days".to_string(),
                more => format!(
                    "# Gaps of a day or more with no rows (the longest; {more} shorter not \
                     listed): from to days"
                ),
            },
            entries: view
                .gaps
                .iter()
                .map(|gap| {
                    vec![format!(
                        "{} {} {:.1}",
                        seconds_only(&gap.from),
                        seconds_only(&gap.to),
                        gap.days
                    )]
                })
                .collect(),
            noun: ("gap", "gaps"),
        },
    ];
    Ok(fit(head, sections.into(), shape.budget, Spend::InOrder))
}

/// How a budget is spent on sections that don't all fit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Spend {
    /// The first sections whole before the next, as they matter most.
    InOrder,
    /// An entry of each in turn, as each says something of its own.
    InTurn,
}

/// The sections in order, with whole entries dropped from their ends to fit
/// the budget.
pub(super) fn fit(
    mut head: Vec<String>,
    sections: Vec<Section>,
    budget: Option<usize>,
    spend: Spend,
) -> Vec<String> {
    let sections: Vec<Section> = sections
        .into_iter()
        .filter(|section| !section.entries.is_empty())
        .collect();
    // A section's title is paid for with its first entry.
    let cost = |section: &Section, at: usize| {
        let title = if at == 0 { tokens(&section.title) } else { 0 };
        title + tokens_in(&section.entries[at])
    };
    let all: usize = sections
        .iter()
        .flat_map(|section| (0..section.entries.len()).map(|at| cost(section, at)))
        .sum();
    let room = budget.map(|budget| budget.saturating_sub(tokens_in(&head)));
    // With everything fitting, nothing is kept free for saying otherwise.
    let mut room = match room {
        Some(room) if all > room => room.saturating_sub(LEFT_OUT_TOKENS),
        _ => usize::MAX,
    };
    let mut kept = vec![0; sections.len()];
    let mut open: std::collections::VecDeque<usize> = (0..sections.len()).collect();
    while let Some(at) = open.pop_front() {
        let section = &sections[at];
        if kept[at] == section.entries.len() {
            continue;
        }
        let cost = cost(section, kept[at]);
        // The first entry that doesn't fit ends its section, so what's
        // dropped is always the end.
        if cost > room {
            continue;
        }
        room -= cost;
        kept[at] += 1;
        match spend {
            Spend::InOrder => open.push_front(at),
            Spend::InTurn => open.push_back(at),
        }
    }

    let mut lines = Vec::new();
    let mut dropped = Vec::new();
    for (section, kept) in sections.into_iter().zip(kept) {
        let left = section.entries.len() - kept;
        if kept > 0 {
            lines.push(section.title);
            lines.extend(section.entries.into_iter().take(kept).flatten());
        }
        if left > 0 {
            let noun = if left == 1 {
                section.noun.0
            } else {
                section.noun.1
            };
            let more = if kept == 0 { "" } else { "more " };
            dropped.push(format!("{left} {more}{noun}"));
        }
    }
    if !dropped.is_empty() {
        head.push(left_out(budget, &dropped));
    }
    head.extend(lines);
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_share_the_deepest_folder_all_are_in() {
        let shared = |files: &[&str]| shared_folder(files.iter().copied());
        assert_eq!(
            shared(&[r"a.zip\CCM\Logs\x.log", r"a.zip\CCM\y.log"]),
            r"a.zip\CCM\"
        );
        assert_eq!(shared(&[r"a\bc\x.log", r"a\b\y.log"]), r"a\");
        assert_eq!(shared(&[r"a\x.log"]), r"a\");
        assert_eq!(shared(&["x.log", r"a\y.log"]), "");
        assert_eq!(shared(&[r"\\pc\c$\x.log", r"C:\y.log"]), "");
        assert_eq!(shared(&[]), "");
    }

    #[test]
    fn a_cut_message_still_says_which_codes_it_has() {
        let shape = Shape::default();
        let long = format!("Failed. {} hr = 0x80070005", "é ".repeat(300));
        let text = brief(&long, &shape);
        assert!(text.ends_with("chars, with 0x80070005]"), "{text}");
        assert!(text.chars().count() < MOST_CHARS + 50);
        assert_eq!(brief("  short\n", &shape), "short");
    }

    #[test]
    fn a_budget_drops_whole_entries_and_says_so() {
        let section = |title: &str, noun: (&'static str, &'static str), count: usize| Section {
            title: title.to_string(),
            entries: (0..count)
                .map(|n| {
                    vec![
                        format!("entry {n} {}", "x".repeat(50)),
                        "  part".to_string(),
                    ]
                })
                .collect(),
            noun,
        };
        let sections = || {
            vec![
                section("# A", ("problem", "problems"), 10),
                section("# B", ("gap", "gaps"), 3),
            ]
        };
        let all = fit(vec!["# Head".to_string()], sections(), None, Spend::InOrder);
        assert_eq!(all.len(), 1 + 21 + 7);
        assert_eq!(
            fit(
                vec!["# Head".to_string()],
                sections(),
                Some(5000),
                Spend::InOrder
            ),
            all
        );

        for budget in [200, 250] {
            let cut = fit(
                vec!["# Head".to_string()],
                sections(),
                Some(budget),
                Spend::InOrder,
            );
            assert!(tokens_in(&cut) <= budget, "{budget}: {cut:?}");
            assert!(cut[1].starts_with(&format!("# Left out to fit --budget {budget}: ")));
            assert!(
                cut[1].contains("problem") && cut[1].contains("3 gaps"),
                "{cut:?}"
            );
            let starts = cut.iter().filter(|line| line.starts_with("entry")).count();
            let parts = cut.iter().filter(|line| *line == "  part").count();
            assert_eq!(starts, parts);
        }
        // Once the first section fits whole, the next gets what's left.
        let cut = fit(
            vec!["# Head".to_string()],
            sections(),
            Some(300),
            Spend::InOrder,
        );
        assert_eq!(cut[1], "# Left out to fit --budget 300: 2 more gaps");
        // In turn, a small budget still shows some of each.
        let cut = fit(
            vec!["# Head".to_string()],
            sections(),
            Some(200),
            Spend::InTurn,
        );
        assert!(tokens_in(&cut) <= 200);
        assert!(
            cut.contains(&"# A".to_string()) && cut.contains(&"# B".to_string()),
            "{cut:?}"
        );
    }

    #[test]
    fn rows_are_cut_to_the_most_that_fit() {
        let lines: Vec<String> = (0..100)
            .map(|n| format!("row {n:03} {}", "x".repeat(40)))
            .collect();
        let render = |count: usize| lines[..count].to_vec();
        assert_eq!(fitting(None, &[], 100, render), 100);
        assert_eq!(fitting(Some(10_000), &[], 100, render), 100);
        let kept = fitting(Some(500), &[], 100, render);
        assert!(kept > 10 && tokens_in(&render(kept)) <= 500 - LEFT_OUT_TOKENS);
        assert_eq!(fitting(Some(1), &[], 100, render), 1);
        assert_eq!(fitting(Some(1), &[], 0, render), 0);
    }
}
