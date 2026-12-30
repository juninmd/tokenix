//! `block_strip`: drop lines that are noise only inside one kind of block. rustc
//! prints each warning as a header, a location and a source snippet; the first
//! two carry the signal, the snippet repeats the file. Errors use the same
//! frame but keep theirs, which is why this is scoped by a start pattern.

use regex::Regex;
use serde::Deserialize;
use std::sync::Arc;

use super::cached_regex;

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct BlockStrip {
    /// A line matching this opens a block. It is kept unless `drop_start`.
    pub start: String,
    /// A line matching this closes the block and is not part of it. Default: blank line.
    #[serde(default)]
    pub end: Option<String>,
    /// Lines of the block to drop.
    pub strip: Vec<String>,
    /// Drop the opening line too: the whole block is noise, like a stack frame
    /// of the test runner printed over several lines.
    #[serde(default)]
    pub drop_start: bool,
}

const DEFAULT_END: &str = r"^\s*$";

struct Rule {
    start: Arc<Regex>,
    end: Arc<Regex>,
    strip: Vec<Arc<Regex>>,
    drop_start: bool,
}

/// Runs before blank lines are stripped, since a blank line is the default terminator.
pub fn apply_block_strip(lines: Vec<String>, rules: &[BlockStrip]) -> Vec<String> {
    let rules: Vec<Rule> = rules
        .iter()
        .filter_map(|r| {
            Some(Rule {
                start: cached_regex(&r.start)?,
                end: cached_regex(r.end.as_deref().unwrap_or(DEFAULT_END))?,
                strip: r.strip.iter().filter_map(|p| cached_regex(p)).collect(),
                drop_start: r.drop_start,
            })
        })
        .collect();
    let mut open: Option<&Rule> = None;
    lines
        .into_iter()
        .filter(|line| {
            if let Some(rule) = rules.iter().find(|r| r.start.is_match(line)) {
                open = Some(rule);
                return !rule.drop_start;
            }
            match open {
                Some(rule) if rule.end.is_match(line) => {
                    open = None;
                    true
                }
                Some(rule) => !rule.strip.iter().any(|re| re.is_match(line)),
                None => true,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    fn snippets() -> Vec<BlockStrip> {
        vec![BlockStrip {
            start: r"^warning(\[[\w-]+\])?: ".into(),
            end: Some(r"^(\s*$|[A-Za-z])".into()),
            strip: vec![r"^\s*\d+\s*\|".into(), r"^\s*\|[\s^|~+-]*$".into()],
            drop_start: false,
        }]
    }

    const RUSTC: &str = "warning: unused variable: `a`\n --> src/lib.rs:2:38\n  |\n2 | let a = x;\n  |     ^ help: prefix it\n\nerror[E0425]: cannot find value `b`\n --> src/lib.rs:9:5\n  |\n9 |     b\n  |     ^ not found in this scope\n";

    #[test]
    fn a_frame_of_the_runner_goes_whole_and_the_callers_frame_stays() {
        let rule = vec![BlockStrip {
            start: r"^\S*/_pytest/\S*:\d+: in ".into(),
            end: Some(r"^\S".into()),
            strip: vec![".".into()],
            drop_start: true,
        }];
        let raw = "lib/_pytest/python.py:508: in load\n    mod = f(\nlib/_pytest/path.py:5: in f\n    g()\ntests/test_a.py:3: in <module>\n    import nope\nE   ModuleNotFoundError: nope\n";
        assert_eq!(
            apply_block_strip(lines(raw), &rule).join("\n"),
            "tests/test_a.py:3: in <module>\n    import nope\nE   ModuleNotFoundError: nope"
        );
    }

    #[test]
    fn a_warning_loses_its_source_but_not_its_advice_and_errors_keep_everything() {
        let out = apply_block_strip(lines(RUSTC), &snippets()).join("\n");
        assert!(
            out.contains("--> src/lib.rs:2:38\n  |     ^ help: prefix it\n\nerror"),
            "{out}"
        );
        assert!(
            out.contains("9 |     b\n  |     ^ not found in this scope"),
            "{out}"
        );
        assert!(!out.contains("let a = x"), "{out}");
    }

    #[test]
    fn output_without_a_matching_block_is_untouched() {
        let raw = lines("   Compiling demo v0.1.0\n    Finished dev\n");
        assert_eq!(apply_block_strip(raw.clone(), &snippets()), raw);
    }
}
