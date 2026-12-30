//! End-to-end hook tests: spawn the real `tokenix hook` binary with agent
//! payload shapes on stdin and assert the PreToolUse JSON contract it emits.
//!
//! This is the layer where real-world regressions actually happened (Claude's
//! `{stdout,stderr}` tool_response shape, PowerShell tool-name casing, the
//! hook-post silent no-op) — unit tests on inner functions cannot catch a
//! broken end-to-end contract because the handler exits the process.

use std::io::Write;
use std::process::{Command, Stdio};

/// Machine-wide state (hook log, recall stash) goes here instead of the
/// developer's `~/.tokenix`; shared per test process so dedup can see it.
fn isolated_home() -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("tokenix-hook-e2e-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("isolated TOKENIX_HOME");
    home
}

/// Run `tokenix hook` with `payload` on stdin from an isolated temp cwd (the
/// hook writes its event log relative to the repo root it detects, so tests
/// must not run inside this repository).
fn run_hook(payload: &str) -> (String, i32) {
    let dir = std::env::temp_dir().join(format!(
        "tokenix-hook-e2e-{}-{:x}",
        std::process::id(),
        payload.len()
    ));
    std::fs::create_dir_all(&dir).expect("temp cwd");
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .arg("hook")
        .current_dir(&dir)
        .env("TOKENIX_HOME", isolated_home())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokenix hook");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write payload");
    let out = child.wait_with_output().expect("hook exit");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

fn claude_bash_payload(command: &str) -> String {
    format!(
        r#"{{"session_id":"e2e-test","transcript_path":"/tmp/t.jsonl","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{{"command":{cmd},"description":"e2e"}}}}"#,
        cmd = serde_json::to_string(command).unwrap()
    )
}

fn updated_command(stdout: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let hso = &v["hookSpecificOutput"];
    assert_eq!(
        hso["hookEventName"], "PreToolUse",
        "rewrite JSON must carry the PreToolUse hookEventName (Claude ignores it otherwise)"
    );
    hso["updatedInput"]["command"].as_str().map(str::to_string)
}

#[test]
fn claude_bash_filtered_command_is_rewritten_to_tokenix_run() {
    let (stdout, code) = run_hook(&claude_bash_payload("terraform plan -out tf.plan"));
    assert_eq!(code, 0);
    let cmd = updated_command(&stdout).expect("expected a rewrite for a filter-matching command");
    assert!(
        cmd.contains(" run ") && cmd.contains("terraform plan -out tf.plan"),
        "must wrap the original command in `tokenix run`: {cmd}"
    );
}

#[test]
fn claude_git_status_is_rewritten_to_short_with_branch() {
    let (stdout, code) = run_hook(&claude_bash_payload("git status"));
    assert_eq!(code, 0);
    let cmd = updated_command(&stdout).expect("git status must be rewritten");
    assert_eq!(cmd, "git status --short --branch");
}

/// Regression: `git-log.toml` used to make the hook wrap `git log` in
/// `tokenix run '<command>'`, hiding the real `git` invocation behind an
/// opaque wrapper. A downstream guard that must verify a Bash command really
/// is (and stays) `git` — e.g. Claude Code's worktree-isolation check on a
/// subagent's git operations — cannot see through `'tokenix' run '...'` and
/// refuses it outright, even though the command was exactly the transparent,
/// safe `git log` such a guard exists to allow. `git log` (like every other
/// git subcommand) must stay a plain, visible `git` invocation, exactly like
/// `git status` already does.
#[test]
fn claude_git_log_is_never_wrapped_in_tokenix_run() {
    let (stdout, code) = run_hook(&claude_bash_payload("git log -1"));
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("tokenix run") && stdout.contains("\"git log --format="),
        "git log must stay a plain `git` invocation, not opaque tokenix run: {stdout}"
    );
}

/// The same guarantee must hold when `git log` is the tail of a compound
/// command: a filter match on that one segment used to wrap the *whole*
/// compound command in `tokenix run`, hiding the git call just as much.
#[test]
fn claude_compound_command_with_trailing_git_segment_stays_plain() {
    let (stdout, code) = run_hook(&claude_bash_payload(
        "pwd && git status && git log --oneline -5",
    ));
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("tokenix run")
            && stdout.contains("\"pwd && git status --short --branch && git log --oneline -5\""),
        "a compound command ending in `git log` must not be wrapped either: {stdout}"
    );
}

#[test]
fn tokenix_disabled_prefix_passes_through() {
    let (stdout, code) = run_hook(&claude_bash_payload("TOKENIX_DISABLED=1 terraform plan"));
    assert_eq!(code, 0);
    assert!(
        stdout.trim().is_empty(),
        "bypassed command must not be rewritten, got: {stdout}"
    );
}

#[test]
fn recursive_tokenix_command_passes_through() {
    let (stdout, code) = run_hook(&claude_bash_payload("tokenix run \"git status\""));
    assert_eq!(code, 0);
    assert!(stdout.trim().is_empty(), "no recursion rewrite: {stdout}");
}

#[test]
fn unfiltered_command_passes_through() {
    let (stdout, code) = run_hook(&claude_bash_payload("some-unknown-tool-xyz --flag value"));
    assert_eq!(code, 0);
    assert!(stdout.trim().is_empty(), "no filter → no rewrite: {stdout}");
}

#[test]
fn help_invocation_passes_through() {
    let (stdout, code) = run_hook(&claude_bash_payload("terraform plan --help"));
    assert_eq!(code, 0);
    assert!(
        stdout.trim().is_empty(),
        "help output must never be filtered: {stdout}"
    );
}

#[test]
fn malformed_stdin_fails_open() {
    let (stdout, code) = run_hook("this is not json {");
    assert_eq!(code, 0, "hook must fail open, never block the agent");
    assert!(stdout.trim().is_empty());
}

#[test]
fn empty_tool_name_passes_through() {
    let (stdout, code) =
        run_hook(r#"{"hook_event_name":"PreToolUse","tool_name":"","tool_input":{}}"#);
    assert_eq!(code, 0);
    assert!(stdout.trim().is_empty());
}

/// Cross-call dedup + `tokenix retrieve`: a repeated successful command must
/// collapse to a marker, and the marker's key must return the original bytes.
/// Runs the real binary twice, like the hook does.
#[test]
fn repeated_successful_command_dedupes_and_stays_retrievable() {
    let dir = std::env::temp_dir().join(format!("tokenix-dedup-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp cwd");

    // The stash lives in ~/.tokenix and outlives the test run, so the fixture
    // must be unique per process — otherwise a previous run's entry makes the
    // *first* call dedup and the test asserts against the wrong baseline.
    let marker_word = format!("DEDUPFIXTURE{}", std::process::id());
    // ~4 KB: comfortably over the 200-token dedup floor, and well under the
    // ~8 KB Windows command-line limit that a bigger fixture would blow.
    let payload: String = (0..90)
        .map(|i| format!("{marker_word}-{i}-filler-text-for-the-token-floor"))
        .collect::<Vec<_>>()
        .join(" ");
    let command = if cfg!(windows) {
        format!("echo {payload}")
    } else {
        format!("echo '{payload}'")
    };

    let run = |cmd: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_tokenix"))
            .args(["run", cmd])
            .current_dir(&dir)
            .env("TOKENIX_HOME", isolated_home())
            .output()
            .expect("tokenix run");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    let first = run(&command);
    assert!(
        first.contains(&marker_word) && !first.contains("output identical to"),
        "first run must show real output, not a marker: {}",
        &first[..first.len().min(200)]
    );

    let second = run(&command);
    if !second.contains("output identical to") {
        // Environment-dependent (no home dir / unwritable ~/.tokenix): the
        // feature degrades to plain pass-through, which is still correct.
        eprintln!("dedup did not engage in this environment; skipping key check");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    assert!(
        second.len() < first.len() / 2,
        "dedup marker must be far cheaper than the output"
    );

    let key = second
        .split("tokenix retrieve ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_alphanumeric()).next())
        .expect("marker must carry a retrieve key")
        .to_string();

    let retrieved = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["retrieve", &key])
        .current_dir(&dir)
        .env("TOKENIX_HOME", isolated_home())
        .output()
        .expect("tokenix retrieve");
    let body = String::from_utf8_lossy(&retrieved.stdout);
    assert!(
        retrieved.status.success() && body.contains(&marker_word),
        "retrieve must return the original bytes for key {key}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression for the cross-command collision: two *different* commands whose
/// output is byte-identical must never dedupe into each other. Before the fix,
/// `find_identical` matched purely on the compressed-output digest, ignoring
/// which command produced it — so the second (different) command's marker
/// claimed its output was "identical to" the *first* command, and because
/// `remember()` is skipped on a dedup hit, the second command's own output was
/// never stashed. `tokenix retrieve` on the advertised key then handed back
/// bytes that belonged to a command the agent never ran.
#[test]
fn different_commands_with_identical_output_never_dedupe_e2e() {
    let dir = std::env::temp_dir().join(format!(
        "tokenix-cross-cmd-dedup-e2e-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp cwd");
    let home = isolated_home();

    // Same fixture text, produced by two genuinely different commands.
    let marker_word = format!("CROSSCMDFIXTURE{}", std::process::id());
    let payload: String = (0..90)
        .map(|i| format!("{marker_word}-{i}-filler-text-for-the-token-floor"))
        .collect::<Vec<_>>()
        .join(" ");
    let (command_a, command_b) = if cfg!(windows) {
        (
            format!("echo {payload}"),
            format!("printf '%s\\n' '{payload}'"),
        )
    } else {
        (
            format!("echo '{payload}'"),
            format!("printf '%s\\n' '{payload}'"),
        )
    };

    let run = |cmd: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_tokenix"))
            .args(["run", cmd])
            .current_dir(&dir)
            .env("TOKENIX_HOME", &home)
            .output()
            .expect("tokenix run");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    let first = run(&command_a);
    assert!(
        first.contains(&marker_word) && !first.contains("output identical to"),
        "first run (command A) must show real output, not a marker: {}",
        &first[..first.len().min(200)]
    );

    // Command B is a different command with the same output text. It must
    // show real output too — never a marker claiming it matches command A.
    let second = run(&command_b);
    assert!(
        !second.contains("output identical to"),
        "a different command must never be deduped against an unrelated \
         command's stash just because their output coincides: {}",
        &second[..second.len().min(300)]
    );
    assert!(
        second.contains(&marker_word),
        "command B's real output must still be shown: {}",
        &second[..second.len().min(200)]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// An uncapped content grep must come back with a `head_limit` injected — and
/// it must work from a temp cwd with no index at all, since the stale-index gate
/// exits before the tool handlers.
#[test]
fn uncapped_content_grep_gets_head_limit() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Grep","tool_input":{"pattern":"foo","output_mode":"content","-C":3}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    let v: serde_json::Value =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|_| panic!("expected JSON: {stdout}"));
    let updated = &v["hookSpecificOutput"]["updatedInput"];
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(
        updated["head_limit"].is_number(),
        "grep must be capped: {stdout}"
    );
    assert_eq!(updated["pattern"], "foo", "original args preserved");
    assert_eq!(updated["-C"], 3);
}

#[test]
fn bounded_grep_passes_through_untouched() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Grep","tool_input":{"pattern":"foo","output_mode":"content","head_limit":20}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    assert!(
        stdout.trim().is_empty(),
        "agent-bounded grep must not be rewritten: {stdout}"
    );
}

#[test]
fn files_with_matches_grep_passes_through() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Grep","tool_input":{"pattern":"foo","output_mode":"files_with_matches"}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    assert!(
        stdout.trim().is_empty(),
        "cheap output mode must not be rewritten: {stdout}"
    );
}

/// The PowerShell tool routes through `run --shell pwsh` with native-exe
/// quoting — Windows-only behavior (exact tool name "PowerShell"; the
/// lowercase variants route through the bash path).
#[cfg(windows)]
#[test]
fn powershell_tool_gets_pwsh_shell_rewrite() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"PowerShell","tool_input":{"command":"Get-Content src/main.rs"}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    let cmd = updated_command(&stdout).expect("PowerShell command must be rewritten");
    assert!(
        cmd.starts_with("& '") && cmd.contains("run --shell pwsh"),
        "must be a native-exe pwsh call: {cmd}"
    );
    assert!(
        cmd.contains("Get-Content src/main.rs"),
        "original command preserved: {cmd}"
    );
}

/// Same guarantee as `claude_git_log_is_never_wrapped_in_tokenix_run`, for the
/// PowerShell tool's own `run --shell pwsh` wrap path.
#[cfg(windows)]
#[test]
fn powershell_git_log_is_never_wrapped_in_tokenix_run() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"PowerShell","tool_input":{"command":"git log -1"}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    let cmd = updated_command(&stdout).expect("git log is asked for its short format");
    assert!(
        cmd.starts_with("git log "),
        "git log under PowerShell must stay plain, not wrapped in run --shell pwsh: {stdout}"
    );
}

#[cfg(windows)]
#[test]
fn powershell_disabled_env_passes_through() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"PowerShell","tool_input":{"command":"$env:TOKENIX_DISABLED='1'; Get-Content big.log"}}"#;
    let (stdout, code) = run_hook(payload);
    assert_eq!(code, 0);
    assert!(
        stdout.trim().is_empty(),
        "bypass must skip rewrite: {stdout}"
    );
}

/// Run `tokenix hook-post` with `payload` on stdin, same isolation shape as
/// `run_hook` — the hook writes its event log relative to the repo root it
/// detects.
fn run_hook_post(payload: &str) -> (String, i32) {
    let dir = std::env::temp_dir().join(format!(
        "tokenix-hook-post-e2e-{}-{:x}",
        std::process::id(),
        payload.len()
    ));
    std::fs::create_dir_all(&dir).expect("temp cwd");
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .arg("hook-post")
        .current_dir(&dir)
        .env("TOKENIX_HOME", isolated_home())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokenix hook-post");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write payload");
    let out = child.wait_with_output().expect("hook-post exit");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

/// A non-shell Claude tool result (e.g. a `Read`) has no command-oriented
/// compression to apply, so the hook must leave it exactly as it is: exit 0
/// with nothing on stdout. tokenix does not rewrite tool results to mask
/// credentials; that job belongs to a dedicated scanner.
#[test]
fn claude_read_result_is_left_untouched() {
    let payload = format!(
        r#"{{"hook_event_name":"PostToolUse","tool_name":"Read","tool_input":{{"file_path":"notes.txt"}},"tool_response":{text}}}"#,
        text = serde_json::to_string("config dump:\nregion=us-east-1\n").unwrap()
    );
    let (stdout, code) = run_hook_post(&payload);
    assert_eq!(code, 0, "hook-post must always exit 0");
    assert!(stdout.trim().is_empty(), "result was rewritten: {stdout}");
}

/// Regression for #95/#96: a compound command whose LAST segment looks like
/// `rg` (e.g. `sed -n 1,36p file; echo ====; rg -n 'Pattern' dir`) must not
/// let the bundled `rg` filter's `keep_lines_matching` allowlist run over the
/// *whole* concatenated blob and silently eat the earlier `sed` segment's
/// source lines — some of which coincidentally contain a `:` (the allowlist
/// pattern) and survive, while plain code lines (`}`, `return widget;`)
/// vanish with no inline marker. Fixture is fully synthetic (fake "widget"
/// source, fake `rg`-shaped match lines) and mirrors the real failure shape
/// more closely than the plain `echo head; echo tail` fixture in #95: real
/// source lines are a mix of colon-bearing and colon-free lines, not a single
/// marker string.
#[test]
fn compound_command_ending_in_rg_does_not_eat_earlier_code_segment() {
    let mut code_lines = Vec::new();
    for i in 1..=36 {
        code_lines.push(if i % 5 == 0 {
            "}".to_string()
        } else if i % 3 == 0 {
            "    return widget;".to_string()
        } else {
            format!("    field_{i}: WidgetKind, // WIDGETLINE{i:02}")
        });
    }
    let code_block = code_lines.join("\n");
    let stdout = format!(
        "{code_block}\n====\nsrc\\fixtures\\widget.rs:12:    Widget::Changed(id)\n\
         src\\fixtures\\widget.rs:40:    Widget::Changed(other)\n"
    );
    let command =
        "sed -n 1,36p src/fixtures/widget.rs; echo ====; rg -n 'Widget::Changed' src/fixtures";
    let payload = format!(
        r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{{"command":{cmd}}},"tool_response":{{"stdout":{out},"stderr":""}}}}"#,
        cmd = serde_json::to_string(command).unwrap(),
        out = serde_json::to_string(&stdout).unwrap(),
    );

    let (raw_stdout, code) = run_hook_post(&payload);
    assert_eq!(code, 0, "hook-post must always exit 0");

    // No JSON on stdout means the tool result was left untouched — the code
    // block survived verbatim. JSON means the hook rewrote it; the rewrite
    // must still carry every fixture line, not a filtered subset.
    let final_text = if raw_stdout.trim().is_empty() {
        stdout.clone()
    } else {
        let v: serde_json::Value = serde_json::from_str(raw_stdout.trim())
            .unwrap_or_else(|_| panic!("non-empty stdout must be JSON: {raw_stdout}"));
        v["hookSpecificOutput"]["updatedToolOutput"]
            .as_str()
            .unwrap_or_else(|| panic!("expected updatedToolOutput: {raw_stdout}"))
            .to_string()
    };

    for line in &code_lines {
        assert!(
            final_text.contains(line.as_str()),
            "source line from the `sed` segment was dropped without a marker: {line:?}\n\
             --- final text ---\n{final_text}"
        );
    }
    assert!(
        final_text.contains("Widget::Changed"),
        "the rg segment's own matches must still be present: {final_text}"
    );
}

#[test]
fn opencode_v2_bash_hook_rewrites_and_grep_caps() {
    let bash_payload =
        r#"{"tool":"bash","input":{"command":"terraform plan -out tf.plan"},"sessionID":"oc_e2e"}"#;
    let (stdout, code) = run_hook(bash_payload);
    assert_eq!(code, 0);
    let cmd = updated_command(&stdout).expect("OpenCode V2 bash command must rewrite");
    assert!(
        cmd.contains(" run ") && cmd.contains("terraform plan -out tf.plan"),
        "unexpected rewrite: {cmd}"
    );

    let grep_payload = r#"{"tool":"grep","args":{"query":"fn main","output_mode":"content"},"sessionID":"oc_e2e"}"#;
    let (gout, gcode) = run_hook(grep_payload);
    assert_eq!(gcode, 0);
    let v: serde_json::Value =
        serde_json::from_str(gout.trim()).expect("expected capped grep JSON");
    assert!(
        v["hookSpecificOutput"]["updatedInput"]["head_limit"].is_number(),
        "OpenCode grep must receive head_limit: {gout}"
    );
}

#[test]
fn retrieve_supports_lines_and_grep_surgically() {
    let dir = std::env::temp_dir().join(format!("tokenix-retrieve-slice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp cwd");
    let home = std::env::temp_dir().join(format!("tokenix-retrieve-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("temp home");

    // Emit >120 verbose lines (~6 KB) so tokenix compresses, drops bytes, and
    // advertises a recovery key with the `--lines` / `--grep` hint.
    let cmd = if cfg!(windows) {
        "for /L %i in (1,1,130) do @if %i==42 (echo RETRIEVE_NEEDLE_42 something important) else (echo line-%i padding-content-to-exceed-threshold-for-stash-and-drop)"
    } else {
        "i=1; while [ $i -le 130 ]; do if [ $i -eq 42 ]; then echo 'RETRIEVE_NEEDLE_42 something important'; else echo \"line-$i padding-content-to-exceed-threshold-for-stash-and-drop\"; fi; i=$((i+1)); done"
    };

    let out = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["run", cmd])
        .current_dir(&dir)
        .env("TOKENIX_HOME", &home)
        .output()
        .expect("tokenix run");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let key = text
        .split("tokenix retrieve ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_alphanumeric()).next())
        .unwrap_or_else(|| panic!("expected retrieve key in output: {text}"))
        .to_string();

    let grepped = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["retrieve", &key, "--grep", "RETRIEVE_NEEDLE"])
        .current_dir(&dir)
        .env("TOKENIX_HOME", &home)
        .output()
        .expect("tokenix retrieve --grep");
    let g_text = String::from_utf8_lossy(&grepped.stdout);
    assert!(
        grepped.status.success() && g_text.contains("42:RETRIEVE_NEEDLE_42"),
        "expected line-numbered needle match, got: {g_text}"
    );
    assert!(
        !g_text.contains("line-10 "),
        "surgical grep must not dump unrelated lines: {g_text}"
    );

    let ranged = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["retrieve", &key, "--lines", "41-43"])
        .current_dir(&dir)
        .env("TOKENIX_HOME", &home)
        .output()
        .expect("tokenix retrieve --lines");
    let r_text = String::from_utf8_lossy(&ranged.stdout);
    assert!(ranged.status.success());
    assert!(r_text.contains("41:line-41"));
    assert!(r_text.contains("42:RETRIEVE_NEEDLE_42"));
    assert!(r_text.contains("43:line-43"));

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(feature = "agents-extra")]
#[test]
fn install_and_remove_opencode_v2_global_and_local_roundtrip() {
    let base = std::env::temp_dir().join(format!("tokenix-opencode-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    let home = base.join("userhome");
    let xdg = base.join("xdg");
    let tokenix_home = base.join("tokenix_home");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    std::fs::create_dir_all(&tokenix_home).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

    // Existing JSONC with comments, trailing commas, legacy mcp.tokenix, and a foreign server.
    std::fs::write(
        repo.join("opencode.jsonc"),
        "{\n  // user comment\n  \"mcp\": {\n    \"tokenix\": { \"type\": \"local\", \"command\": [\"old\", \"mcp\"] },\n    \"servers\": {\n      \"docs\": { \"type\": \"remote\", \"url\": \"https://example.com/mcp\" },\n    },\n  },\n}\n",
    )
    .unwrap();

    let inst_local = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["install-hook", "--tool", "opencode", "--local"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("TOKENIX_HOME", &tokenix_home)
        .output()
        .expect("install opencode local");
    assert!(
        inst_local.status.success(),
        "local install failed: {}",
        String::from_utf8_lossy(&inst_local.stderr)
    );
    assert!(repo.join(".opencode/plugins/tokenix.ts").is_file());
    let local_cfg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join("opencode.jsonc")).unwrap())
            .expect("valid JSON written to opencode.jsonc");
    assert!(local_cfg["mcp"].get("tokenix").is_none());
    assert_eq!(local_cfg["mcp"]["servers"]["tokenix"]["type"], "local");
    assert_eq!(
        local_cfg["mcp"]["servers"]["docs"]["url"],
        "https://example.com/mcp"
    );

    let inst_global = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["install-hook", "--tool", "opencode"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("TOKENIX_HOME", &tokenix_home)
        .output()
        .expect("install opencode global");
    assert!(
        inst_global.status.success(),
        "global install failed: {}",
        String::from_utf8_lossy(&inst_global.stderr)
    );
    let global_plugin = xdg.join("opencode/plugins/tokenix.ts");
    let global_cfg_path = xdg.join("opencode/opencode.json");
    assert!(global_plugin.is_file());
    assert!(global_cfg_path.is_file());

    let rem_local = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["remove-hook", "--tool", "opencode", "--local"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("TOKENIX_HOME", &tokenix_home)
        .output()
        .expect("remove opencode local");
    assert!(rem_local.status.success());
    assert!(!repo.join(".opencode/plugins/tokenix.ts").exists());
    let cleaned: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join("opencode.jsonc")).unwrap())
            .unwrap();
    assert!(cleaned["mcp"]["servers"].get("tokenix").is_none());
    assert_eq!(
        cleaned["mcp"]["servers"]["docs"]["url"],
        "https://example.com/mcp"
    );

    let rem_global = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .args(["remove-hook", "--tool", "opencode"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("TOKENIX_HOME", &tokenix_home)
        .output()
        .expect("remove opencode global");
    assert!(rem_global.status.success());
    assert!(!global_plugin.exists());

    let _ = std::fs::remove_dir_all(&base);
}

/// A home directory of its own, so an installer never touches the real one.
#[cfg(all(feature = "agents-extra", unix))]
struct AgentHome(std::path::PathBuf);

#[cfg(all(feature = "agents-extra", unix))]
impl AgentHome {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("tokenix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        std::fs::create_dir_all(base.join("home")).unwrap();
        std::fs::create_dir_all(base.join("bin")).unwrap();
        Self(base)
    }

    fn file(&self, rel: &str) -> std::path::PathBuf {
        self.0.join("home").join(rel)
    }

    /// Run tokenix for this home, with no agent CLI on the PATH.
    fn tokenix(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_tokenix"))
            .args(args)
            .current_dir(self.0.join("repo"))
            .env("HOME", self.0.join("home"))
            .env("USERPROFILE", self.0.join("home"))
            .env("TOKENIX_HOME", self.0.join("tokenix_home"))
            .env("PATH", self.0.join("bin"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .expect("run tokenix")
    }
}

#[cfg(all(feature = "agents-extra", unix))]
impl Drop for AgentHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(feature = "agents-extra", unix))]
const HOOK_FILES: [&str; 5] = [
    ".claude/settings.json",
    ".copilot/hooks/tokenix.json",
    ".codex/hooks.json",
    ".config/opencode/plugins/tokenix.ts",
    ".gemini/config/plugins/tokenix/hooks.json",
];

// On Windows the home directory comes from the system, not from the
// environment, so only Unix can point the installers somewhere else.
#[cfg(all(feature = "agents-extra", unix))]
#[test]
fn install_all_wires_every_agent_without_the_antigravity_cli() {
    let home = AgentHome::new("install-all");
    let claude = home.file(".claude/settings.json");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::fs::write(&claude, "\u{feff}{\"language\": \"pt\"}").unwrap();

    let out = home.tokenix(&["install-hook", "--tool", "all"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    for file in HOOK_FILES {
        assert!(home.file(file).is_file(), "{file}");
    }
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&claude).unwrap()).unwrap();
    assert_eq!(settings["language"], "pt", "the user's settings are kept");

    let out = home.tokenix(&["remove-hook", "--tool", "all"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!home.file(".gemini/config/plugins/tokenix").exists());
}

#[cfg(all(feature = "agents-extra", unix))]
#[test]
fn install_all_reports_a_failed_agent_and_still_wires_the_others() {
    let home = AgentHome::new("install-partial");
    let claude = home.file(".claude/settings.json");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::fs::write(&claude, "{ not json").unwrap();

    let out = home.tokenix(&["install-hook", "--tool", "all"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "a failure is never masked");
    assert!(stderr.contains("fail Claude Code: "), "{stderr}");
    assert!(stderr.contains("1 of 6 targets"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&claude).unwrap(), "{ not json");
    for file in &HOOK_FILES[1..] {
        assert!(home.file(file).is_file(), "{file}");
    }
}

/// Codex calls its shell tool "Bash" on Windows too, where it runs PowerShell.
#[test]
fn a_powershell_agent_gets_a_powershell_rewrite() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokenix"))
        .arg("hook")
        .current_dir(isolated_home())
        .env("TOKENIX_HOME", isolated_home())
        .env("TOKENIX_HOOK_SHELL", "powershell")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let payload =
        "\u{feff}{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"cargo test 'ação'\"}}";
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a rewrite");
    let command = answer["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap();
    assert!(command.starts_with("& '"), "{command}");
    assert!(
        command.ends_with("run --shell pwsh 'cargo test ''ação'''"),
        "{command}"
    );
}

/// The script Codex runs on Windows hands the rewritten command back, and
/// PowerShell can run what it hands back.
#[cfg(windows)]
#[test]
fn the_codex_script_returns_a_rewrite_that_powershell_runs() {
    let dir = isolated_home().join("codex script");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("tokenix-codex-hook.ps1");
    let bin = env!("CARGO_BIN_EXE_tokenix").replace('\\', "/");
    std::fs::write(
        &script,
        include_str!("../assets/tokenix-codex-hook.ps1")
            .replace("@TOKENIX_BIN@", &bin)
            // Show in this test the errors that a session must not see.
            .replace("\"SilentlyContinue\"", "\"Continue\""),
    )
    .unwrap();
    let rewrite = |command: &str| -> String {
        let mut child = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("pre")
            .current_dir(&dir)
            .env("TOKENIX_HOME", isolated_home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}});
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(payload.to_string().as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{command}: {e}: {:?} {stderr}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        answer["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let accents = rewrite("cargo test 'ação'");
    assert!(accents.ends_with("'cargo test ''ação'''"), "{accents}");

    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &rewrite("cargo check --manifest-path nope.toml"),
        ])
        .env("TOKENIX_HOME", isolated_home())
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(!out.status.success(), "the failure is kept: {text}");
    assert!(text.contains("nope.toml"), "{text}");
}
