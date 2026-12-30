//! Ask the tool itself for its short output before running it.
//!
//! `git status --short --branch` or `ruff check --output-format concise` is
//! smaller than anything a filter can do to the long form, and nothing has to be
//! guessed: the tool still prints every finding. A filter declares it as
//!
//! ```toml
//! [[filters.ruff.short]]
//! after = "ruff check"
//! add = ["--output-format", "concise"]
//! unless = ["--output-format"]
//! ```
//!
//! The rewrite is deliberately timid. Output that goes to a pipe or a file is
//! read by something else, a format the caller chose is the one they want, and
//! any shell syntax not understood here leaves the command as it was.

use serde::Deserialize;

/// See the module docs.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ShortForm {
    /// Program and subcommand, as words. `add` goes right after them.
    pub after: String,
    pub add: Vec<String>,
    /// Flags that mean the caller already chose an output format.
    #[serde(default)]
    pub unless: Vec<String>,
}

impl ShortForm {
    /// Arguments are inserted unquoted into a command for sh, PowerShell or
    /// cmd, so only characters that mean nothing to all three are allowed.
    pub fn issues(&self) -> Option<String> {
        let plain = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_=.,:/%+".contains(c))
        };
        if self.after.trim().is_empty() || self.add.is_empty() {
            return Some("short: `after` and `add` must not be empty".into());
        }
        self.add
            .iter()
            .find(|a| !plain(a))
            .map(|a| format!("short.add: {a:?} needs shell quoting"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortened {
    pub command: String,
    /// First flag of each insertion, to recognize a tool too old to know it.
    pub flags: Vec<String>,
}

impl Shortened {
    /// The tool refused our flag instead of running, so nothing happened yet
    /// and the original command can run in its place.
    pub fn refused(&self, stdout: &str, stderr: &str) -> bool {
        let complaint = [
            "unrecognized",
            "unknown",
            "unexpected",
            "invalid",
            "not valid",
            "no such option",
            "unsupported",
            "illegal",
            "not defined",
            "bad flag",
            "usage:",
        ];
        [stderr, stdout].iter().any(|text| {
            text.lines().take(40).any(|line| {
                let lower = line.to_lowercase();
                self.flags.iter().any(|flag| names(line, flag))
                    && complaint.iter().any(|c| lower.contains(c))
            })
        })
    }
}

/// The line talks about `flag`. Tools name a long flag with or without the
/// dashes; a single letter only counts alone, or any sentence would name it.
fn names(line: &str, flag: &str) -> bool {
    let bare = flag
        .split('=')
        .next()
        .unwrap_or(flag)
        .trim_start_matches('-');
    if bare.chars().count() > 1 {
        return line.to_lowercase().contains(&bare.to_lowercase());
    }
    line.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| word.trim_start_matches('-') == bare)
}

/// The same command asking for the short output, or `None` when no part of it
/// can be shortened. `TOKENIX_SHORT=0` turns this off.
pub fn shorten(command: &str) -> Option<Shortened> {
    if std::env::var("TOKENIX_SHORT").is_ok_and(|v| v == "0")
        || super::bypass_reason(command).is_some()
    {
        return None;
    }
    let forms: Vec<ShortForm> = super::load_filter_groups_for_command(command)
        .into_iter()
        .flatten()
        .flat_map(|f| f.short)
        .filter(|form| form.issues().is_none())
        .collect();
    shorten_with(command, &forms)
}

fn shorten_with(command: &str, forms: &[ShortForm]) -> Option<Shortened> {
    if forms.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(command.len() + 32);
    let mut copied = 0usize;
    let mut flags = Vec::new();
    for segment in segments(command)? {
        let words = words(command, segment);
        let found: Vec<(&ShortForm, usize)> = forms
            .iter()
            .filter_map(|form| Some((form, matches(&words, &form.after)?)))
            .collect();
        // The most specific entries decide, even when they decide to do nothing.
        let Some(end) = found.iter().map(|(_, end)| *end).max() else {
            continue;
        };
        for (form, _) in found.iter().filter(|(_, at)| *at == end) {
            let chosen = |w: &str| form.unless.iter().any(|u| is_flag(w, u));
            if flags.contains(&form.add[0]) && copied == end || words.iter().any(|(_, w)| chosen(w))
            {
                continue;
            }
            out.push_str(&command[copied..end]);
            out.push(' ');
            out.push_str(&form.add.join(" "));
            copied = end;
            flags.push(form.add[0].clone());
        }
    }
    if flags.is_empty() {
        return None;
    }
    out.push_str(&command[copied..]);
    Some(Shortened {
        command: out,
        flags,
    })
}

/// `--flag`, `--flag=x`, `-f`, `-fx`, or `f` inside a cluster such as `-qf`.
fn is_flag(word: &str, flag: &str) -> bool {
    if let Some(rest) = word.strip_prefix(flag) {
        if rest.is_empty() || rest.starts_with(['=', ':']) {
            return true;
        }
    }
    let mut letters = flag.chars();
    match (letters.next(), letters.next(), letters.next()) {
        (Some('-'), Some(letter), None) if letter != '-' => word
            .strip_prefix('-')
            .is_some_and(|w| !w.starts_with('-') && w.contains(letter)),
        _ => false,
    }
}

type Span = (usize, usize);

/// Parts of the command whose output goes to the caller. `None` when the
/// command uses syntax this scanner does not follow.
fn segments(command: &str) -> Option<Vec<Span>> {
    let b = command.as_bytes();
    let mut found: Vec<(Span, bool)> = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    let mut captured = false;
    while i < b.len() {
        let next = b.get(i + 1).copied();
        match b[i] {
            b'\\' if !cfg!(windows) => i += 1,
            b'`' | b'(' | b')' | b'{' | b'}' | b'<' => return None,
            b'\'' => i += 1 + command[i + 1..].find('\'')?,
            b'"' => {
                i += 1;
                while *b.get(i)? != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    } else if b[i] == b'`' || (b[i] == b'$' && b.get(i + 1) == Some(&b'(')) {
                        return None;
                    }
                    i += 1;
                }
            }
            b'>' => {
                let rest = &command[i + 1..];
                let target = rest.trim_start_matches(['>', ' ']);
                if !(rest.starts_with("&1") || rest.starts_with("&2")) {
                    let stderr = i > start && b[i - 1] == b'2';
                    if !(stderr || target.starts_with("/dev/null")) {
                        captured = true;
                    }
                }
                if rest.starts_with('&') {
                    i += 1;
                }
            }
            b'&' if next == Some(b'>') => {}
            b'&' | b'|' if next == Some(b[i]) => {
                found.push(((start, i), captured));
                captured = false;
                i += 1;
                start = i + 1;
            }
            b';' | b'\n' => {
                found.push(((start, i), captured));
                captured = false;
                start = i + 1;
            }
            b'|' => {
                found.push(((start, i), true));
                // Everything downstream reads a pipe instead of printing for us,
                // or prints what it read; either way it is not ours to change.
                captured = true;
                start = i + 1;
            }
            b'&' => return None,
            _ => {}
        }
        i += 1;
    }
    found.push(((start, command.len()), captured));
    Some(
        found
            .into_iter()
            .filter(|(_, captured)| !captured)
            .map(|(span, _)| span)
            .collect(),
    )
}

/// Words of a segment with the offset where each one ends.
fn words(command: &str, (from, to): Span) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut inside = false;
    for (i, c) in command[from..to].char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                inside = true;
            }
            None if c.is_whitespace() => {
                if inside || !word.is_empty() {
                    out.push((from + i, std::mem::take(&mut word)));
                }
                inside = false;
            }
            None => word.push(c),
        }
    }
    if inside || !word.is_empty() {
        out.push((to, word));
    }
    out
}

/// Offset right after `after` when the segment runs it, possibly behind an
/// environment assignment, a timer or a package runner.
fn matches(words: &[(usize, String)], after: &str) -> Option<usize> {
    let wanted: Vec<&str> = after.split_whitespace().collect();
    let mut i = 0usize;
    let get = |i: usize| words.get(i).map(|(_, w)| w.as_str());
    while let Some(word) = get(i) {
        let name = word
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(word)
            .trim_end_matches(".exe")
            .trim_end_matches(".cmd");
        if name == wanted[0] {
            let mut at = i + 1;
            // Options git takes before its subcommand.
            while name == "git" && wanted.len() > 1 {
                match get(at) {
                    Some("-C" | "-c") => at += 2,
                    Some("--no-pager" | "-P" | "--no-optional-locks") => at += 1,
                    _ => break,
                }
            }
            for want in &wanted[1..] {
                if get(at) != Some(*want) {
                    return None;
                }
                at += 1;
            }
            return words.get(at - 1).map(|(end, _)| *end);
        }
        i += match (name, get(i + 1)) {
            (
                "env" | "time" | "npx" | "bunx" | "pnpx" | "uvx" | "command" | "nice" | "nohup"
                | "sudo" | "doas",
                _,
            ) => 1,
            ("timeout", Some(d)) if d.starts_with(|c: char| c.is_ascii_digit()) => 2,
            ("uv" | "poetry" | "pipenv" | "pdm" | "rye" | "hatch", Some("run")) => 2,
            ("pnpm" | "yarn" | "bundle", Some("exec")) => 2,
            ("pnpm" | "yarn", Some("dlx")) | ("bun", Some("x")) => 2,
            ("python" | "python3" | "py", Some("-m")) => 2,
            _ if super::is_env_assignment(word) => 1,
            _ => return None,
        };
        while get(i) == Some("--") {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(after: &str, add: &[&str], unless: &[&str]) -> ShortForm {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        ShortForm {
            after: after.into(),
            add: own(add),
            unless: own(unless),
        }
    }

    fn run(command: &str) -> Option<String> {
        let forms = [
            form(
                "git status",
                &["--short", "--branch"],
                &["-s", "--short", "--porcelain", "-v"],
            ),
            form(
                "ruff check",
                &["--output-format", "concise"],
                &["--output-format"],
            ),
            form("pytest", &["-q"], &["-q", "-v"]),
        ];
        shorten_with(command, &forms).map(|s| s.command)
    }

    #[test]
    fn asks_for_the_short_format_wherever_the_tool_runs() {
        for (command, want) in [
            ("git status", "git status --short --branch"),
            (
                "git -C a/b status src",
                "git -C a/b status --short --branch src",
            ),
            (
                "cd x && git status; ls",
                "cd x && git status --short --branch; ls",
            ),
            (
                "ruff check . 2>&1",
                "ruff check --output-format concise . 2>&1",
            ),
            (
                "A=1 uv run ruff check 2>/dev/null",
                "A=1 uv run ruff check --output-format concise 2>/dev/null",
            ),
            (
                "timeout 60 python3 -m pytest 'a b'",
                "timeout 60 python3 -m pytest -q 'a b'",
            ),
            (
                ".venv/bin/pytest -k \"x or y\"",
                ".venv/bin/pytest -q -k \"x or y\"",
            ),
        ] {
            assert_eq!(run(command).as_deref(), Some(want), "{command}");
        }
    }

    #[test]
    fn leaves_alone_what_it_must_not_change() {
        for command in [
            "git status -sb",
            "git status --porcelain=v2",
            "git status | grep src",
            "git status > out.txt",
            "git status &",
            "ruff check --output-format=json .",
            "ruff format .",
            "pytest -xvs",
            "echo git status",
            "echo \"$(git status)\"",
            "(git status)",
            "cat <<E\ngit status\nE",
            "git commit -m 'git status'",
            "git status 'unclosed",
        ] {
            assert_eq!(run(command), None, "{command}");
        }
    }

    #[test]
    fn a_refused_flag_is_told_apart_from_a_failed_run() {
        let s = shorten_with(
            "ruff check .",
            &[form("ruff check", &["--output-format", "concise"], &[])],
        )
        .expect("shortened");
        assert!(s.refused("", "error: unexpected argument '--output-format' found"));
        assert!(!s.refused(
            "a.py:1:1: F401 `os` imported but unused\nFound 1 error.",
            ""
        ));
    }

    #[test]
    fn privilege_and_download_runners_are_looked_through() {
        let apt = [form("apt-get install", &["-q"], &[])];
        assert_eq!(
            shorten_with("sudo apt-get install -y jq", &apt).map(|s| s.command),
            Some("sudo apt-get install -q -y jq".into())
        );
        assert_eq!(shorten_with("sudo -u x apt-get install jq", &apt), None);
        let ty = [form("ty check", &["--output-format", "concise"], &[])];
        for runner in ["uvx", "pnpm dlx", "bun x"] {
            assert_eq!(
                shorten_with(&format!("{runner} ty check ."), &ty).map(|s| s.command),
                Some(format!("{runner} ty check --output-format concise ."))
            );
        }
    }

    #[test]
    fn a_single_letter_flag_is_not_found_inside_other_words() {
        let s = shorten_with(
            "apt-get install x",
            &[form("apt-get install", &["-q"], &[])],
        )
        .expect("shortened");
        assert!(s.refused("", "E: Command line option 'q' [from -q] is unknown."));
        assert!(!s.refused("", "E: Unknown package required by quilt"));
    }

    #[test]
    fn arguments_that_need_quoting_are_rejected() {
        assert!(form("x", &["--a=$HOME"], &[]).issues().is_some());
        assert!(form("x", &["a b"], &[]).issues().is_some());
        assert!(form("x", &["--format=%h%x20%as"], &[]).issues().is_none());
    }

    #[test]
    fn every_bundled_short_form_is_valid_and_used_by_its_own_filter() {
        let mut problems = Vec::new();
        for (name, f) in super::super::load_bundled_filters_named() {
            for form in &f.short {
                problems.extend(form.issues().map(|i| format!("{name}: {i}")));
                if !form
                    .unless
                    .contains(&form.add[0].split('=').next().unwrap().to_string())
                {
                    problems.push(format!("{name}: `unless` must list {}", form.add[0]));
                }
                match shorten(&form.after) {
                    Some(s) if s.flags.contains(&form.add[0]) => {}
                    other => problems.push(format!("{name}: `{}` gives {other:?}", form.after)),
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
