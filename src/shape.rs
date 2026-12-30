//! What to do with an output that is still big after its noise is gone.
//!
//! There is no line limit anywhere in tokenix. A filter removes what is known
//! to be noise; this module looks at the shape of what is left and, only when
//! it is too big to hand over whole, shows it in a way that says exactly what
//! was left out. Three rules hold for every path here:
//!
//! - it cannot fail: when nothing applies, the text goes out as it came;
//! - nothing disappears silently: a gap names its lines in the original output,
//!   and a group of repeated lines carries its total;
//! - the result is never larger than the input.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;

use crate::chunker::count_tokens;

/// Up to this an output is shown whole: a second request to read the rest
/// costs more than the tokens saved.
const FOLD_FROM_TOKENS: usize = 1500;
/// A report from this size on is folded too, when that leaves 40% or less.
const FOLD_EARLY_FROM_TOKENS: usize = 600;
/// From here on, a rewrite that loses nothing (a path said once instead of on
/// every line) is worth it when it saves at least a fifth.
const REGROUP_FROM_TOKENS: usize = 200;
/// Default ceiling for text that does not repeat (code, diffs, prose).
/// `TOKENIX_MAX_OUTPUT_TOKENS` changes it; `0` turns this module off.
pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = 8000;
/// A shape seen more often than this is a group; up to this it is shown.
const RARE: usize = 3;
/// A group with no more different lines than this is spelled out.
const SMALL_GROUP: usize = 8;
/// Characters shown of one line before the rest is reported as a count.
const WIDTH: usize = 300;
const EXAMPLE_WIDTH: usize = 160;

/// What the agent asked the command for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// A report: diagnostics, test results, logs. May be grouped by shape.
    Report,
    /// Search hits or file names. May be regrouped, but none goes unnamed.
    Listing,
    /// A file or a diff, read to be quoted. Never rearranged.
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Everything the filter kept.
    Whole,
    /// Repeated lines grouped, rare lines shown.
    Folded,
    /// A list of paths, grouped by directory.
    Tree,
    /// `path:line:text` lines with each path said once.
    Hits,
    /// Exact start and end, plus the lines that structure the middle.
    Outline,
    Binary,
}

#[derive(Debug, Clone)]
pub struct Shaped {
    pub text: String,
    pub kind: Kind,
    /// Some content is not in `text`, so the caller owes a way back to it.
    pub omitted: bool,
}

impl Shaped {
    fn whole(text: &str) -> Self {
        Shaped {
            text: text.to_string(),
            kind: Kind::Whole,
            omitted: false,
        }
    }
}

pub fn max_output_tokens() -> usize {
    std::env::var("TOKENIX_MAX_OUTPUT_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)
}

/// Fit `text` (what a filter kept of `raw`) into the output budget.
///
/// Only a report is folded below the ceiling; see `Content`.
pub fn fit(text: &str, raw: &str, content: Content) -> Shaped {
    fit_within(text, raw, content, max_output_tokens())
}

fn fit_within(text: &str, raw: &str, content: Content, ceiling: usize) -> Shaped {
    if ceiling == 0 {
        return Shaped::whole(text);
    }
    if is_binary(text) {
        return Shaped {
            text: format!("[binary output, {} bytes, not shown]\n", raw.len()),
            kind: Kind::Binary,
            omitted: true,
        };
    }
    let tokens = count_tokens(text);
    let fold_from = FOLD_FROM_TOKENS.min(ceiling);
    let whole_up_to = match content {
        Content::Report => fold_from,
        Content::Listing => REGROUP_FROM_TOKENS.min(ceiling),
        Content::Exact => ceiling,
    };
    if tokens <= whole_up_to.min(REGROUP_FROM_TOKENS)
        || (tokens <= ceiling && content == Content::Exact)
    {
        return Shaped::whole(text);
    }

    let eol = crate::compress::dominant_eol(text);
    let trailing = text.ends_with('\n');
    let finish = |body: String, kind: Kind, omitted: bool| {
        let mut out = crate::compress::restore_eol(body, eol);
        if trailing {
            out.push_str(eol);
        }
        (out.len() < text.len()).then_some(Shaped {
            text: out,
            kind,
            omitted,
        })
    };

    // JSON on one line has no lines to group: spell out one value per line. The
    // line numbers would not exist in the original, so gaps are only counted.
    if tokens > ceiling {
        if let Some(flat) = flatten_json(text) {
            let lines: Vec<&str> = flat.iter().map(String::as_str).collect();
            let doc = Doc::new(lines, None, 0);
            let (body, kind) = match fold(&doc, fold_from * 4, ceiling * 4) {
                Some(body) => (body, Kind::Folded),
                None => (outline(&doc, ceiling * 4), Kind::Outline),
            };
            if let Some(done) = finish(body, kind, true) {
                return done;
            }
        }
    }

    let lines: Vec<&str> = text.lines().collect();
    if content != Content::Exact || tokens > ceiling {
        let worth = |body: &str| count_tokens(body) * 10 <= tokens * 9;
        if let Some((body, omitted)) = tree(&lines, ceiling * 4) {
            if omitted || worth(&body) {
                if let Some(done) = finish(body, Kind::Tree, omitted) {
                    return done;
                }
            }
        }
        // A long report may repeat; then `fold` says more in less.
        if content != Content::Report || tokens <= whole_up_to {
            if let Some((body, omitted)) = hits(&lines, ceiling * 4) {
                if omitted || worth(&body) {
                    if let Some(done) = finish(body, Kind::Hits, omitted) {
                        return done;
                    }
                }
            }
        }
    }
    let early = tokens <= whole_up_to;
    if early && (content != Content::Report || tokens <= FOLD_EARLY_FROM_TOKENS) {
        return Shaped::whole(text);
    }
    let numbers = line_numbers(&lines, raw);
    if content != Content::Listing || tokens > ceiling {
        let raw_total = raw.lines().count();
        let folded = match under_headings(&lines) {
            Some((joined, from)) => {
                let lines = joined.iter().map(String::as_str).collect();
                let numbers = from.iter().map(|&i| numbers[i]).collect();
                fold(
                    &Doc::new(lines, Some(numbers), raw_total),
                    fold_from * 4,
                    ceiling * 4,
                )
            }
            None => fold(
                &Doc::new(lines.clone(), Some(numbers.clone()), raw_total),
                fold_from * 4,
                ceiling * 4,
            ),
        };
        // A short report is folded only when it says the same thing over and over.
        let folded = folded.filter(|body| !early || count_tokens(body) * 5 <= tokens * 2);
        if let Some(done) = folded.and_then(|body| finish(body, Kind::Folded, true)) {
            return done;
        }
    }
    if tokens <= ceiling {
        return Shaped::whole(text);
    }
    let doc = Doc::new(lines, Some(numbers), raw.lines().count());
    finish(outline(&doc, ceiling * 4), Kind::Outline, true).unwrap_or_else(|| Shaped::whole(text))
}

fn is_binary(text: &str) -> bool {
    let mut seen = 0usize;
    let mut odd = 0usize;
    for c in text.chars().take(20_000) {
        seen += 1;
        if c == '\u{fffd}'
            || (c < ' ' && !matches!(c, '\t' | '\n' | '\r' | '\x1b' | '\x08' | '\x0c'))
        {
            odd += 1;
        }
    }
    odd > 8 && odd * 20 > seen
}

/// Lines plus where each one sits in the original output.
struct Doc<'a> {
    lines: Vec<&'a str>,
    numbers: Option<Vec<Option<usize>>>,
    raw_total: usize,
}

impl<'a> Doc<'a> {
    fn new(lines: Vec<&'a str>, numbers: Option<Vec<Option<usize>>>, raw_total: usize) -> Self {
        Doc {
            lines,
            numbers,
            raw_total,
        }
    }

    /// Marker for the lines in `gap`, or `None` when they are all blank.
    fn gap(&self, gap: Range<usize>) -> Option<String> {
        let hidden = self.lines[gap.clone()]
            .iter()
            .filter(|l| !l.trim().is_empty())
            .count();
        if hidden == 0 {
            return None;
        }
        if let Some(numbers) = &self.numbers {
            let from = if gap.start == 0 {
                Some(1)
            } else {
                numbers[gap.start - 1].map(|n| n + 1)
            };
            let to = if gap.end == self.lines.len() {
                Some(self.raw_total)
            } else {
                numbers[gap.end].map(|n| n - 1)
            };
            if let (Some(from), Some(to)) = (from, to) {
                if from == to {
                    return Some(format!("[… line {from}]"));
                }
                if from < to {
                    return Some(format!("[… lines {from}-{to}]"));
                }
            }
        }
        Some(format!("[… {hidden} lines]"))
    }

    fn render(&self, keep: &HashSet<usize>, width: usize) -> Vec<String> {
        let mut kept: Vec<usize> = keep.iter().copied().collect();
        kept.sort_unstable();
        let mut out = Vec::with_capacity(kept.len() * 2);
        let mut next = 0usize;
        for i in kept {
            if i > next {
                out.extend(self.gap(next..i));
            }
            out.push(clip(self.lines[i], width));
            next = i + 1;
        }
        if next < self.lines.len() {
            out.extend(self.gap(next..self.lines.len()));
        }
        out
    }
}

/// The filter keeps lines in order and treats equal lines alike, so walking
/// both texts forward finds each kept line's place in the original.
pub fn line_numbers(lines: &[&str], raw: &str) -> Vec<Option<usize>> {
    let raw_clean = crate::compress::strip_ansi(raw);
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, line) in raw_clean.lines().enumerate() {
        let line = line.rsplit('\r').find(|l| !l.is_empty()).unwrap_or(line);
        places.entry(line.trim_end()).or_default().push(i + 1);
    }
    let mut last = 0usize;
    lines
        .iter()
        .map(|line| {
            let at = places.get(line.trim_end())?;
            let n = *at.get(at.partition_point(|n| *n <= last))?;
            last = n;
            Some(n)
        })
        .collect()
}

/// First `width` characters of a line, and how many were left out.
fn clip(line: &str, width: usize) -> String {
    match line.char_indices().nth(width) {
        Some((at, _)) => format!("{}[… +{} chars]", &line[..at], line[at..].chars().count()),
        None => line.to_string(),
    }
}

fn is_signal(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(errors?|err|fail(ed|ures?)?|panic(ked)?|assert\w*|exception|traceback|fatal|denied|warn(ings?)?|wrn|found|total)\b")
            .expect("static signal regex")
    })
    .is_match(line)
}

/// `path:line[:col]`, `path(line,col)` or `path:line:` at the start of a line.
fn location(line: &str) -> Option<(&str, &str, usize)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^\s*((?:[A-Za-z]:)?[^\s:()]+\.[A-Za-z]\w{0,9})(?::(\d+)(?::\d+)?:?|\((\d+)(?:,\d+)?\):?)\s")
            .expect("static location regex")
    });
    let c = re.captures(line)?;
    let path = c.get(1)?.as_str();
    let at = c.get(2).or_else(|| c.get(3))?.as_str();
    Some((path, at, c.get(0)?.end()))
}

/// The words of a line that change from one repetition to the next, masked:
/// quoted text, hashes, and any word with a digit. `vars` receives them.
fn template(line: &str, mut vars: Option<&mut Vec<String>>) -> String {
    let (mut out, rest) = match location(line) {
        Some((_, _, end)) => ("@ ".to_string(), &line[end..]),
        None => (String::new(), line),
    };
    let mut chars = rest.char_indices().peekable();
    let mask = |out: &mut String| {
        if !out.ends_with("# ") {
            out.push_str("# ");
        }
    };
    while let Some((i, c)) = chars.next() {
        if matches!(c, '"' | '\'' | '`') {
            if let Some(len) = rest[i + 1..].find(c) {
                let end = i + 1 + len;
                while chars.next_if(|(j, _)| *j <= end).is_some() {}
                out.push('"');
                continue;
            }
        }
        if c.is_alphanumeric() || c == '_' {
            let mut end = i + c.len_utf8();
            while let Some((j, n)) = chars.next_if(|(_, n)| n.is_alphanumeric() || *n == '_') {
                end = j + n.len_utf8();
            }
            let word = &rest[i..end];
            let hash = word.len() >= 7 && word.bytes().all(|b| b.is_ascii_hexdigit());
            if hash || word.bytes().any(|b| b.is_ascii_digit()) {
                if let Some(vars) = vars.as_deref_mut() {
                    vars.push(word.to_string());
                }
                mask(&mut out);
            } else {
                out.push_str(word);
            }
            continue;
        }
        if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if matches!(c, '.' | ',' | ':' | '/' | '-') && out.ends_with("# ") {
            continue;
        }
        out.push(c);
    }
    out.truncate(out.trim_end().len());
    out
}

/// Lines of a group that differ in a field that is otherwise nearly constant:
/// the one `500` among two hundred `200`s, the one `3 failed` among `0 failed`.
fn outliers(lines: &[&str], group: &[usize]) -> Vec<usize> {
    let mut columns: Vec<HashMap<String, Vec<usize>>> = Vec::new();
    for &i in group {
        let mut vars = Vec::new();
        template(lines[i], Some(&mut vars));
        for (c, v) in vars.into_iter().take(12).enumerate() {
            if columns.len() <= c {
                columns.push(HashMap::new());
            }
            columns[c].entry(v).or_default().push(i);
        }
    }
    let few = (group.len() / 10).max(2);
    let mut found: Vec<usize> = columns
        .into_iter()
        .filter(|values| values.len() > 1 && values.len() <= few)
        .filter(|values| values.values().any(|at| at.len() * 2 > group.len()))
        .flat_map(|values| values.into_values())
        .filter(|at| at.len() <= RARE)
        .flatten()
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// Group lines that repeat with different values; show every rare line.
/// `None` when the text is not repetitive or its rare lines do not fit.
fn fold(doc: &Doc, budget: usize, ceiling: usize) -> Option<String> {
    let lines = &doc.lines;
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    let mut counted = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let t = template(line, None);
        if t.chars().any(char::is_alphanumeric) || t.contains('#') || t.contains('@') {
            groups.entry(t).or_default().push(i);
            counted += 1;
        }
    }
    let (mut big, rare): (Vec<Vec<usize>>, Vec<Vec<usize>>) =
        groups.into_values().partition(|g| g.len() > RARE);
    let repeated: usize = big.iter().map(Vec::len).sum();
    if repeated * 10 < counted * 6 {
        return None;
    }
    big.sort_by_key(|g| (std::cmp::Reverse(g.len()), g[0]));

    // Footer: each repeated shape once, with its total. A diagnostic repeated in
    // many places keeps every place, since those are what the agent acts on.
    let mut foot: Vec<String> = Vec::new();
    let mut used = 0usize;
    for g in &big {
        let example = clip(lines[g[0]].trim(), EXAMPLE_WIDTH);
        let mut entry = format!("{}x  {example}", g.len());
        if let Some(places) = places(lines, &g[1..]) {
            entry.push_str("\n     also ");
            entry.push_str(&places);
        }
        used += entry.len() + 1;
        foot.push(entry);
    }
    if used > ceiling {
        return None;
    }
    // The places are data, not overhead: they do not eat the rare lines' budget.
    let mut used = used.min(budget / 2);

    let mut keep: HashSet<usize> = HashSet::new();
    let cost = |ix: &[usize]| -> usize {
        ix.iter()
            .map(|&i| lines[i].chars().count().min(WIDTH) + 1)
            .sum::<usize>()
            + 18
    };
    let mut add = |ix: &[usize], keep: &mut HashSet<usize>| -> bool {
        let new: Vec<usize> = ix
            .iter()
            .copied()
            .filter(|i| *i < lines.len() && !keep.contains(i))
            .collect();
        let c = cost(&new);
        if new.is_empty() || used + c <= budget {
            if !new.is_empty() {
                used += c;
            }
            keep.extend(new);
            return true;
        }
        false
    };

    // The verdict is usually the last thing printed.
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    add(&[last], &mut keep);
    let mut wanted: Vec<usize> = rare.into_iter().flatten().collect();
    for g in &big {
        wanted.extend(outliers(lines, g));
    }
    wanted.sort_unstable();
    wanted.dedup();
    let total = wanted.len().max(1);
    let (signal, other): (Vec<usize>, Vec<usize>) =
        wanted.into_iter().partition(|&i| is_signal(lines[i]));
    let mut missed = 0usize;
    for set in [signal, other] {
        for i in from_both_ends(&set) {
            if !add(&[i, i + 1], &mut keep) && !add(&[i], &mut keep) {
                missed += 1;
            }
        }
    }
    if missed * 100 > total * 15 {
        return None;
    }
    // Spell out what a total would hide: the lines of a small group, and those of
    // any group that reports a failure without naming a place (a test name).
    for g in big.iter().rev() {
        if places(lines, g).is_some() {
            continue;
        }
        let mut seen = HashSet::new();
        let distinct: Vec<usize> = g
            .iter()
            .copied()
            .filter(|&i| seen.insert(lines[i].trim()))
            .collect();
        if distinct.len() > 1 && (distinct.len() <= SMALL_GROUP || is_signal(lines[g[0]])) {
            add(&distinct, &mut keep);
        }
    }

    let mut out = doc.render(&keep, WIDTH);
    out.push("[repeated lines, total and first one]".to_string());
    out.extend(foot);
    Some(out.join("\n"))
}

/// First, last, second, second to last, …
fn from_both_ends(set: &[usize]) -> Vec<usize> {
    (0..set.len())
        .map(|k| {
            if k % 2 == 0 {
                set[k / 2]
            } else {
                set[set.len() - 1 - k / 2]
            }
        })
        .collect()
}

/// `a.py:3,5; b.py:1` when every line of the group names a place.
fn places(lines: &[&str], group: &[usize]) -> Option<String> {
    let mut by_file: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for &i in group {
        let (path, at, _) = location(lines[i])?;
        let slot = *index.entry(path).or_insert_with(|| {
            by_file.push((path, Vec::new()));
            by_file.len() - 1
        });
        by_file[slot].1.push(at);
    }
    Some(
        by_file
            .iter()
            .map(|(path, at)| {
                // The same place hit many times is one place.
                let mut seen: Vec<(&str, usize)> = Vec::new();
                for a in at {
                    match seen.iter_mut().find(|(b, _)| b == a) {
                        Some((_, n)) => *n += 1,
                        None => seen.push((a, 1)),
                    }
                }
                let at: Vec<String> = seen
                    .into_iter()
                    .map(|(a, n)| {
                        if n > 1 {
                            format!("{a} ({n}x)")
                        } else {
                            a.to_string()
                        }
                    })
                    .collect();
                format!("{path}:{}", at.join(","))
            })
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// Some reporters print the file once and its findings below (`  2:10  error …`).
/// Grouping would tear a finding from its file, so give each one its path back.
/// Also returns the original index of every line.
fn under_headings(lines: &[&str]) -> Option<(Vec<String>, Vec<usize>)> {
    static ROW: OnceLock<Regex> = OnceLock::new();
    let row = ROW.get_or_init(|| {
        Regex::new(r"^\s+(\d+):(\d+)\s+(\S.*)$").expect("static heading row regex")
    });
    let is_heading = |l: &str| {
        !l.starts_with(char::is_whitespace)
            && !l.trim_end().contains(char::is_whitespace)
            && l.contains('.')
    };
    let mut heading: Option<(usize, &str)> = None;
    let (mut out, mut from) = (Vec::new(), Vec::new());
    let (mut rows, mut filled) = (0usize, 0usize);
    for (i, line) in lines.iter().enumerate() {
        filled += usize::from(!line.trim().is_empty());
        if let (Some((at, path)), Some(c)) = (heading, row.captures(line)) {
            if from.last() == Some(&at) {
                out.pop();
                from.pop();
            }
            rows += 1;
            out.push(format!("{path}:{}:{}: {}", &c[1], &c[2], &c[3]));
        } else {
            if is_heading(line) {
                heading = Some((i, line.trim_end()));
            } else if !line.trim().is_empty() {
                heading = None;
            }
            out.push((*line).to_string());
        }
        from.push(i);
    }
    (rows > RARE && rows * 2 > filled).then_some((out, from))
}

/// `path:line:text`, as grep prints it, split at the path.
fn hit(line: &str) -> Option<(&str, &str)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^((?:[A-Za-z]:)?[^\s:]*[A-Za-z_/\\][^\s:]*):(\d+[:\s])")
            .expect("static hit regex")
    });
    let c = re.captures(line)?;
    Some((c.get(1)?.as_str(), &line[c.get(2)?.start()..]))
}

/// Each path once, its lines below. When even that is over the budget, the rest
/// keeps every place and leaves out the text.
fn hits(lines: &[&str], budget: usize) -> Option<(String, bool)> {
    let found = lines.iter().filter(|l| hit(l).is_some()).count();
    if found <= RARE || found * 10 < lines.len() * 8 {
        return None;
    }
    let whole: usize = lines
        .iter()
        .map(|l| hit(l).map_or(l.len(), |(_, r)| r.len()) + 1)
        .sum();
    let text_budget = if whole <= budget {
        usize::MAX
    } else {
        budget / 2
    };
    let mut out: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut open = "";
    let mut left: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in lines {
        let Some((path, rest)) = hit(line) else {
            if left.is_empty() {
                out.push((*line).to_string());
                open = "";
            }
            continue;
        };
        if used >= text_budget {
            let at = rest.split([':', ' ', '\t']).next().unwrap_or(rest);
            match left.last_mut() {
                Some((p, places)) if *p == path => places.push(at),
                _ => left.push((path, vec![at])),
            }
            continue;
        }
        if path != open {
            used += path.len() + 1;
            out.push(path.to_string());
            open = path;
        }
        let rest = if text_budget == usize::MAX {
            rest.to_string()
        } else {
            clip(rest, WIDTH)
        };
        used += rest.len() + 1;
        out.push(rest);
    }
    if left.is_empty() {
        let omitted = text_budget != usize::MAX && out.iter().any(|l| l.ends_with(" chars]"));
        return Some((out.join("\n"), omitted));
    }
    out.push(format!(
        "[{} more, without their text]",
        left.iter().map(|(_, at)| at.len()).sum::<usize>()
    ));
    out.extend(
        left.iter()
            .map(|(path, at)| format!("{path}:{}", at.join(","))),
    );
    let body = out.join("\n");
    (body.len() <= budget * 3 / 2).then_some((body, true))
}

/// A list of paths, one directory per line.
fn tree(lines: &[&str], budget: usize) -> Option<(String, bool)> {
    let paths: Vec<&str> = lines
        .iter()
        .map(|l| l.trim_end())
        .filter(|l| !l.is_empty())
        .collect();
    let is_path = |l: &&&str| {
        l.contains(['/', '\\']) && !l.contains(char::is_whitespace) && !l.contains([':', '='])
    };
    if paths.len() < 12 || paths.iter().filter(is_path).count() * 10 < paths.len() * 9 {
        return None;
    }
    let mut dirs: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for path in &paths {
        let (dir, name) = match path.trim_end_matches(['/', '\\']).rfind(['/', '\\']) {
            Some(at) => path.split_at(at + 1),
            None => ("", *path),
        };
        let slot = *index.entry(dir).or_insert_with(|| {
            dirs.push((dir, Vec::new()));
            dirs.len() - 1
        });
        dirs[slot].1.push(name);
    }
    let whole: String = dirs
        .iter()
        .map(|(dir, names)| format!("{dir} {}", names.join(" ")))
        .collect::<Vec<_>>()
        .join("\n");
    if whole.len() <= budget {
        return Some((whole, false));
    }
    // Too many names: every directory keeps its total, names share the budget.
    let headers: usize = dirs.iter().map(|(dir, _)| dir.len() + 20).sum();
    if headers > budget {
        return None;
    }
    let share = (budget - headers) / dirs.len().max(1);
    let mut out = vec![format!(
        "{} paths in {} directories",
        paths.len(),
        dirs.len()
    )];
    for (dir, names) in &dirs {
        let mut line = format!("{dir} ({})", names.len());
        let base = line.len();
        let mut shown = 0usize;
        for name in names {
            if line.len() - base + name.len() + 1 > share {
                break;
            }
            line.push(' ');
            line.push_str(name);
            shown += 1;
        }
        if shown < names.len() {
            line.push_str(&format!(" [… +{}]", names.len() - shown));
        }
        out.push(line);
    }
    Some((out.join("\n"), true))
}

/// Text that does not repeat: exact start, exact end, and between them the
/// lines that give it structure, so the agent can ask for the right range.
fn outline(doc: &Doc, budget: usize) -> String {
    let lines = &doc.lines;
    // A handful of enormous lines: the budget goes to the lines themselves.
    let width = if lines.len() <= 20 {
        (budget * 9 / 10 / lines.len().max(1)).max(WIDTH)
    } else {
        WIDTH
    };
    let cost = |i: usize| lines[i].chars().count().min(width) + 1;
    let mut keep: HashSet<usize> = HashSet::new();
    let mut used = 0usize;
    let mut take = |range: &mut dyn Iterator<Item = usize>, limit: usize| {
        let mut spent = 0usize;
        for i in range {
            if spent + cost(i) > limit {
                break;
            }
            if keep.insert(i) {
                spent += cost(i);
            }
        }
        used += spent;
    };
    if lines.len() <= 20 {
        take(&mut (0..lines.len()), budget);
    } else {
        take(&mut (0..lines.len()), budget * 55 / 100);
        take(&mut (0..lines.len()).rev(), budget * 15 / 100);
    }

    let score = |i: usize| -> u8 {
        static HEAD: OnceLock<Regex> = OnceLock::new();
        let head = HEAD.get_or_init(|| {
            Regex::new(r"^(diff --git|@@ |#{1,4} |commit [0-9a-f]{7}|={3,} |-{3,} )")
                .expect("static heading regex")
        });
        let line = lines[i];
        let indent = line.len() - line.trim_start().len();
        let mut s = 0;
        if head.is_match(line) {
            s = 5;
        } else if line.len() < 200 && is_signal(line) {
            s = 3;
        }
        if line.starts_with(|c: char| c.is_ascii_alphabetic() || "_@#[<".contains(c)) {
            s += 1;
        }
        if indent <= 4 && line.trim_end().ends_with(['(', '{', ':']) {
            s += 2;
        }
        if i > 0 && lines[i - 1].trim().is_empty() {
            s += 1;
        }
        s
    };
    let mut by_score: Vec<Vec<usize>> = vec![Vec::new(); 10];
    for i in (0..lines.len()).filter(|i| !keep.contains(i)) {
        if !lines[i].trim().is_empty() {
            by_score[score(i) as usize].push(i);
        }
    }
    for level in by_score[2..].iter().rev().filter(|l| !l.is_empty()) {
        let each = level.iter().map(|&i| cost(i) + 18).sum::<usize>() / level.len();
        let room = budget.saturating_sub(used) / each.max(1);
        if room == 0 {
            break;
        }
        // Too many of the same rank: sample evenly so the map spans the text.
        for &i in level.iter().step_by(level.len().div_ceil(room)) {
            keep.insert(i);
            used += cost(i) + 18;
        }
    }
    doc.render(&keep, width).join("\n")
}

/// One `path = value` line per leaf, for JSON or JSON lines.
fn flatten_json(text: &str) -> Option<Vec<String>> {
    let t = text.trim();
    if !t.starts_with(['{', '[']) {
        return None;
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
        flatten_value(v, String::new(), &mut out);
        return Some(out);
    }
    for (i, line) in t.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        flatten_value(serde_json::from_str(line).ok()?, format!("[{i}]"), &mut out);
    }
    Some(out)
}

fn flatten_value(root: serde_json::Value, prefix: String, out: &mut Vec<String>) {
    use serde_json::Value;
    let mut stack = vec![(prefix, root)];
    while let Some((path, value)) = stack.pop() {
        match value {
            Value::Object(map) if !map.is_empty() => {
                let from = stack.len();
                stack.extend(map.into_iter().map(|(k, v)| {
                    let at = if path.is_empty() {
                        k
                    } else {
                        format!("{path}.{k}")
                    };
                    (at, v)
                }));
                stack[from..].reverse();
            }
            Value::Array(items) if !items.is_empty() => {
                let from = stack.len();
                stack.extend(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| (format!("{path}[{i}]"), v)),
                );
                stack[from..].reverse();
            }
            // Unquoted, so a string's words take part in the grouping.
            Value::String(s) => out.push(format!("{path} = {}", s.replace('\n', "\\n"))),
            leaf => out.push(format!("{path} = {leaf}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaped(text: &str) -> Shaped {
        fit_within(text, text, Content::Report, DEFAULT_MAX_OUTPUT_TOKENS)
    }

    #[test]
    fn small_output_is_untouched() {
        let text = "a\nb\n";
        let s = shaped(text);
        assert_eq!(
            (s.text.as_str(), s.kind, s.omitted),
            (text, Kind::Whole, false)
        );
    }

    #[test]
    fn repeated_lines_fold_and_the_rare_one_is_shown() {
        let mut lines: Vec<String> = (0..500)
            .map(|i| {
                format!(
                    "2026-01-01 10:00:{:02} INFO request {i} served in {}ms",
                    i % 60,
                    i * 7 % 90
                )
            })
            .collect();
        lines[250] = "2026-01-01 10:00:10 ERROR database connection refused".into();
        let text = lines.join("\n");
        let s = shaped(&text);
        assert_eq!(s.kind, Kind::Folded);
        assert!(s.omitted);
        assert!(s.text.contains("database connection refused"), "{}", s.text);
        assert!(
            s.text.contains("499x  2026-01-01 10:00:00 INFO request 0"),
            "{}",
            s.text
        );
        assert!(s.text.contains("[… lines "), "{}", s.text);
        assert!(s.text.len() * 3 < text.len());
    }

    #[test]
    fn the_odd_status_code_is_not_hidden_in_its_group() {
        let mut lines: Vec<String> = (0..400)
            .map(|i| format!("GET /items/{i} 200 {}ms", i * 13 % 700))
            .collect();
        lines[123] = "GET /items/123 500 31ms".into();
        let s = shaped(&lines.join("\n"));
        assert_eq!(s.kind, Kind::Folded);
        assert!(s.text.contains("GET /items/123 500 31ms"), "{}", s.text);
    }

    #[test]
    fn a_repeated_diagnostic_keeps_every_place() {
        let text: String = (1..=300)
            .map(|i| {
                format!(
                    "src/pkg/mod_{}.py:{i}:1: F401 `name_{i}` imported but unused\n",
                    i % 9
                )
            })
            .collect();
        let s = shaped(&text);
        assert_eq!(s.kind, Kind::Folded);
        for i in 1..=300usize {
            let file = format!("src/pkg/mod_{}.py:", i % 9);
            let hit = s.text.split([';', '\n', ' ']).any(|p| {
                p.strip_prefix(&file)
                    .is_some_and(|at| at.split([',', ':']).any(|n| n == i.to_string()))
            });
            assert!(hit, "place {i} is gone: {}", s.text);
        }
        assert!(s.text.len() * 4 < text.len(), "{}", s.text.len());
    }

    #[test]
    fn a_gap_names_lines_of_the_original_output() {
        // The filter dropped the first ten lines; the marker must still point at
        // the numbers `tokenix retrieve --lines` uses.
        let noise = "noise\n".repeat(10);
        let kept: String = (0..600).map(|i| format!("row {i} ok\n")).collect();
        let raw = format!("{noise}start here\n{kept}the end\n");
        let filtered = format!("start here\n{kept}the end\n");
        let s = fit_within(&filtered, &raw, Content::Report, DEFAULT_MAX_OUTPUT_TOKENS);
        assert_eq!(s.kind, Kind::Folded);
        let gap = s
            .text
            .lines()
            .find_map(|l| l.strip_prefix("[… lines "))
            .expect("gap");
        let (from, to) = gap.trim_end_matches(']').split_once('-').expect("range");
        let raw_lines: Vec<&str> = raw.lines().collect();
        assert!(
            raw_lines[from.parse::<usize>().unwrap() - 1].starts_with("row "),
            "{gap}"
        );
        assert!(
            raw_lines[to.parse::<usize>().unwrap() - 1].starts_with("row "),
            "{gap}"
        );
    }

    #[test]
    fn text_that_does_not_repeat_is_whole_up_to_the_ceiling_then_outlined() {
        // Spread the bits, or the "words" repeat every few hundred lines.
        let word = |i: usize| -> String {
            let mut x = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            (0..6)
                .map(|_| {
                    x ^= x >> 29;
                    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    char::from(b'a' + ((x >> 40) % 26) as u8)
                })
                .collect()
        };
        let prose = |n: usize| -> String {
            (0..n)
                .map(|i| {
                    format!(
                        "{} {} {} {}\n",
                        word(i),
                        word(i * 7 + 1),
                        word(i * 3 + 2),
                        word(i + 5)
                    )
                })
                .collect()
        };
        assert_eq!(shaped(&prose(600)).kind, Kind::Whole);
        let long = prose(4000);
        let s = shaped(&long);
        assert_eq!(s.kind, Kind::Outline);
        assert!(count_tokens(&s.text) <= DEFAULT_MAX_OUTPUT_TOKENS + 200);
        assert!(s.text.starts_with(long.lines().next().unwrap()));
        assert!(s.text.trim_end().ends_with(long.lines().last().unwrap()));
        assert!(s.text.contains("[… lines "));
    }

    #[test]
    fn exact_content_is_not_folded_below_the_ceiling() {
        let text: String = (0..400).map(|i| format!("  \"key{i}\": {i},\n")).collect();
        assert_eq!(
            fit_within(&text, &text, Content::Exact, 8000).kind,
            Kind::Whole
        );
        assert_eq!(
            fit_within(&text, &text, Content::Report, 8000).kind,
            Kind::Folded
        );
    }

    #[test]
    fn a_path_list_becomes_a_tree_without_losing_a_name() {
        let text: String = (0..400)
            .map(|i| format!("src/very/long/directory/name_{}/file{i}.rs\n", i % 5))
            .collect();
        let s = shaped(&text);
        assert_eq!((s.kind, s.omitted), (Kind::Tree, false));
        assert!((0..400).all(|i| s.text.contains(&format!("file{i}.rs"))));
        assert!(s.text.len() * 2 < text.len());
    }

    #[test]
    fn search_hits_print_each_path_once_and_keep_every_hit() {
        let text: String = (1..=60)
            .map(|i| {
                format!(
                    "src/some/long/path/module_{}.rs:{i}:    let value_{i} = {i};\n",
                    i / 21
                )
            })
            .collect();
        let s = fit_within(&text, &text, Content::Listing, DEFAULT_MAX_OUTPUT_TOKENS);
        assert!(!s.omitted);
        assert!(s.text.len() * 3 < text.len() * 2, "{}", s.text);
        for i in 1..=60 {
            let row = format!("{i}:    let value_{i} = {i};");
            assert!(
                s.text.lines().any(|l| l == row),
                "hit {i} is gone: {}",
                s.text
            );
        }
        assert_eq!(s.text.matches("module_1.rs").count(), 1);
    }

    #[test]
    fn hits_over_the_ceiling_keep_every_place() {
        let text: String = (1..=2000)
            .map(|i| {
                format!(
                    "src/m{}.rs:{i}:some call number {i} with words around it\n",
                    i / 200
                )
            })
            .collect();
        let s = fit_within(&text, &text, Content::Listing, 6000);
        assert!(s.omitted);
        for i in 1..=2000usize {
            let n = i.to_string();
            let kept = s.text.split(['\n', ',']).any(|p| {
                p == n || p.starts_with(&format!("{n}:")) || p.ends_with(&format!(".rs:{n}"))
            });
            assert!(kept, "place {i} is gone");
        }
    }

    #[test]
    fn findings_under_a_file_heading_keep_their_file_when_folded() {
        let mut text = String::new();
        for f in 0..40 {
            text.push_str(&format!("/app/src/file{f}.js\n"));
            for r in 1..=6 {
                text.push_str(&format!(
                    "  {}:7  error  Missing semicolon in statement  semi\n",
                    r * 3
                ));
            }
            text.push('\n');
        }
        let s = shaped(&text);
        assert_eq!(s.kind, Kind::Folded);
        for f in 0..40 {
            assert!(
                s.text.contains(&format!("file{f}.js:3")),
                "file{f}: {}",
                s.text
            );
        }
    }

    #[test]
    fn odd_inputs_never_panic_nor_grow() {
        let giant = "x".repeat(200_000);
        let accents = "é✓日本語 ".repeat(20_000);
        let open_quote = "it's 'odd \"\u{301}`\n".repeat(3_000);
        let json = format!("[{}]", vec!["{\"id\":1,\"ok\":true}"; 9_000].join(","));
        let crlf = "line 1 ok\r\n".repeat(3_000);
        let binary = "\0\u{1}\u{2}\u{fffd}".repeat(5_000);
        for text in [
            "",
            "\n",
            &giant,
            &accents,
            &open_quote,
            &json,
            &crlf,
            &binary,
        ] {
            for ceiling in [1, 200, 8000] {
                let s = fit_within(text, text, Content::Report, ceiling);
                assert!(s.text.len() <= text.len().max(64), "grew at {ceiling}");
            }
            assert_eq!(fit_within(text, text, Content::Report, 0).text, text);
        }
        assert!(!shaped(&crlf).text.replace("\r\n", "").contains('\n'));
        assert_eq!(shaped(&binary).kind, Kind::Binary);
    }
}
