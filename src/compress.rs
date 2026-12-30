use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::chunker::count_tokens;
use crate::shape::{Content, Kind, Shaped};
use crate::store::{log_hook_event, HookEvent};

mod shell;

const POST_HOOK_TOOLS: &[&str] = &["Bash", "ListDirectory"];

const UNFILTERED_LOG_CAP: u64 = 262_144; // 256 KB before rotation

fn log_unfiltered_cmd(cmd: &str) {
    let cmd = cmd.trim();
    // Skip empties and multi-line commands (for-loops, heredocs): they log one
    // entry per line and pollute the "what to filter next" signal with fragments
    // like `for`, `done`, and stray regex pieces rather than real command names.
    if cmd.is_empty() || cmd.contains('\n') {
        return;
    }
    // Write to the global ~/.tokenix/ dir, not the project dir, to avoid
    // accidentally committing internal tokenix logs.
    let log_path = match crate::store::global_dir() {
        Some(h) => h.join("unfiltered_cmds.log"),
        None => return,
    };
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Rotate at the cap so the log cannot grow unbounded (one generation kept).
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() >= UNFILTERED_LOG_CAP) {
        let _ = std::fs::rename(&log_path, log_path.with_extension("log.1"));
    }
    // Shell input is where credentials actually live (`curl -H "Authorization:
    // Bearer …"`, `psql postgres://user:pw@host`). The failure tee already
    // masks them before writing; this log did not, and it is long-lived.
    let entry = format!("{}\n", crate::redact::redact_credentials(cmd));
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = f.write_all(entry.as_bytes());
        crate::store::restrict_to_owner(&log_path);
    }
}

#[cfg(any(test, feature = "forensics"))]
/// Known noise removed, then fitted by shape. For callers with no way to offer
/// the original back (`with_way_back` adds one).
pub fn compress_bash_output(cmd: &str, s: &str) -> String {
    compress_stream(cmd, s, false, None, None).text
}

/// The optional reader and what the agent said it wants from the command.
type Reading<'a> = Option<(&'a crate::reader::Reader, Option<&'a str>)>;

fn compress_stream(
    cmd: &str,
    s: &str,
    is_stderr: bool,
    exit_ok: Option<bool>,
    reading: Reading,
) -> Shaped {
    // `tokenix retrieve <key>` is the escape hatch the recovery marker itself
    // advertises. Running its output back through this function would clip it
    // again and print a NEW marker pointing at the SAME key — an unreachable
    // full output. Never compress it, single command or not.
    if is_tokenix_retrieve_command(cmd) {
        return Shaped {
            text: s.to_string(),
            kind: Kind::Whole,
            omitted: false,
        };
    }
    let reduced = remove_noise(cmd, s, is_stderr, exit_ok);
    let content = asked_content(cmd);
    let (reduced, raw) = if content == Content::Exact {
        (reduced, std::borrow::Cow::Borrowed(s))
    } else {
        let here = std::env::current_dir().unwrap_or_default();
        // The original goes along so that line numbers still match.
        (
            relative_paths(&reduced, &here).into_owned(),
            relative_paths(s, &here),
        )
    };
    let fitted = crate::shape::fit(&reduced, &raw, content);
    if let Some((reader, goal)) = reading {
        if content == Content::Report && matches!(fitted.kind, Kind::Whole | Kind::Outline) {
            let lines: Vec<&str> = reduced.lines().collect();
            let numbers = crate::shape::line_numbers(&lines, s);
            let answer = reader.read(&crate::reader::Request {
                command: cmd,
                goal,
                lines: numbers.into_iter().zip(lines).collect(),
            });
            if let Some(answer) = answer {
                return Shaped {
                    text: format!(
                        "[summary by the configured reader, not the output itself]\n{answer}"
                    ),
                    kind: Kind::Outline,
                    omitted: true,
                };
            }
        }
    }
    fitted
}

/// `/home/me/project/src/a.rs` is `src/a.rs` to an agent working in that
/// directory, and reporters repeat the prefix on every finding.
fn relative_paths<'a>(s: &'a str, here: &Path) -> std::borrow::Cow<'a, str> {
    let here = here.to_string_lossy();
    // The root or a one-letter directory would match unrelated text.
    if here.len() < 6 || !s.contains(here.as_ref()) {
        return s.into();
    }
    let pattern = format!(r#"(^|[\s"'`(\[]){}[/\\]([\w.@-])"#, regex::escape(&here));
    match regex::RegexBuilder::new(&pattern).multi_line(true).build() {
        Ok(re) => re.replace_all(s, "$1$2"),
        Err(_) => s.into(),
    }
}

/// The filter for `cmd`, or what is noise in any output.
fn remove_noise(cmd: &str, s: &str, is_stderr: bool, exit_ok: Option<bool>) -> String {
    // User-defined TOML filters take priority over built-in heuristics.
    let user_filters = crate::filters::load_filter_groups_for_command(cmd);
    if let Some(f) = crate::filters::find_filter_ranked(cmd, &user_filters) {
        // Never lose content: a `;`/`&&`/`||` compound runs independent
        // commands whose raw stdout is concatenated into one blob before any
        // filter sees it. An *allowlist* filter (`keep_lines_matching`) that
        // only resolved because one inner segment looks like its target would
        // drop every line of the other segments. A denylist filter stays
        // exempt: it can only remove lines it recognizes as noise, which is the
        // shape `cd repo; gitleaks detect` relies on.
        let lossy_allowlist = !f.keep_lines_matching.is_empty();
        let resolved_only_via_segment = crate::filters::has_sequential_operator(cmd)
            && !crate::filters::filter_matches_whole_command(cmd, &f.match_command);
        if !(lossy_allowlist && resolved_only_via_segment) {
            if is_stderr && !f.filter_stderr {
                return remove_generic_noise(s);
            }
            return crate::filters::apply_filter_with_exit(s, f, exit_ok);
        }
    }

    // No filter matched — record for later analysis (tokenix filter list).
    log_unfiltered_cmd(cmd);

    let raw_lines: Vec<&str> = s.lines().collect();
    if is_status_poll_output(&raw_lines) {
        let out = compress_status_poll(&raw_lines);
        if out.len() < s.len() {
            return out;
        }
    }

    let base = remove_generic_noise(s);
    let lines: Vec<&str> = base.lines().collect();
    if is_cargo_output(&lines) {
        return lines
            .iter()
            .filter(|l| !is_cargo_noise(l))
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
    }
    base
}

/// Is the output content the agent asked to read (a file, a diff), a list it
/// will pick from (search hits, file names), or a report?
fn asked_content(cmd: &str) -> Content {
    const READERS: &[&str] = &[
        "cat",
        "bat",
        "head",
        "tail",
        "sed",
        "awk",
        "less",
        "more",
        "nl",
        "type",
        "get-content",
        "gc",
        "diff",
        "jq",
        "yq",
        "cut",
        "column",
    ];
    const FINDERS: &[&str] = &[
        "grep",
        "egrep",
        "rg",
        "ag",
        "ack",
        "select-string",
        "find",
        "fd",
    ];
    let mut asked = Content::Report;
    for part in crate::filters::split_on_operators(cmd) {
        let effective = crate::filters::get_effective_command(&part);
        let mut words = effective.split_whitespace();
        let Some(program) = words.next() else {
            continue;
        };
        let name = program
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(program)
            .trim_end_matches(".exe")
            .to_ascii_lowercase();
        let git = (name == "git")
            .then(|| {
                words
                    .find(|w| matches!(*w, "diff" | "show" | "blame" | "grep" | "log" | "ls-files"))
            })
            .flatten();
        if READERS.contains(&name.as_str())
            || git.is_some_and(|w| !matches!(w, "grep" | "ls-files"))
        {
            return Content::Exact;
        }
        if FINDERS.contains(&name.as_str()) || git.is_some() {
            asked = Content::Listing;
        }
    }
    asked
}

/// Recognizes output cargo itself wrote. The words alone are not enough: any
/// deploy script prints `Finished upload` or `Compiling assets`, and taking it
/// for cargo replaced its real output with whatever cargo's prefixes matched.
fn is_cargo_output(lines: &[&str]) -> bool {
    lines.iter().take(50).any(|l| {
        let t = l.trim();
        is_cargo_unit(t)
            || t.strip_prefix("Finished ").is_some_and(|rest| {
                ["`", "dev", "release", "test", "bench"]
                    .iter()
                    .any(|profile| rest.starts_with(profile))
            })
            || t.strip_prefix("error[E")
                .is_some_and(|code| code.starts_with(|c: char| c.is_ascii_digit()))
            || t.contains("test result: ok.")
            || t.contains("test result: FAILED.")
    })
}

/// `Compiling serde v1.0.2`: a cargo verb followed by a crate and its version.
fn is_cargo_unit(t: &str) -> bool {
    let mut words = t.split_whitespace();
    matches!(
        words.next(),
        Some("Compiling" | "Checking" | "Fresh" | "Downloaded" | "Documenting")
    ) && words.nth(1).is_some_and(|v| {
        v.strip_prefix('v')
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// Cargo progress, which right-aligns its verb to column 12, or a passing test.
fn is_cargo_noise(line: &str) -> bool {
    const VERBS: &[&str] = &[
        "Compiling",
        "Checking",
        "Fresh",
        "Dirty",
        "Downloading",
        "Downloaded",
        "Updating",
        "Locking",
        "Adding",
        "Blocking",
        "Running",
        "Doc-tests",
        "Documenting",
        "Generated",
        "Packaging",
        "Verifying",
        "Installing",
        "Installed",
    ];
    let t = line.trim();
    let status = VERBS
        .iter()
        .any(|verb| line.starts_with(&format!("{verb:>12} ")));
    status || is_cargo_unit(t) || (t.starts_with("test ") && t.ends_with(" ... ok"))
}

fn is_status_poll_output(lines: &[&str]) -> bool {
    lines
        .iter()
        .take(80)
        .filter(|line| {
            let t = line.trim();
            t.starts_with("phase=") || t.starts_with("status=") || t.starts_with("state=")
        })
        .count()
        >= 3
}

fn compress_status_poll(lines: &[&str]) -> String {
    let mut out = Vec::new();
    let mut last_poll: Option<String> = None;
    let mut last_count = 0usize;

    let flush = |out: &mut Vec<String>, last: &mut Option<String>, count: &mut usize| {
        if let Some(value) = last.take() {
            if *count > 1 {
                out.push(format!("{value} x{count}"));
            } else {
                out.push(value);
            }
        }
        *count = 0;
    };

    for line in lines {
        let t = line.trim();
        let is_poll =
            t.starts_with("phase=") || t.starts_with("status=") || t.starts_with("state=");

        if is_poll {
            match &last_poll {
                Some(last) if last == t => {
                    last_count += 1;
                }
                _ => {
                    flush(&mut out, &mut last_poll, &mut last_count);
                    last_poll = Some(t.to_string());
                    last_count = 1;
                }
            }
            continue;
        }

        flush(&mut out, &mut last_poll, &mut last_count);
        out.push(line.to_string());
    }

    flush(&mut out, &mut last_poll, &mut last_count);
    out.join("\n")
}

/// True for a `tokenix retrieve <key>` invocation, however it got there (a
/// bare call, or one wrapped by env assignments / `cmd /c` / a package
/// runner — anything `get_effective_command` already unwraps for other
/// detectors in this file).
fn is_tokenix_retrieve_command(cmd: &str) -> bool {
    let effective = crate::filters::get_effective_command(cmd);
    let mut tokens = effective.split_whitespace();
    let Some(bin) = tokens.next() else {
        return false;
    };
    let base = Path::new(bin)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(bin);
    base.eq_ignore_ascii_case("tokenix") && tokens.next() == Some("retrieve")
}

/// Minimum length of an unbroken base64 run before it is treated as an embedded
/// blob and redacted. Prose, code, hashes, and even minified JS break the base64
/// alphabet with whitespace or punctuation long before this length, so a run this
/// long is effectively always a real payload (embedded image, tar/binary dump).
const BASE64_MIN: usize = 512;

/// Label a base64 run by its decoded magic bytes so the redaction says what was
/// dropped (`png image base64`) instead of an opaque `base64 blob`. Matching is on
/// the base64-encoded prefix — the first few base64 chars deterministically encode
/// the leading file-magic bytes.
fn base64_blob_kind(run: &[u8]) -> &'static str {
    let head = std::str::from_utf8(&run[..run.len().min(16)]).unwrap_or("");
    if head.starts_with("iVBORw0KGgo") {
        "png image base64"
    } else if head.starts_with("/9j/") {
        "jpeg image base64"
    } else if head.starts_with("R0lGOD") {
        "gif image base64"
    } else if head.starts_with("UklGR") {
        "webp/riff base64"
    } else if head.starts_with("JVBERi0") {
        "pdf base64"
    } else if head.starts_with("H4sI") {
        "gzip base64"
    } else {
        "base64 blob"
    }
}

/// A long run of base64-alphabet bytes is only a real blob if it looks like
/// encoded binary — mixed-case letters, or a base64 symbol (`+ / = - _`). Pure-hex
/// or all-digit runs (checksum manifests, id lists, hex dumps) are spared: real
/// base64 of binary is mixed-case/symbol-rich with overwhelming probability, so
/// this avoids silently eating a list of sha256 hashes or a numeric column.
fn looks_like_base64(run: &[u8]) -> bool {
    // `-` and `_` are base64url characters, but they are also how humans join
    // words: a long kebab/snake identifier chain (`build-step-1-step-2-...`,
    // a joined list of slugs) hit this and was silently redacted. Real base64
    // payloads do not decompose into many short separator-delimited groups, so
    // reject that shape before anything else.
    let separator_groups = run
        .split(|b| matches!(b, b'-' | b'_'))
        .filter(|g| !g.is_empty())
        .count();
    if separator_groups >= 4 {
        let avg_group = run.len() / separator_groups;
        if avg_group < 12 {
            return false;
        }
    }

    let mut has_lower = false;
    let mut has_upper = false;
    for &b in run {
        match b {
            // `+ / =` cannot appear in an identifier, so they are proof on their
            // own. `-` and `_` are NOT: treating them as proof made the very
            // first hyphen of a lowercase kebab chain end the scan with "base64"
            // before the mixed-case test could spare it.
            // `/` is not proof: it is the path separator, so a long lowercase path
            // would look like base64. It only counts with the mixed-case test.
            b'+' | b'=' => return true,
            b'a'..=b'z' => has_lower = true,
            b'A'..=b'Z' => has_upper = true,
            _ => {}
        }
        if has_lower && has_upper {
            return true;
        }
    }
    false
}

/// Redact long base64 / data-URI blobs (embedded PNGs, tar/binary dumps) that
/// otherwise replay tens of thousands of tokens of pure noise into context. A
/// `data:<mime>;base64,` prefix is preserved (its `:`/`;`/`,` break the run), so
/// only the payload is dropped. Operates on bytes but only ever removes ASCII
/// base64 runs, so the result stays valid UTF-8.
fn strip_base64_blobs(s: &str) -> String {
    if s.len() < BASE64_MIN {
        return s.to_string();
    }
    let is_b64 = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_');
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut changed = false;
    while i < bytes.len() {
        if is_b64(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_b64(bytes[i]) {
                i += 1;
            }
            let run = i - start;
            let slice = &bytes[start..i];
            if run >= BASE64_MIN && looks_like_base64(slice) {
                let kind = base64_blob_kind(slice);
                out.extend_from_slice(format!("[{kind} omitted: {run} chars]").as_bytes());
                changed = true;
            } else {
                out.extend_from_slice(slice);
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if !changed {
        return s.to_string();
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Minimum encoded width of an interior line and minimum consecutive-line count for
/// a *wrapped* base64 block (MIME/PEM/`base64`/`openssl` wrap at 64–76 cols, which
/// the contiguous scanner misses because each line is under `BASE64_MIN`).
const WRAP_MIN_LINE: usize = 60;
const WRAP_MIN_LINES: usize = 5;

/// Collapse line-wrapped base64 blocks (PEM certs/keys, `base64 file`, binary git
/// patches) that `strip_base64_blobs` cannot see because the newline every ~76
/// chars keeps each run under `BASE64_MIN`. A block is ≥`WRAP_MIN_LINES` consecutive
/// pure-base64 lines of width ≥`WRAP_MIN_LINE` (plus one optional shorter padded
/// tail line). PEM `-----BEGIN/END-----` markers contain spaces/dashes-with-spaces
/// so they are not base64 lines and survive, keeping the block's context.
fn strip_wrapped_base64(s: &str) -> String {
    if s.len() < BASE64_MIN {
        return s.to_string();
    }
    let is_b64_line = |t: &str| {
        !t.is_empty()
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
    };
    let trailing = s.ends_with('\n');
    let lines: Vec<&str> = s.trim_end_matches('\n').split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut changed = false;
    while i < lines.len() {
        let t = lines[i].trim();
        if is_b64_line(t) && t.len() >= WRAP_MIN_LINE {
            let start = i;
            let mut chars = 0usize;
            while i < lines.len()
                && is_b64_line(lines[i].trim())
                && lines[i].trim().len() >= WRAP_MIN_LINE
            {
                chars += lines[i].trim().len();
                i += 1;
            }
            // The final padded chunk of a real block is a shorter line, but a normal
            // all-alnum word (`done`, `trailer`) also qualifies — absorbing it would
            // eat legit text. Leave it: a single ≤76-char line is negligible tokens.
            let count = i - start;
            if count >= WRAP_MIN_LINES
                && chars >= BASE64_MIN
                && looks_like_base64(lines[start].trim().as_bytes())
            {
                let kind = base64_blob_kind(lines[start].trim().as_bytes());
                out.push(format!(
                    "[{kind} omitted: {chars} chars across {count} lines]"
                ));
                changed = true;
            } else {
                for line in &lines[start..i] {
                    out.push((*line).to_string());
                }
            }
        } else {
            out.push(lines[i].to_string());
            i += 1;
        }
    }
    if !changed {
        return s.to_string();
    }
    let mut joined = out.join("\n");
    if trailing {
        joined.push('\n');
    }
    joined
}

/// Redact both single-line/data-URI and line-wrapped base64 blobs.
fn redact_base64_blobs(s: &str) -> String {
    strip_wrapped_base64(&strip_base64_blobs(s))
}

/// The line terminator that dominates `s`.
///
/// Every `\r\n` also contains a `\n`, so CRLF dominates when it accounts for
/// more than half of all newlines.
pub(crate) fn dominant_eol(s: &str) -> &'static str {
    let crlf = s.matches("\r\n").count();
    let lf = s.matches('\n').count();
    if crlf > 0 && crlf * 2 > lf {
        "\r\n"
    } else {
        "\n"
    }
}

/// Restore `eol` over output that the line pipeline has normalized to LF.
///
/// Every transform in this crate splits with `.lines()` — which consumes `\r\n`
/// and `\n` alike — and rejoins with `"\n"`. On a CRLF input that silently hands
/// the agent a copy where *every* line ending differs from the bytes on disk. If
/// the agent then quotes those lines into an exact-match edit (SEARCH/REPLACE,
/// `str_replace`), the anchor cannot match: measured elsewhere as successful
/// patch application dropping from 27/40 to 15/40 when compression rewrote the
/// bytes an edit tool has to reproduce. Windows is this project's primary
/// platform, so this is the common case, not the corner case.
pub(crate) fn restore_eol(out: String, eol: &str) -> String {
    if eol != "\r\n" || out.is_empty() {
        return out;
    }
    // Normalize first so a partially-CRLF result cannot become `\r\r\n`.
    out.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// For text that did not come from a known command, such as an MCP result.
pub fn compress_output(s: &str) -> Shaped {
    crate::shape::fit(&remove_generic_noise(s), s, Content::Report)
}

/// Noise in any output: terminal control, redraws, embedded blobs, repetition.
fn remove_generic_noise(s: &str) -> String {
    let eol = dominant_eol(s);
    // Redact embedded base64 blobs first: a data URI inside a JSON string would
    // otherwise survive JSON compaction at full weight.
    let text = redact_base64_blobs(s);
    // The other transforms (ANSI, emoji, blank lines) don't apply to JSON.
    let compacted = compact_json(&text);
    let out = if compacted != text {
        compacted
    } else {
        let s = strip_ansi(&text);
        let s = collapse_cr_redraws(&s);
        let s = strip_git_crlf_warnings(&s);
        let s = remove_emojis(&s);
        let s = collapse_blank_lines(&s);
        let s = group_repeated_blocks(&s);
        let s = group_repeated_lines(&s);
        collapse_progress(&s)
    };
    restore_eol(out, eol)
}

/// Collapse bare `\r` terminal redraws (spinners, `tqdm`, `docker build`,
/// `cargo` download bars) down to the final visible frame on each line, while
/// preserving trailing `\r` from `\r\n` CRLF lines (which `restore_eol` handles).
fn collapse_cr_redraws(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    let trailing_nl = s.ends_with('\n');
    let source = s.strip_suffix('\n').unwrap_or(s);
    let mut out = String::with_capacity(s.len());
    for (idx, line) in source.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        // Strip the `\r` belonging to a `\r\n` line ending before inspecting
        // bare carriage-return redraws inside the line itself.
        let body = line.strip_suffix('\r').unwrap_or(line);
        if body.contains('\r') {
            // Each `\r` returns to column 0 and the next segment overwrites the
            // characters it covers, so `abcdef\rxy` shows as `xycdef`.
            let mut frame: Vec<char> = Vec::new();
            for seg in body.split('\r').filter(|seg| !seg.trim().is_empty()) {
                let chars: Vec<char> = seg.chars().collect();
                if chars.len() >= frame.len() {
                    frame = chars;
                } else {
                    frame[..chars.len()].copy_from_slice(&chars);
                }
            }
            out.extend(frame);
        } else {
            out.push_str(body);
        }
    }
    if trailing_nl {
        out.push('\n');
    }
    out
}

fn strip_git_crlf_warnings(s: &str) -> String {
    if !s.contains("LF will be replaced by CRLF") && !s.contains("CRLF will be replaced by LF") {
        return s.to_string();
    }
    s.lines()
        .filter(|l| {
            let t = l.trim();
            !(t.starts_with("warning:")
                && (t.contains("LF will be replaced by CRLF")
                    || t.contains("CRLF will be replaced by LF")))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod eol_tests {
    use super::*;

    #[test]
    fn paths_below_the_working_directory_become_relative() {
        let here = Path::new("/home/me/app");
        let rel = |s| relative_paths(s, here).into_owned();
        assert_eq!(rel("/home/me/app/src/a.rs:1: x"), "src/a.rs:1: x");
        assert_eq!(rel("at f (/home/me/app/b.js:2:3)"), "at f (b.js:2:3)");
        for other in [
            "/home/me/app2/src/a.rs",
            "file:///home/me/app/a.html",
            "/mnt/home/me/app/a.rs",
            "in /home/me/app",
        ] {
            assert_eq!(rel(other), other);
        }
        assert_eq!(relative_paths("/x/a.rs", Path::new("/x")), "/x/a.rs");
    }

    #[test]
    fn crlf_survives_the_compression_pipeline() {
        // Regression: `.lines()` + `join("\n")` laundered CRLF into LF, so every
        // line the agent got back differed from disk by one byte.
        let src = "fn main() {\r\n    println!(\"hi\");\r\n}\r\n";
        let out = compress_output(src).text;
        assert!(
            out.contains("\r\n"),
            "CRLF input must come back CRLF, got {out:?}"
        );
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "no bare LF may survive in a CRLF payload: {out:?}"
        );
    }

    #[test]
    fn lf_input_stays_lf() {
        let src = "fn main() {\n    println!(\"hi\");\n}\n";
        assert!(!compress_output(src).text.contains('\r'));
    }

    #[test]
    fn git_crlf_warnings_are_stripped() {
        let input = "warning: in the working copy of 'src/main.rs', LF will be replaced by CRLF the next time Git touches it\nreal output\nwarning: in the working copy of 'src/lib.rs', CRLF will be replaced by LF the next time Git touches it\n";
        let out = compress_output(input).text;
        assert_eq!(out.trim(), "real output");
    }

    #[test]
    fn dominant_eol_picks_the_majority() {
        assert_eq!(dominant_eol("a\r\nb\r\nc\r\n"), "\r\n");
        assert_eq!(dominant_eol("a\nb\nc\n"), "\n");
        assert_eq!(dominant_eol(""), "\n");
        // Mixed endings: a lone CRLF in a mostly-LF payload must not flip it.
        assert_eq!(dominant_eol("a\nb\nc\r\nd\n"), "\n");
    }

    #[test]
    fn restore_eol_is_idempotent() {
        let once = restore_eol("a\nb\n".to_string(), "\r\n");
        assert_eq!(once, "a\r\nb\r\n");
        assert_eq!(restore_eol(once.clone(), "\r\n"), once);
    }

    #[test]
    fn cr_redraw_overwrites_the_start_of_the_line() {
        assert_eq!(collapse_cr_redraws("abcdef\rxy"), "xycdef");
        assert_eq!(collapse_cr_redraws("10%\r100%"), "100%");
    }

    #[test]
    fn cr_redraws_collapse_to_final_frame() {
        let raw = "Downloading 10%\rDownloading 50%\rDownloading 100%\ndone\n";
        let out = compress_output(raw).text;
        assert_eq!(out, "Downloading 100%\ndone\n");
        // Trailing \r without newline also collapses to final frame.
        let spin = "step 1\rstep 2\rfinished\r";
        assert_eq!(collapse_cr_redraws(spin), "finished");
        // CRLF line endings stay intact.
        let crlf = "line 1\r\nloading 10%\rloading 100%\r\n";
        assert_eq!(compress_output(crlf).text, "line 1\r\nloading 100%\r\n");
    }

    #[test]
    fn generic_compress_keeps_a_verdict_banner_but_drops_a_bar() {
        let mut lines: Vec<String> = (0..60).map(|i| format!("log line {i}")).collect();
        lines.push("=========== 1 failed, 3 passed in 0.12s ===========".to_string());
        lines.push("[====================>          ] 45%".to_string());
        let input = lines.join("\n");
        let out = collapse_progress(&input);
        assert!(out.contains("1 failed, 3 passed"), "{out}");
        assert!(!out.contains("45%"), "{out}");
    }
}

/// Longest block a repeat scan will consider. Loop bodies that spam a context
/// window (a PowerShell exception block, a retry banner, a k8s poll report) are
/// typically a handful of lines; scanning wider costs time for no real gain.
const MAX_REPEAT_BLOCK_LINES: usize = 12;

/// Collapse consecutive repetitions of a multi-line *block*.
///
/// `group_repeated_lines` only sees runs of identical adjacent lines, so a
/// watch/poll loop that re-emits the same 8-line stanza hundreds of times slips
/// through untouched (measured: a single monitoring session cost ~617k tokens
/// this way). A block repeated 3+ times is kept once, annotated with the count.
fn group_repeated_blocks(s: &str) -> String {
    let trailing_newline = s.ends_with('\n');
    let source = if trailing_newline {
        &s[..s.len() - 1]
    } else {
        s
    };
    let lines: Vec<&str> = source.split('\n').collect();
    // Below 6 lines there is nothing a 3x block repeat can be built from; above
    // the ceiling the quadratic-ish scan is not worth it (`shape` groups outputs
    // that large by line).
    if lines.len() < 6 || lines.len() > 100_000 {
        return s.to_string();
    }

    let mut result = String::with_capacity(s.len());
    let mut i = 0;
    while i < lines.len() {
        let mut collapsed = false;
        // Prefer the smallest repeating unit: a 2-line stanza repeated 6x should
        // report 6, not 3 repeats of a 4-line block.
        for width in 2..=MAX_REPEAT_BLOCK_LINES.min((lines.len() - i) / 2) {
            let block = &lines[i..i + width];
            // A block of identical lines is a run, not a stanza: leave it to
            // `group_repeated_lines`, which reports it as one line + a count
            // instead of an arbitrary N-line window.
            if block.iter().all(|l| *l == block[0]) {
                continue;
            }
            let mut reps = 1;
            while i + (reps + 1) * width <= lines.len()
                && &lines[i + reps * width..i + (reps + 1) * width] == block
            {
                reps += 1;
            }
            if reps >= 3 {
                for line in block {
                    result.push_str(line);
                    result.push('\n');
                }
                result.push_str(&format!(
                    "[block of {} lines repeated {}x]\n",
                    width,
                    reps - 1
                ));
                i += reps * width;
                collapsed = true;
                break;
            }
        }
        if !collapsed {
            result.push_str(lines[i]);
            result.push('\n');
            i += 1;
        }
    }
    if !trailing_newline && result.ends_with('\n') {
        result.pop();
    }
    result
}

/// Drop progress bars and runs of routine step lines (`Downloading …`).
fn collapse_progress(s: &str) -> String {
    let trailing_newline = s.ends_with('\n');
    let lines: Vec<&str> = s.lines().collect();
    const STEPS: &[&str] = &[
        "Downloading ",
        "Download ",
        "Extracting ",
        "Installing ",
        "Fetching ",
        "Resolving ",
        "Compiling ",
        "Unpacking ",
    ];
    let mut result: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        // A bar is glyphs with no words. A banner such as
        // `=========== 1 failed, 3 passed ===========` has words and is kept.
        let is_bar = !line.chars().any(char::is_alphabetic)
            && line
                .chars()
                .filter(|c| matches!(c, '=' | '>' | '#' | '\u{2588}' | '\u{2591}' | '\u{2593}'))
                .count()
                > 15;
        if is_bar {
            i += 1;
            continue;
        }
        if let Some(step) = STEPS.iter().find(|p| line.starts_with(**p)) {
            let run = lines[i..]
                .iter()
                .take_while(|l| l.starts_with(step) && !crate::filters::is_failure_line(l))
                .count();
            if run >= 3 {
                result.push(format!("{line} (+{} similar)", run - 1));
                i += run;
                continue;
            }
        }
        result.push(line.to_string());
        i += 1;
    }
    let mut out = result.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Compact pretty-printed JSON (pure JSON or NDJSON) into single-line form.
/// Returns the original string unchanged if not JSON or if already compact.
fn compact_json(s: &str) -> String {
    let trimmed = s.trim();

    // Case 0: too short to be meaningful JSON
    if trimmed.len() < 2 {
        return s.to_string();
    }

    // Case 1: entire output is a JSON object or array
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
    {
        let compact = strip_json_whitespace(trimmed);
        if compact.len() < trimmed.len() {
            return if s.ends_with('\n') {
                compact + "\n"
            } else {
                compact
            };
        }
    }

    // Case 2: NDJSON — every non-empty line is a JSON object or array
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() > 1
        && lines.iter().all(|l| {
            let t = l.trim();
            t.is_empty()
                || (t.starts_with('{') && serde_json::from_str::<serde_json::Value>(t).is_ok())
                || (t.starts_with('[') && serde_json::from_str::<serde_json::Value>(t).is_ok())
        })
    {
        let compacted: String = lines
            .iter()
            .filter_map(|l| {
                let t = l.trim();
                if t.is_empty() {
                    return None;
                }
                Some(strip_json_whitespace(t))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let result = if s.ends_with('\n') {
            compacted + "\n"
        } else {
            compacted
        };
        if result.len() < s.len() {
            return result;
        }
    }

    s.to_string()
}

/// Drop insignificant whitespace from *already-validated* JSON text, preserving
/// the bytes that matter. Re-serializing through `serde_json::Value` would be
/// lossy: integers past `u64` degrade to floats in scientific notation,
/// duplicate keys collapse, and key order is rewritten.
fn strip_json_whitespace(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut in_string = false;
    let mut escaped = false;
    for c in json.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            c if c.is_ascii_whitespace() => {}
            _ => out.push(c),
        }
    }
    out
}

fn compress_command_streams(
    command_str: &str,
    stdout_raw: &str,
    stderr_raw: &str,
    success: bool,
    reading: Reading,
) -> (Shaped, Shaped) {
    let silent = stdout_raw.trim().is_empty() && stderr_raw.trim().is_empty() && success;
    let stream = |raw: &str, is_stderr: bool| {
        if raw.trim().is_empty() && !(silent && !is_stderr) {
            return Shaped {
                text: String::new(),
                kind: Kind::Whole,
                omitted: false,
            };
        }
        let mut done = compress_stream(command_str, raw, is_stderr, Some(success), reading);
        done.text = keep_final_newline(raw, done.text);
        done
    };
    let stdout = stream(stdout_raw, false);
    // A stream of nothing but named noise is shown when it is all there is, in
    // case a rule was wrong. Beside the real output it says nothing.
    if !stdout.text.trim().is_empty()
        && crate::filters::is_only_known_noise(command_str, stderr_raw)
    {
        let nothing = Shaped {
            text: String::new(),
            kind: Kind::Whole,
            omitted: true,
        };
        return (stdout, nothing);
    }
    (stdout, stream(stderr_raw, true))
}

/// Filters rejoin lines without a trailing terminator. When the agent's
/// harness merges both streams, a missing one glues this stream's last line
/// onto the other's first (`[... omitted ...]test result: FAILED`).
fn keep_final_newline(raw: &str, mut out: String) -> String {
    if !out.is_empty() && raw.ends_with('\n') && !out.ends_with('\n') {
        out.push_str(if raw.ends_with("\r\n") { "\r\n" } else { "\n" });
    }
    out
}

/// Remove ANSI/VT100 escape sequences (CSI, OSC, and single-char sequences).
pub(crate) fn strip_ansi(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut result: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            result.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'[' => {
                i += 1;
                // CSI: skip until final byte (0x40–0x7E)
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    if (0x40..=0x7E).contains(&b) {
                        break;
                    }
                }
            }
            b']' => {
                i += 1;
                // OSC: skip until BEL or ST (ESC \)
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            // single-char sequence: ESC + one ASCII byte. A newline or CR is not
            // part of the sequence: it is left for the output as it was.
            b if b.is_ascii() && b != b'\n' && b != b'\r' => {
                i += 1;
            }
            _ => {
                // ESC followed by a non-ASCII byte is not an escape sequence.
                // Consuming it would split a multi-byte character and make the
                // whole result invalid UTF-8 — which used to blank the entire
                // output via `unwrap_or_default()`. Drop the stray ESC only.
            }
        }
    }
    // ANSI sequences are pure ASCII; remaining bytes are still valid UTF-8.
    // Fall back to lossy rather than an empty string: losing one character is
    // recoverable, losing the whole command output is not.
    match String::from_utf8(result) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// Remove emoji characters by unicode code-point range.
fn remove_emojis(s: &str) -> String {
    s.chars().filter(|&c| !is_emoji_char(c)).collect()
}

fn is_emoji_char(c: char) -> bool {
    matches!(c,
        '\u{1F000}'..='\u{1FFFF}' // Emoticons, misc symbols and pictographs, transport, etc.
        | '\u{2600}'..='\u{26FF}' // Misc symbols (☀☁⚡ etc.)
        | '\u{2700}'..='\u{27BF}' // Dingbats (✈✉✔ etc.)
        | '\u{FE00}'..='\u{FE0F}' // Variation selectors (emoji presentation)
        | '\u{200D}'              // Zero-width joiner (emoji combiner)
        | '\u{20E3}'              // Combining enclosing keycap
    )
}

/// Collapse 3+ consecutive newlines down to 2 (one blank line between paragraphs).
fn collapse_blank_lines(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut newline_run = 0usize;
    for c in s.chars() {
        if c == '\n' {
            newline_run += 1;
            if newline_run <= 2 {
                result.push('\n');
            }
        } else {
            newline_run = 0;
            result.push(c);
        }
    }
    result
}

/// Group consecutive identical lines that appear 3+ times into one line + annotation.
/// Lines appearing 1–2 times in a row are left unchanged.
fn group_repeated_lines(s: &str) -> String {
    let trailing_newline = s.ends_with('\n');
    let source = if trailing_newline {
        &s[..s.len() - 1]
    } else {
        s
    };
    let lines: Vec<&str> = source.split('\n').collect();
    let mut result = String::with_capacity(s.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];

        let mut end = i + 1;
        while end < lines.len() && lines[end] == line {
            end += 1;
        }
        let count = end - i;
        if count >= 3 {
            result.push_str(line);
            result.push('\n');
            result.push_str(&format!("[repeated {}x]\n", count - 1));
            i = end;
            continue;
        }

        result.push_str(line);
        result.push('\n');
        i += 1;
    }
    if !trailing_newline && result.ends_with('\n') {
        result.pop();
    }
    result
}

fn find_repo_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::store::find_project_root(&cwd)
}

pub fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// Extract plain text from a PostToolUse tool_response value.
/// Handles: plain string, {"output": "..."}, and content-array format.
fn extract_response_text(response: &serde_json::Value) -> Option<String> {
    if let Some(s) = response.as_str() {
        return Some(s.to_string());
    }
    if let Some(s) = response["output"].as_str() {
        return Some(s.to_string());
    }
    // Claude Code Bash tool_response: { stdout, stderr, interrupted, ... }.
    let stdout = response["stdout"].as_str().unwrap_or("");
    let stderr = response["stderr"].as_str().unwrap_or("");
    if !stdout.is_empty() || !stderr.is_empty() {
        let mut combined = stdout.to_string();
        if !stderr.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(stderr);
        }
        return Some(combined);
    }
    if let Some(arr) = response["content"].as_array() {
        let text: String = arr
            .iter()
            .filter_map(|item| {
                if item["type"].as_str() == Some("text") {
                    item["text"].as_str().map(str::to_string)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// Output dialect for a PostToolUse hook, selected by which agent invoked it.
#[derive(Debug, PartialEq)]
enum PostDialect {
    /// Claude Code / Codex: emit `hookSpecificOutput.updatedToolOutput` JSON
    /// (honored on v2.1.121+, ignored on older installs).
    ClaudeJson,
    /// GitHub Copilot CLI: print `{"modifiedResult":{...}}` JSON on stdout, exit 0.
    CopilotJson,
}

/// A PostToolUse payload normalized across Claude Code and Copilot CLI formats.
struct PostHookInput {
    tool_name: String,
    command: String,
    text: String,
    dialect: PostDialect,
}

/// Decode Copilot's `toolArgs`, which may arrive as a JSON-encoded string or an object.
fn decode_tool_args(v: &serde_json::Value) -> serde_json::Value {
    match v.as_str() {
        Some(raw) => serde_json::from_str(raw).unwrap_or(serde_json::Value::Null),
        None => v.clone(),
    }
}

/// Map an agent's shell/list tool name onto tokenix's internal POST_HOOK_TOOLS name.
/// Copilot uses `bash`/`powershell`; Claude Code already uses `Bash`/`ListDirectory`.
fn normalize_post_tool(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "bash"
        | "powershell"
        | "shell"
        | "run_shell_command"
        | "default_api:run_shell_command"
        | "run_command"
        | "default_api:run_command"
        | "get_terminal_output"
        | "default_api:get_terminal_output" => "Bash".to_string(),
        "listdirectory" | "default_api:list_directory" => "ListDirectory".to_string(),
        _ => name.to_string(),
    }
}

/// Extract the LLM-facing text from a Copilot `toolResult` (object or string,
/// camelCase `textResultForLlm` or VS Code snake_case `text_result_for_llm`).
fn extract_copilot_result(tr: &serde_json::Value) -> Option<String> {
    if let Some(s) = tr.as_str() {
        return Some(s.to_string());
    }
    tr["textResultForLlm"]
        .as_str()
        .or_else(|| tr["text_result_for_llm"].as_str())
        .map(str::to_string)
}

/// Normalize a PostToolUse payload. Copilot CLI sends camelCase `toolName`/`toolResult`;
/// Claude Code sends snake_case `tool_name`/`tool_response`.
fn parse_post_input(v: &serde_json::Value) -> Option<PostHookInput> {
    // GitHub Copilot CLI: camelCase toolName + toolResult + (maybe string-encoded) toolArgs.
    if let Some(raw_name) = v["toolName"].as_str() {
        let args = decode_tool_args(&v["toolArgs"]);
        let command = args["command"]
            .as_str()
            .or_else(|| args["CommandLine"].as_str())
            .or_else(|| args["commandLine"].as_str())
            .or_else(|| args["command_line"].as_str())
            .unwrap_or("")
            .to_string();
        return Some(PostHookInput {
            tool_name: normalize_post_tool(raw_name),
            command,
            text: extract_copilot_result(&v["toolResult"])?,
            dialect: PostDialect::CopilotJson,
        });
    }

    // Claude Code / Codex: snake_case tool_name + tool_response.
    let raw_name = v["tool_name"].as_str()?;
    let command = v["tool_input"]["command"]
        .as_str()
        .or_else(|| v["tool_input"]["CommandLine"].as_str())
        .or_else(|| v["tool_input"]["commandLine"].as_str())
        .or_else(|| v["tool_input"]["command_line"].as_str())
        .unwrap_or("")
        .to_string();
    Some(PostHookInput {
        tool_name: normalize_post_tool(raw_name),
        command,
        text: extract_response_text(&v["tool_response"])?,
        dialect: PostDialect::ClaudeJson,
    })
}

pub fn run_hook_post() -> Result<()> {
    let raw_stdin = std::io::read_to_string(std::io::stdin()).unwrap_or_default();
    let clean = raw_stdin.trim_start_matches('\u{feff}').trim();

    let v: serde_json::Value = match serde_json::from_str(clean) {
        Ok(v) => v,
        Err(_) => std::process::exit(0),
    };

    let input = match parse_post_input(&v) {
        Some(i) if !i.text.is_empty() => i,
        _ => std::process::exit(0),
    };

    let is_shell = POST_HOOK_TOOLS.contains(&input.tool_name.as_str());
    let compressed = if input.tool_name == "Bash" {
        with_way_back(
            compress_stream(&input.command, &input.text, false, None, None),
            &input.text,
            || crate::recall::stash(&input.text),
        )
    } else if is_shell {
        with_way_back(compress_output(&input.text), &input.text, || {
            crate::recall::stash(&input.text)
        })
    } else if input.dialect == PostDialect::ClaudeJson {
        // Non-shell, Claude/Codex dialect: no command-oriented compression
        // heuristics apply, so the result stands as it is.
        std::process::exit(0);
    } else {
        // Non-shell, Copilot dialect: redact embedded base64 blobs — the
        // dominant token waste in agent histories.
        redact_base64_blobs(&input.text)
    };

    if compressed == input.text {
        std::process::exit(0);
    }

    let repo_root = find_repo_root();
    let original_tokens = count_tokens(&input.text) as i64;
    let actual_tokens = count_tokens(&compressed) as i64;

    let _ = log_hook_event(
        &repo_root,
        &HookEvent {
            ts: now_ts(),
            tool: input.tool_name.clone(),
            action: "intercepted".to_string(),
            phase: "post".to_string(),
            reason: "size-compressed".to_string(),
            saved_tokens: (original_tokens - actual_tokens).max(0),
            actual_tokens,
            original_estimate: original_tokens,
            input_preview: clean.chars().take(200).collect(),
            command: input.command.clone(),
        },
    );

    match input.dialect {
        PostDialect::ClaudeJson => {
            // As of Claude Code v2.1.121+, updatedToolOutput is honored for
            // all tools. Fail open on older installs: the field is simply
            // ignored and the original tool result stands — never a
            // blocking error, never malformed stdout.
            let out = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "updatedToolOutput": compressed,
                }
            });
            println!("{}", serde_json::to_string(&out).unwrap_or_default());
        }
        PostDialect::CopilotJson => {
            let out = serde_json::json!({
                "modifiedResult": {
                    "resultType": "success",
                    "textResultForLlm": compressed,
                }
            });
            println!("{}", serde_json::to_string(&out).unwrap_or_default());
        }
    }
    std::process::exit(0);
}

/// Pick the PowerShell binary: prefer PowerShell 7+ (`pwsh`, UTF-8 native) and
/// fall back to Windows PowerShell 5.1 (`powershell`) when pwsh is absent.
fn powershell_program() -> &'static str {
    static PROGRAM: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(|| {
        let probe = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command", "$null"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if probe.is_ok() {
            "pwsh"
        } else {
            "powershell"
        }
    })
}

/// Below this, the recovery hint costs more than the content it points at.
const RECOVERY_HINT_MIN_DROPPED_BYTES: usize = 500;
const SLICE_HINT_MIN_DROPPED_BYTES: usize = 8_000;

/// Add the command that returns what is not shown. `stash` runs only when there
/// is something worth going back for, and returns the key.
pub(crate) fn with_way_back(
    done: Shaped,
    raw: &str,
    stash: impl FnOnce() -> Option<String>,
) -> String {
    let dropped = raw.len().saturating_sub(done.text.len());
    if !done.omitted && dropped < RECOVERY_HINT_MIN_DROPPED_BYTES {
        return done.text;
    }
    let mut text = done.text;
    if let Some(key) = stash() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        // Worth its tokens only where the full output would be too much.
        let slice = if dropped >= SLICE_HINT_MIN_DROPPED_BYTES {
            " (--lines N-M, --grep PAT)"
        } else {
            ""
        };
        text.push_str(&format!(
            "[tokenix: {dropped} bytes not shown: tokenix retrieve {key}{slice}]\n"
        ));
    }
    text
}

/// Build the child `Command` for `tokenix run`, shared by the compressed and
/// raw execution paths so the two can never drift on how the command is
/// actually invoked.
fn build_shell_command(
    command_str: &str,
    shell: &str,
    cwd: Option<&Path>,
) -> std::process::Command {
    let is_powershell = matches!(shell, "pwsh" | "powershell");
    let mut cmd = if is_powershell {
        // Force UTF-8 so captured bytes decode cleanly (Windows PowerShell 5.1
        // otherwise emits UTF-16/codepage output that from_utf8_lossy mangles).
        let wrapped =
            format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {command_str}");
        let mut c = std::process::Command::new(powershell_program());
        c.args(["-NoProfile", "-NonInteractive", "-Command", &wrapped]);
        c
    } else if cfg!(windows) {
        match shell::git_bash() {
            Some(bash) => {
                let mut c = std::process::Command::new(bash);
                c.args(["-c", command_str]);
                c
            }
            None => {
                let mut c = std::process::Command::new("cmd");
                c.args(["/C", command_str]);
                c
            }
        }
    } else {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", command_str]);
        c
    };

    // `tokenix run --path <dir>` must actually run there.
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd
}

/// Run the command and print its stdout/stderr byte-for-byte, with no
/// compression, dedup, or recall stash — `tokenix run --raw` / `TOKENIX_RAW=1`.
///
/// Exists because auto-detecting "this output feeds a script, not an LLM" is
/// not a safe deterministic signal here: the agent harness that is the normal
/// caller of `tokenix run` also captures stdout through a pipe, so a piped
/// script and a harness invocation are indistinguishable by `isatty` alone.
/// An explicit opt-out is the only form of this guard that cannot misfire.
pub fn run_command_raw(command_str: &str, shell: &str, cwd: Option<&Path>) -> Result<i32> {
    let mut cmd = build_shell_command(command_str, shell, cwd);
    // Inherit rather than capture: streams the child's bytes straight through
    // untouched (encoding included), and avoids buffering output this path
    // never needs to look at.
    cmd.stdout(std::process::Stdio::inherit());
    cmd.stderr(std::process::Stdio::inherit());
    let status = cmd.status()?;
    Ok(exit_code_of(status))
}

fn holdout_rate_from_str(raw: &str) -> f64 {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("no") {
        return 0.0;
    }
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes") {
        return 1.0;
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() => v.clamp(0.0, 1.0),
        _ => 0.0,
    }
}

fn should_holdout_with(rate: f64, seed: u64, subject: &str) -> bool {
    if rate <= 0.0 {
        return false;
    }
    if rate >= 1.0 {
        return true;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ seed;
    for b in subject.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    let threshold = (rate * 10_000.0).round() as u64;
    (hash % 10_000) < threshold
}

/// Optional randomized holdout sampling (`TOKENIX_HOLDOUT=0.1` skips
/// compression for 10% of invocations) so paired A/B evaluations can measure
/// deltas against an uncompressed control group.
pub(crate) fn should_holdout(subject: &str) -> bool {
    let Ok(raw) = std::env::var("TOKENIX_HOLDOUT") else {
        return false;
    };
    let rate = holdout_rate_from_str(&raw);
    if rate <= 0.0 {
        return false;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seed = nanos ^ ((std::process::id() as u64) << 16);
    should_holdout_with(rate, seed, subject)
}

pub fn run_command_and_compress(
    command_str: &str,
    shell: &str,
    cwd: Option<&Path>,
    goal: Option<&str>,
) -> Result<i32> {
    let is_powershell = matches!(shell, "pwsh" | "powershell");
    let holdout = should_holdout(command_str);
    // The control group of an A/B run gets the command exactly as written.
    let short = (!holdout)
        .then(|| crate::filters::shorten(command_str))
        .flatten();
    let to_run = short.as_ref().map_or(command_str, |s| s.command.as_str());
    let mut output = build_shell_command(to_run, shell, cwd).output()?;
    if let Some(short) = &short {
        if !output.status.success()
            && short.refused(
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
            )
        {
            output = build_shell_command(command_str, shell, cwd).output()?;
        }
    }

    if holdout {
        use std::io::Write;
        let _ = std::io::stdout().write_all(&output.stdout);
        let _ = std::io::stderr().write_all(&output.stderr);
        let stdout_raw = String::from_utf8_lossy(&output.stdout);
        let stderr_raw = String::from_utf8_lossy(&output.stderr);
        let raw_tokens = (count_tokens(&stdout_raw) + count_tokens(&stderr_raw)) as i64;
        let repo_root = find_repo_root();
        let _ = log_hook_event(
            &repo_root,
            &HookEvent {
                ts: now_ts(),
                tool: if is_powershell { "PowerShell" } else { "Bash" }.to_string(),
                action: "holdout".to_string(),
                phase: "ToolOutputCompressed".to_string(),
                reason: "TOKENIX_HOLDOUT".to_string(),
                saved_tokens: 0,
                actual_tokens: raw_tokens,
                original_estimate: raw_tokens,
                input_preview: command_str.chars().take(200).collect(),
                command: command_str.to_string(),
            },
        );
        return Ok(exit_code_of(output.status));
    }

    let stdout_raw = String::from_utf8_lossy(&output.stdout);
    let stderr_raw = String::from_utf8_lossy(&output.stderr);

    let success = output.status.success();
    let reader = crate::reader::configured();
    let (stdout_done, stderr_done) = compress_command_streams(
        command_str,
        &stdout_raw,
        &stderr_raw,
        success,
        reader.as_ref().map(|r| (r, goal)),
    );
    // A failing command is the one that dumps its environment or echoes an auth
    // header, so what is kept of it has credentials masked, line by line.
    let masked = |raw: &str| crate::recall::stash(&crate::redact::redact_credentials(raw));
    let mut stderr_compressed = with_way_back(stderr_done, &stderr_raw, || masked(&stderr_raw));

    let repo_root = find_repo_root();
    // Dedup and recall are scoped per project: the index is machine-wide, and a
    // pointer to "the identical output you already have" is only true within the
    // checkout that produced it.
    let project = repo_root.to_string_lossy().to_string();

    // Cross-call dedup: agents re-run `git status`/`cargo check`/`kubectl get`
    // and pay full price for byte-identical output every time. Only on success
    // — a repeated failure still needs its error text in front of the model.
    let mut deduped_against: Option<String> = None;
    let mut stdout_compressed = String::new();
    if success {
        let stdout_tokens = count_tokens(&stdout_done.text);
        if let Some(hit) = crate::recall::find_identical(
            &project,
            command_str,
            &stdout_done.text,
            &stdout_raw,
            stdout_tokens,
            now_ts(),
        ) {
            let marker = crate::recall::dedup_marker(&hit, now_ts());
            // Never trade a short output for a longer marker.
            if marker.len() < stdout_done.text.len() {
                deduped_against = Some(hit.key.clone());
                stdout_compressed = format!("{marker}\n");
            }
        }
        if deduped_against.is_none() {
            let key = (stdout_tokens >= 1)
                .then(|| {
                    crate::recall::remember(
                        &project,
                        command_str,
                        &stdout_done.text,
                        &stdout_raw,
                        stdout_tokens,
                        now_ts(),
                    )
                })
                .flatten();
            stdout_compressed = with_way_back(stdout_done, &stdout_raw, || key);
        }
    } else {
        stdout_compressed = with_way_back(stdout_done, &stdout_raw, || masked(&stdout_raw));
    }

    // Failure-loop note: the same command failing the same way again. Additive
    // only — the failure text above is already complete — and a success ends
    // the streak. See `loopguard` for why this may ignore timings while the
    // dedup above must stay byte-exact.
    let exit_code = exit_code_of(output.status);
    let mut loop_noted = false;
    if output.status.success() {
        crate::loopguard::on_success(&project, command_str);
    } else if let Some(note) = crate::loopguard::on_failure(
        &project,
        command_str,
        &stdout_raw,
        &stderr_raw,
        exit_code,
        now_ts(),
    ) {
        if !stderr_compressed.is_empty() && !stderr_compressed.ends_with('\n') {
            stderr_compressed.push('\n');
        }
        stderr_compressed.push_str(&note);
        stderr_compressed.push('\n');
        loop_noted = true;
    }

    // Print to standard streams
    print!("{}", stdout_compressed);
    eprint!("{}", stderr_compressed);

    // Write log event of the actual execution savings
    // Capture raw output if a `tokenix filter record` session is active.
    crate::recordings::capture(&repo_root, command_str, &stdout_raw, &stderr_raw);
    let original_tokens = (count_tokens(&stdout_raw) + count_tokens(&stderr_raw)) as i64;
    let actual_tokens =
        (count_tokens(&stdout_compressed) + count_tokens(&stderr_compressed)) as i64;
    let saved = (original_tokens - actual_tokens).max(0);

    // Log every measured run, including the ones that saved nothing.
    //
    // Skipping `saved == 0` made `gain`'s denominator the set of commands where
    // compression already worked, so `pct_saved` answered "how much do we save
    // when we save" — a number that cannot go down and is not the savings rate
    // anyone reads it as. A run that went through `tokenix run` and came back
    // the same size is a real measurement and belongs in the sample.
    let (action, reason) = if saved > 0 {
        ("intercepted", "compressed command output")
    } else {
        ("pass", "no reduction available")
    };
    // The note rides on this run's own event rather than a second one, so
    // `gain`'s call counts and re-request detection see one run, not two.
    let reason = if loop_noted {
        format!("{reason}; loop note")
    } else {
        reason.to_string()
    };
    let _ = log_hook_event(
        &repo_root,
        &HookEvent {
            ts: now_ts(),
            tool: if is_powershell { "PowerShell" } else { "Bash" }.to_string(),
            action: action.to_string(),
            phase: "ToolOutputCompressed".to_string(),
            reason,
            saved_tokens: saved,
            actual_tokens,
            original_estimate: original_tokens,
            input_preview: command_str.chars().take(200).collect(),
            command: command_str.to_string(),
        },
    );

    Ok(exit_code)
}

/// Exit status to report for a finished child. A child killed by a signal has
/// no `code()`; it must not turn into success (`0`). On Unix the shell
/// convention `128 + signal` is used.
fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn streams(command: &str, stdout: &str, stderr: &str, success: bool) -> (String, String) {
        let (out, err) = compress_command_streams(command, stdout, stderr, success, None);
        (out.text, err.text)
    }

    #[cfg(unix)]
    #[test]
    fn signal_killed_child_is_not_reported_as_success() {
        let status = std::process::Command::new("sh")
            .args(["-c", "kill -9 $$"])
            .status()
            .unwrap();
        assert_ne!(exit_code_of(status), 0);
    }

    #[test]
    fn long_lowercase_path_is_not_base64() {
        let path = "/".to_string() + &"usr/local/share/docs/".repeat(30);
        assert!(!looks_like_base64(path.as_bytes()));
        assert!(looks_like_base64(
            b"Zm9vYmFyQUJDREVGZ2hpamtsbW5vcHFy/dGV4dA"
        ));
    }

    #[test]
    fn run_command_raw_preserves_exit_code() {
        // stdout/stderr content is inherited straight to the process' own
        // streams (asserting the bytes would mean capturing the whole test
        // binary's output); the exit code is the one signal this path can
        // check without that. Manually verified byte-exactness against
        // `tokenix run --raw` in homologation.
        let code = run_command_raw("exit 7", "auto", None).unwrap();
        assert_eq!(code, 7);
    }

    #[test]
    fn compact_json_is_lossless() {
        // Regression: round-tripping through serde_json::Value turned integers
        // past u64 into scientific notation, collapsed duplicate keys, and
        // alphabetized the object.
        let big = r#"{ "id" : 123456789012345678901234567890 , "b" : 1 , "a" : 2 }"#;
        let out = compact_json(big);
        assert!(out.contains("123456789012345678901234567890"), "{out}");
        assert!(out.starts_with(r#"{"id":"#), "key order changed: {out}");
        // Whitespace inside strings is preserved.
        assert_eq!(compact_json(r#"{ "k" : "a  b" }"#), r#"{"k":"a  b"}"#);
    }

    #[test]
    fn retrieve_command_output_is_never_compressed() {
        // Regression: `tokenix retrieve <key>` is the escape hatch offered by
        // the compression marker itself. The hook ran this command's output
        // back through `compress_bash_output` like any other, so a large
        // retrieve result got capped again and printed a NEW marker pointing
        // at the SAME key — the recovery path recovered nothing.
        let mut fake_compiler_error = String::new();
        for i in 0..2000 {
            fake_compiler_error.push_str(&format!(
                "error[E{i:04}]: mismatched types in synthetic_module::fn_{i}\n"
            ));
        }
        let out = compress_bash_output("tokenix retrieve d8d79eefbf973679", &fake_compiler_error);
        assert_eq!(
            out, fake_compiler_error,
            "retrieve output must pass through untouched"
        );
    }

    #[test]
    fn standard_error_with_only_named_noise_is_dropped_beside_real_output() {
        let noise = "ChkTeX v1.7.8 - Copyright 1995-96 Jens T. Berger Thielemann.\n";
        let run = |out: &str, err: &str| {
            let (o, e) = compress_command_streams("chktex a.tex", out, err, false, None);
            (o.text, e.text)
        };
        let found = "Warning 1 in a.tex line 3: Command terminated with space.\n";
        assert_eq!(run(found, noise), (found.to_string(), String::new()));
        // Alone, it is the only thing the agent would get to read.
        assert!(run("", noise).1.contains("ChkTeX"));
        // One line that no rule names keeps its place.
        let mixed = format!("{noise}chktex: ERROR -- cannot open b.tex\n");
        assert!(run(found, &mixed).1.contains("cannot open b.tex"));
    }

    #[test]
    fn strip_ansi_keeps_the_newline_after_a_lone_esc() {
        assert_eq!(strip_ansi("foo\x1b\nbar"), "foo\nbar");
        assert_eq!(strip_ansi("a\x1b[31mred\x1b[0m\nb"), "ared\nb");
    }

    #[test]
    fn strip_ansi_does_not_blank_output_on_esc_before_multibyte() {
        // Regression: ESC + a UTF-8 lead byte consumed half a character, so
        // `from_utf8` failed and `unwrap_or_default()` wiped the whole output.
        let raw = String::from_utf8(vec![b'o', b'k', 0x1b, 0xC3, 0xA9, b'!']).unwrap();
        let out = strip_ansi(&raw);
        assert!(out.starts_with("ok"), "output was blanked: {out:?}");
        assert!(out.ends_with('!'), "tail lost: {out:?}");
    }

    #[test]
    fn kebab_identifier_chain_is_not_redacted_as_base64() {
        // Regression: `-` counted as proof of base64, so the scan returned true
        // on the first hyphen of a lowercase slug chain.
        let run = "build-step-one-build-step-two-build-step-three".repeat(20);
        assert!(!looks_like_base64(run.as_bytes()));
        // A real base64url payload is mixed-case and still detected.
        let b64 = "aGVsbG9Xb3JsZFRoaXNJc0Jhc2U2NA".repeat(20);
        assert!(looks_like_base64(b64.as_bytes()));
    }

    #[test]
    fn strips_data_uri_image_blob() {
        let blob = "Zm9vQmFyBaz1".repeat(200); // 2400 mixed-case base64 chars
        let n = blob.len();
        let raw = format!("here is the image data:image/png;base64,{blob} end");
        let out = compress_output(&raw).text;
        assert!(out.contains("data:image/png;base64,"), "prefix kept: {out}");
        assert!(
            out.contains(&format!("[base64 blob omitted: {n} chars]")),
            "redacted: {out}"
        );
        assert!(!out.contains(&blob), "raw blob must be gone");
        assert!(out.starts_with("here is the image"));
        assert!(out.trim_end().ends_with("end"));
    }

    #[test]
    fn strips_bare_base64_blob() {
        // A tar/binary dump with no data: prefix (the `unknown-large` audit shape).
        let blob = "iVBORw0KGgoAAAANSUhEUg".repeat(60); // > 512 base64 chars, PNG magic
        let out = strip_base64_blobs(&blob);
        assert_eq!(
            out,
            format!("[png image base64 omitted: {} chars]", blob.len())
        );
    }

    #[test]
    fn strips_line_wrapped_base64_block() {
        // 10 wrapped lines of 64 base64 chars — the MIME/`base64 file` shape the
        // contiguous scanner misses (each line < BASE64_MIN).
        let line = "Zm9v".repeat(16); // 64 mixed-case base64 chars per line
        let block = std::iter::repeat_n(line.as_str(), 10)
            .collect::<Vec<_>>()
            .join("\n");
        let raw = format!("preamble\n{block}\ntrailer\n");
        let out = strip_wrapped_base64(&raw);
        assert!(out.contains("omitted:"), "collapsed: {out}");
        assert!(out.contains("across 10 lines"), "line count: {out}");
        assert!(out.starts_with("preamble\n"));
        // A trailing all-alnum word must NOT be absorbed into the blob.
        assert!(out.ends_with("trailer\n"), "trailer kept: {out}");
        assert!(!out.contains(&line), "raw blob gone");
    }

    #[test]
    fn strips_pem_body_keeps_markers() {
        // 64-char lines (PEM wrap width) so each clears WRAP_MIN_LINE.
        let body = std::iter::repeat_n(
            "MIIDdummyBase64ContentLinePadded0123456789ABCDEFabcdefXYZ01234567",
            8,
        )
        .collect::<Vec<_>>()
        .join("\n");
        let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        let out = strip_wrapped_base64(&pem);
        assert!(
            out.contains("-----BEGIN CERTIFICATE-----"),
            "begin kept: {out}"
        );
        assert!(out.contains("-----END CERTIFICATE-----"), "end kept: {out}");
        assert!(out.contains("omitted:"), "body collapsed: {out}");
    }

    #[test]
    fn wrapped_stripper_spares_short_or_prose_blocks() {
        // 4 long mixed-case base64 lines (>512 chars total, past the length gate)
        // but below WRAP_MIN_LINES → untouched (exercises the line-count gate).
        let short = format!("{a}\n{a}\n{a}\n{a}", a = "Zm9v".repeat(35));
        assert_eq!(strip_wrapped_base64(&short), short);
        // Consecutive prose lines with spaces are not base64 lines.
        let prose = "the quick brown fox jumped\n".repeat(30);
        assert_eq!(strip_wrapped_base64(&prose), prose);
    }

    #[test]
    fn base64_blob_kind_labels_by_magic() {
        let jpeg = format!("/9j/{}", "A".repeat(600));
        assert!(strip_base64_blobs(&jpeg).contains("[jpeg image base64 omitted:"));
        let gif = format!("R0lGOD{}", "A".repeat(600));
        assert!(strip_base64_blobs(&gif).contains("[gif image base64 omitted:"));
        let opaque = "Zm9v".repeat(150); // 600 mixed-case chars, no magic prefix
        assert!(strip_base64_blobs(&opaque).contains("[base64 blob omitted:"));
    }

    #[test]
    fn base64_stripper_spares_hex_and_digit_runs() {
        // A long lowercase-hex run (concatenated checksums) is NOT base64 — sparing
        // it avoids silently eating a sha256 manifest or hex dump.
        let hex = "deadbeef0123456789abcdef".repeat(30); // 720 hex chars, single case
        assert_eq!(strip_base64_blobs(&hex), hex);
        // A long numeric id column is spared too.
        let digits = "1234567890".repeat(70); // 700 digits
        assert_eq!(strip_base64_blobs(&digits), digits);
    }

    #[test]
    fn wrapped_stripper_spares_hash_manifest() {
        // 8 lines of 64-char lowercase hex (a `.sha256` manifest) must not collapse.
        let line = "0123456789abcdef".repeat(4); // 64 hex chars
        let manifest = std::iter::repeat_n(line.as_str(), 8)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(strip_wrapped_base64(&manifest), manifest);
    }

    #[test]
    fn base64_stripper_spares_normal_text() {
        // Long minified-looking code stays intact: punctuation breaks the run.
        let code = "const x=(a,b)=>{return a+b;};".repeat(80);
        assert_eq!(strip_base64_blobs(&code), code);
        // A short token below threshold is untouched.
        let short = "AAAABBBBCCCCDDDD";
        assert_eq!(strip_base64_blobs(short), short);
        // UTF-8 around a blob survives.
        let mixed = format!("café ☕ {} über", "Zm9vYmFy".repeat(80));
        let out = strip_base64_blobs(&mixed);
        assert!(out.starts_with("café ☕ "));
        assert!(out.trim_end().ends_with("über"));
    }

    #[test]
    fn strips_ansi_colors() {
        assert_eq!(strip_ansi("\x1b[32mOK\x1b[0m"), "OK");
        assert_eq!(strip_ansi("\x1b[1;31mError\x1b[0m: bad"), "Error: bad");
    }

    // Golden/safety-net for the dominant savings path: `cargo build` is ~96% of
    // all tokens tokenix saves globally, and it flows through `compress_cargo`.
    // This pins the exact kept-vs-dropped behavior so any accidental change to the
    // cargo heuristic shows up as a failing snapshot instead of a silent regression.
    #[test]
    fn cargo_build_golden_keeps_signal_drops_noise() {
        let raw = "\
   Compiling libc v0.2.1
   Compiling serde v1.0.2
   Compiling tokenix v0.57.1
warning: function is never used: `foo`
error[E0425]: cannot find value `y`
    Finished `dev` profile [optimized] target(s) in 4.2s";
        let out = compress_bash_output("./build.sh", raw);

        // Exact snapshot: warning + error + Finished survive; every `Compiling` drops.
        assert_eq!(
            out,
            "warning: function is never used: `foo`\n\
             error[E0425]: cannot find value `y`\n\
             \x20   Finished `dev` profile [optimized] target(s) in 4.2s"
        );
        // Invariants (robust to formatting tweaks in the snapshot above).
        assert!(!out.contains("Compiling "), "build noise dropped");
        assert!(out.contains("error[E0425]"), "errors preserved");
        assert!(out.contains("Finished "), "summary preserved");
        assert!(out.len() < raw.len(), "net reduction");
        // Deterministic: same input → same output.
        assert_eq!(compress_bash_output("./build.sh", raw), out);
    }

    #[test]
    fn command_streams_do_not_turn_stderr_errors_into_success() {
        let (stdout, stderr) = streams(
            "cargo build",
            "",
            "error: could not find `Cargo.toml` in this directory\n",
            false,
        );

        assert_eq!(stdout, "");
        assert!(
            stderr.contains("could not find"),
            "stderr error must be preserved, got: {stderr:?}"
        );
        assert!(
            !stderr.contains("build succeeded"),
            "stderr must not emit success sentinel: {stderr:?}"
        );
    }

    #[test]
    fn cargo_warnings_on_stderr_reach_the_filter() {
        let warning = "warning: unused variable: `x`\n --> src/lib.rs:2:9\n  |\n2 |     let x = 5;\n  |         ^ help: if this is intentional, prefix it with an underscore: `_x`\n  |\n  = note: `#[warn(unused_variables)]` on by default\n\n";
        let stderr_raw = format!("   Compiling demo v0.1.0\n{warning}    Finished `dev` profile\n");
        let (_, stderr) = streams("cargo clippy", "", &stderr_raw, true);
        assert!(
            stderr.contains("warning: unused variable: `x`\n --> src/lib.rs:2:9"),
            "{stderr}"
        );
        assert!(
            !stderr.contains("let x = 5"),
            "rustc writes to stderr; the cargo filter must see it: {stderr}"
        );
        assert!(
            stderr.ends_with('\n'),
            "a merged stdout would glue onto the last line: {stderr:?}"
        );
    }

    #[test]
    fn silent_success_stays_empty() {
        // on_empty sentinels were removed: a silent successful command must not
        // fabricate a "succeeded" string — genuinely empty output stays empty.
        let (stdout, stderr) = streams("cargo build", "", "", true);
        assert_eq!(stdout, "");
        assert_eq!(stderr, "");
    }

    #[test]
    fn cargo_test_failure_detail_is_preserved() {
        // A failing `cargo test` must keep the WHOLE failure block — the reason a
        // test failed is free-form (custom panic message, pretty-assertion colour
        // diff, backtrace) and matches no fixed prefix. Compression should still
        // drop noise (Compiling lines, passing tests) but never the failure signal.
        let raw = "\
Compiling foo v0.1.0
running 2 tests
test tests::ok_one ... ok
test tests::adds ... FAILED

failures:

---- tests::adds stdout ----
thread 'tests::adds' panicked at src/lib.rs:10:9:
custom failure: widget count drifted by 1
Diff < left / right > :
<4
>5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

failures:
    tests::adds

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out";
        let out = compress_bash_output("./build.sh", raw);
        assert!(out.contains("panicked at"), "panic line must be preserved");
        // Free-form lines that no prefix matches — the stateful block capture keeps them.
        assert!(
            out.contains("custom failure: widget count drifted by 1"),
            "custom panic message must be preserved"
        );
        assert!(
            out.contains("Diff < left / right > :") && out.contains("<4") && out.contains(">5"),
            "pretty-assertion diff must be preserved"
        );
        assert!(
            out.contains("---- tests::adds stdout ----"),
            "failing test name marker must be preserved"
        );
        assert!(
            out.contains("test result: FAILED"),
            "summary must be preserved"
        );
        // Still compresses: the noisy Compiling line is dropped.
        assert!(!out.contains("Compiling foo"), "noise should be dropped");
    }

    #[test]
    fn strips_osc_sequences() {
        assert_eq!(strip_ansi("\x1b]0;title\x07text"), "text");
    }

    #[test]
    fn removes_emojis() {
        assert_eq!(remove_emojis("🚀 Build done"), " Build done");
        assert_eq!(remove_emojis("no emojis here"), "no emojis here");
    }

    #[test]
    fn collapses_blank_lines() {
        let input = "a\n\n\n\n\nb";
        let output = collapse_blank_lines(input);
        assert_eq!(output, "a\n\nb");
    }

    #[test]
    fn groups_repeated_lines() {
        let input = "line1\nline1\nline1\nline1\nline2\n";
        let output = group_repeated_lines(input);
        assert_eq!(output, "line1\n[repeated 3x]\nline2\n");
    }

    #[test]
    fn does_not_group_two_identical_lines() {
        let input = "a\na\nb\n";
        assert_eq!(group_repeated_lines(input), "a\na\nb\n");
    }

    #[test]
    fn groups_repeated_multiline_blocks() {
        // The monitoring-loop shape: an 3-line stanza re-emitted every poll.
        let stanza = "SetValueInvocationException:\n  Line | 3 | $RawUI.CursorPosition\n  Exception setting CursorPosition\n";
        let input = format!("{}header\n", stanza.repeat(5));
        let output = group_repeated_blocks(&input);
        assert!(
            output.contains("[block of 3 lines repeated 4x]"),
            "got: {output}"
        );
        assert_eq!(output.matches("SetValueInvocationException").count(), 1);
        assert!(output.ends_with("header\n"));
    }

    #[test]
    fn block_grouping_prefers_smallest_unit() {
        let input = "a\nb\na\nb\na\nb\na\nb\nz\n";
        let output = group_repeated_blocks(input);
        assert_eq!(output, "a\nb\n[block of 2 lines repeated 3x]\nz\n");
    }

    #[test]
    fn block_grouping_defers_identical_line_runs_to_line_grouping() {
        // "a" x6 must stay a line run, not become a 2-line "block".
        let input = "a\na\na\na\na\na\nz\n";
        assert_eq!(group_repeated_blocks(input), input);
        assert_eq!(group_repeated_lines(input), "a\n[repeated 5x]\nz\n");
    }

    #[test]
    fn block_grouping_leaves_two_repeats_alone() {
        let input = "a\nb\nc\na\nb\nc\nz\n";
        assert_eq!(group_repeated_blocks(input), input);
    }

    #[test]
    fn block_grouping_preserves_non_repeating_output() {
        let input = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        assert_eq!(group_repeated_blocks(input), input);
    }

    #[test]
    fn base64_stripper_spares_long_kebab_identifier_chains() {
        // Found by smoke-testing a real command: `-` is a base64url character,
        // so a long hyphen-joined slug list was redacted as a blob (data loss).
        let chain = (1..=80)
            .map(|i| format!("chunk{i}"))
            .collect::<Vec<_>>()
            .join("-");
        assert!(chain.len() > BASE64_MIN, "fixture must reach the run floor");
        let out = redact_base64_blobs(&format!("SMOKE-{chain}"));
        assert!(out.contains("chunk80"), "identifier chain was eaten: {out}");
        assert!(!out.contains("omitted"));

        // Snake_case chains are the same shape.
        let snake = (1..=80)
            .map(|i| format!("Step{i}"))
            .collect::<Vec<_>>()
            .join("_");
        assert!(redact_base64_blobs(&snake).contains("Step80"));
    }

    #[test]
    fn base64_stripper_still_redacts_base64url_payloads() {
        // A real base64url blob has few, long separator-free stretches — the
        // guard above must not give it a pass.
        let blob = format!(
            "{}-{}",
            "Zm9vQmFyBaz1".repeat(30),
            "QmFyRm9vYmF6".repeat(30)
        );
        let out = redact_base64_blobs(&blob);
        assert!(
            out.contains("omitted"),
            "real base64url must still be cut: {out}"
        );
    }

    #[test]
    fn compacts_pretty_json_object() {
        let input = "{\n  \"status\": \"ok\",\n  \"count\": 42\n}\n";
        let output = compact_json(input);
        // key order is not guaranteed; verify it compacted (shorter) and parses to same value
        assert!(output.len() < input.len(), "should be shorter");
        assert!(output.ends_with('\n'));
        let v_in: serde_json::Value = serde_json::from_str(input.trim()).unwrap();
        let v_out: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
        assert_eq!(v_in, v_out);
    }

    #[test]
    fn compacts_pretty_json_array() {
        let input = "[\n  1,\n  2,\n  3\n]";
        let output = compact_json(input);
        assert_eq!(output, "[1,2,3]");
    }

    #[test]
    fn passes_through_already_compact_json() {
        let input = "{\"a\":1}\n";
        assert_eq!(compact_json(input), input);
    }

    #[test]
    fn compacts_ndjson() {
        let input = "{ \"level\": \"info\", \"msg\": \"started\" }\n{ \"level\": \"error\", \"msg\": \"failed\" }\n";
        let output = compact_json(input);
        assert_eq!(
            output,
            "{\"level\":\"info\",\"msg\":\"started\"}\n{\"level\":\"error\",\"msg\":\"failed\"}\n"
        );
    }

    #[test]
    fn passes_through_plain_text() {
        let input = "On branch main\nnothing to commit\n";
        assert_eq!(compact_json(input), input);
    }

    #[test]
    fn compress_is_idempotent_on_clean_input() {
        let clean = "hello\nworld\n";
        assert_eq!(compress_output(clean).text, clean);
    }

    #[test]
    fn full_compression_pipeline() {
        let input = "\x1b[32m🚀 Starting\x1b[0m\n\n\n\nline\nline\nline\nline\ndone\n";
        let output = compress_output(input).text;
        assert!(output.contains("Starting"));
        assert!(!output.contains("\x1b["));
        assert!(!output.contains('🚀'));
        assert!(output.contains("[repeated"));
        assert!(!output.contains("\n\n\n"));
    }

    #[test]
    fn bash_short_output_passes_through() {
        let input = "hello\nworld\n";
        assert_eq!(compress_bash_output("", input), input);
    }

    #[test]
    fn bash_cargo_extracts_errors() {
        let mut input = String::new();
        for i in 0..60 {
            input.push_str(&format!("Compiling crate{} v0.1.0\n", i));
        }
        input.push_str("error[E0425]: cannot find value `foo`\n");
        input.push_str("  --> src/main.rs:3:5\n");
        input.push_str("   |\n");
        input.push_str("3  |     foo();\n");
        input.push_str("error: aborting due to 1 previous error\n");
        input.push_str("Finished dev in 1.23s\n");

        let out = compress_bash_output("", &input);
        assert!(out.contains("error[E0425]"), "should keep error: {}", out);
        assert!(out.contains("Finished"), "should keep summary: {}", out);
        assert!(
            !out.contains("Compiling crate0"),
            "should strip Compiling lines"
        );
    }

    #[test]
    fn script_output_that_only_sounds_like_cargo_is_kept() {
        let input = "Compiling assets for production\n\
                     Uploading bundle\n\
                     Finished upload in 12s\n\
                     Error: deployment failed: quota exceeded\n\
                     Rolled back to release 41\n";
        assert_eq!(
            compress_bash_output("./deploy.sh", input).trim_end(),
            input.trim_end()
        );
    }

    #[test]
    fn cargo_compressor_keeps_errors_of_other_programs() {
        let mut input = String::from(
            "   Compiling demo v0.1.0 (/work/demo)\n\
             \x20    Running unittests src/lib.rs (target/debug/deps/demo-1a2b)\n\
             warning: unused variable: `x`\n\
             \x20 --> src/lib.rs:3:9\n\
             \x20  |\n\
             3  |     let x = 1;\n\n\
             running 1 test\n\
             test a ... ok\n\n\
             test result: ok. 1 passed; 0 failed; 0 ignored\n",
        );
        for i in 0..40 {
            input.push_str(&format!("GET /orders/{i} -> 200\n"));
        }
        input.push_str("Error: orders endpoint returned 500\n");

        let out = compress_bash_output("./ci.sh", &input);
        assert!(out.contains("Error: orders endpoint returned 500"), "{out}");
        assert!(out.contains("GET /orders/0 -> 200"), "{out}");
        assert!(out.contains("GET /orders/39 -> 200"), "{out}");
    }

    #[test]
    fn bash_compound_command_keeps_later_chained_segments() {
        // Regression: `git log --oneline -3` chained with `&&` to two more
        // commands. `is_git_log_command(cmd)` only checks whether `cmd`
        // starts with "git log " — true here even though `cmd` is actually
        // `git log --oneline -3 && echo marker-A && echo marker-B`. Without
        // the compound guard, `compress_git_log` ran over the ENTIRE
        // concatenated stdout, kept only the 3 oneline-commit-shaped lines
        // it found, and silently dropped the echoed markers from the later
        // chained commands — with no `[tokenix: N bytes not shown]` marker,
        // since this is a content compressor, not the token-budget cap path.
        let cmd = "git log --oneline -3 && echo marker-A && echo marker-B";
        let input = "\
1a2b3c4 fix: something
5d6e7f8 chore: another
9a0b1c2 feat: third
marker-A
marker-B
";
        let out = compress_bash_output(cmd, input);
        assert!(
            out.contains("marker-A") && out.contains("marker-B"),
            "compound command must not silently drop later chained segments: {}",
            out
        );
    }

    #[test]
    fn bash_status_poll_collapses_repeated_states() {
        let input = "\
phase=Pending
phase=Pending
phase=Pending
phase=Running
phase=Running
=== LOGS ===
daily job failed validation
";
        let out = compress_bash_output(
            "for i in $(seq 1 40); do phase=$(kubectl get pod); echo phase=$phase; done",
            input,
        );
        assert!(out.contains("phase=Pending x3"), "output: {out}");
        assert!(out.contains("phase=Running x2"), "output: {out}");
        assert!(out.contains("daily job failed validation"), "output: {out}");
        assert!(
            !out.contains("phase=Pending\nphase=Pending"),
            "output: {out}"
        );
    }

    #[test]
    fn parses_claude_post_input() {
        let v = serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": "git status"},
            "tool_response": "On branch main\n"
        });
        let input = parse_post_input(&v).unwrap();
        assert_eq!(input.tool_name, "Bash");
        assert_eq!(input.command, "git status");
        assert_eq!(input.text, "On branch main\n");
        assert_eq!(input.dialect, PostDialect::ClaudeJson);
    }

    #[test]
    fn parses_claude_bash_stdout_stderr_shape() {
        // Real Claude Code Bash PostToolUse payload: tool_response is an object
        // with stdout/stderr, not `output`/`content`.
        let v = serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": "npm install"},
            "tool_response": {
                "stdout": "added 120 packages in 3s\n",
                "stderr": "npm warn deprecated foo\n",
                "interrupted": false,
                "isImage": false
            }
        });
        let input = parse_post_input(&v).unwrap();
        assert_eq!(input.tool_name, "Bash");
        assert_eq!(input.command, "npm install");
        assert!(input.text.contains("added 120 packages"));
        assert!(input.text.contains("npm warn deprecated foo"));
        assert_eq!(input.dialect, PostDialect::ClaudeJson);
    }

    #[test]
    fn parses_copilot_post_input_camelcase() {
        let v = serde_json::json!({
            "toolName": "bash",
            "toolArgs": {"command": "git diff"},
            "toolResult": {"resultType": "success", "textResultForLlm": "diff output"}
        });
        let input = parse_post_input(&v).unwrap();
        assert_eq!(input.tool_name, "Bash"); // bash → Bash
        assert_eq!(input.command, "git diff");
        assert_eq!(input.text, "diff output");
        assert_eq!(input.dialect, PostDialect::CopilotJson);
    }

    #[test]
    fn parses_copilot_post_input_string_encoded_args() {
        // Copilot may send toolArgs as a JSON-encoded string.
        let v = serde_json::json!({
            "toolName": "powershell",
            "toolArgs": "{\"command\":\"git status\"}",
            "toolResult": {"textResultForLlm": "status output"}
        });
        let input = parse_post_input(&v).unwrap();
        assert_eq!(input.tool_name, "Bash"); // powershell → Bash
        assert_eq!(input.command, "git status");
        assert_eq!(input.text, "status output");
    }

    #[test]
    fn extract_copilot_result_handles_both_casings() {
        let camel = serde_json::json!({"textResultForLlm": "a"});
        let snake = serde_json::json!({"text_result_for_llm": "b"});
        let plain = serde_json::Value::String("c".to_string());
        assert_eq!(extract_copilot_result(&camel).as_deref(), Some("a"));
        assert_eq!(extract_copilot_result(&snake).as_deref(), Some("b"));
        assert_eq!(extract_copilot_result(&plain).as_deref(), Some("c"));
    }

    #[test]
    fn normalize_post_tool_maps_shells_to_bash() {
        assert_eq!(normalize_post_tool("bash"), "Bash");
        assert_eq!(normalize_post_tool("powershell"), "Bash");
        assert_eq!(normalize_post_tool("Bash"), "Bash"); // Claude casing preserved
        assert_eq!(normalize_post_tool("run_command"), "Bash");
        assert_eq!(normalize_post_tool("default_api:run_command"), "Bash");
        assert_eq!(normalize_post_tool("ListDirectory"), "ListDirectory");
        assert_eq!(normalize_post_tool("view"), "view"); // unmapped → unchanged
    }

    #[test]
    fn parses_claude_post_input_run_command() {
        let v = serde_json::json!({
            "tool_name": "default_api:run_command",
            "tool_input": {"CommandLine": "git diff"},
            "tool_response": "diff output"
        });
        let input = parse_post_input(&v).unwrap();
        assert_eq!(input.tool_name, "Bash");
        assert_eq!(input.command, "git diff");
        assert_eq!(input.text, "diff output");
        assert_eq!(input.dialect, PostDialect::ClaudeJson);
    }

    #[test]
    fn holdout_rate_parses_booleans_and_clamped_fractions() {
        assert_eq!(holdout_rate_from_str(""), 0.0);
        assert_eq!(holdout_rate_from_str("0"), 0.0);
        assert_eq!(holdout_rate_from_str("false"), 0.0);
        assert_eq!(holdout_rate_from_str("1"), 1.0);
        assert_eq!(holdout_rate_from_str("true"), 1.0);
        assert_eq!(holdout_rate_from_str("2.5"), 1.0);
        assert_eq!(holdout_rate_from_str("-0.5"), 0.0);
        assert!((holdout_rate_from_str("0.15") - 0.15).abs() < 1e-9);
    }

    #[test]
    fn holdout_sampling_respects_bounds() {
        assert!(!should_holdout_with(0.0, 42, "cargo test"));
        assert!(should_holdout_with(1.0, 42, "cargo test"));
        let hits = (0..1000)
            .filter(|i| should_holdout_with(0.20, *i, "cargo test"))
            .count();
        assert!(
            (140..=260).contains(&hits),
            "expected ~200 hits, got {hits}"
        );
    }
}
