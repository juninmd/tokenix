//! Guarantees that make tokenix safe to leave on: failures are never masked,
//! repo-controlled config needs consent, credentials are not persisted, and
//! the index follows edits without anyone re-running `tokenix index`.

mod common;

use common::Sandbox;

#[test]
fn run_keeps_the_exit_code_and_the_failure_output() {
    let sb = Sandbox::new("run");
    let failed = sb.tokenix(&["run", "echo boom-failure && exit 3"]);
    assert_eq!(failed.code, 3, "the agent must see the real exit code");
    assert!(failed.stdout.contains("boom-failure"), "{}", failed.stdout);

    let ok = sb.tokenix(&["run", "echo all-good"]);
    assert_eq!(ok.code, 0);
    assert!(ok.stdout.contains("all-good"));
}

/// The loop note is additive: the third identical failure still carries its
/// full output and exit code, plus one line saying it is a repeat.
#[test]
fn the_third_identical_failure_gets_a_loop_note_and_keeps_its_output() {
    let sb = Sandbox::new("loop");
    let cmd = "echo same-failure && exit 4";
    for attempt in 1..=2 {
        let run = sb.tokenix(&["run", cmd]);
        assert_eq!(run.code, 4);
        assert!(
            !run.stderr.contains("[tokenix: this command has failed"),
            "attempt {attempt} is not a loop yet: {}",
            run.stderr
        );
    }
    let third = sb.tokenix(&["run", cmd]);
    assert_eq!(third.code, 4, "the note must not change the exit code");
    assert!(third.stdout.contains("same-failure"), "{}", third.stdout);
    assert!(
        third
            .stderr
            .contains("[tokenix: this command has failed 3 times"),
        "{}",
        third.stderr
    );

    // A different command with the same output is not part of that streak.
    let other = sb.tokenix(&["run", "echo same-failure && exit 5"]);
    assert!(!other.stderr.contains("[tokenix: this command has failed"));

    // A silent non-zero exit is an answer (`grep -q`), not a failure loop.
    for _ in 0..3 {
        let silent = sb.tokenix(&["run", "exit 1"]);
        assert_eq!(silent.code, 1);
        assert!(!silent.stderr.contains("[tokenix: this command has failed"));
    }

    // Nothing persisted names the command or its output.
    let state = std::fs::read_to_string(sb.home.join("loop_guard.json")).unwrap();
    assert!(!state.contains("same-failure"), "{state}");
}

#[test]
fn the_loop_note_can_be_turned_off() {
    let sb = Sandbox::new("loop-off");
    let env = [("TOKENIX_LOOP_GUARD", "0")];
    for _ in 0..3 {
        let run = sb.tokenix_with_env(&["run", "echo same-failure && exit 4"], &env);
        assert_eq!(run.code, 4);
        assert!(!run.stderr.contains("[tokenix: this command has failed"));
    }
    assert!(!sb.home.join("loop_guard.json").exists());
}

/// Claude Code's Bash tool is Git Bash on Windows; a rewritten command must keep
/// bash semantics instead of being re-run under `cmd /C`.
#[cfg(windows)]
#[test]
fn run_from_git_bash_keeps_bash_semantics() {
    let git_bin = r"C:\Program Files\Git\bin";
    if !std::path::Path::new(git_bin).join("bash.exe").is_file() {
        eprintln!("skipped: no Git Bash at {git_bin}");
        return;
    }
    let sb = Sandbox::new("git-bash");
    let env = [("MSYSTEM", "MINGW64"), ("EXEPATH", git_bin)];
    let run = sb.tokenix_with_env(
        &["run", "echo $(echo from-subshell) 2>/dev/null && exit 5"],
        &env,
    );
    assert_eq!(run.code, 5, "{}", run.stderr);
    assert!(run.stdout.contains("from-subshell"), "{}", run.stdout);
    assert!(
        !run.stdout.contains("$(echo"),
        "ran under cmd: {}",
        run.stdout
    );
}

#[test]
fn repo_filters_apply_only_after_trust_and_an_edit_revokes_it() {
    let sb = Sandbox::new("trust");
    sb.write(
        ".tokenix/filters/demo.toml",
        "[filters.demo]\nmatch_command = \"^echo keep-line\"\nstrip_lines_matching = [\"noise-line\"]\n",
    );
    let cmd = "echo keep-line && echo noise-line";

    let untrusted = sb.tokenix(&["run", cmd]).stdout;
    assert!(
        untrusted.contains("noise-line"),
        "a clone's filter must not run unapproved"
    );

    assert_eq!(sb.tokenix(&["trust"]).code, 0);
    let filtered = sb.tokenix(&["run", cmd]).stdout;
    assert!(filtered.contains("keep-line"), "{filtered}");
    assert!(
        !filtered.contains("noise-line"),
        "an approved filter applies: {filtered}"
    );

    let path = sb.path(".tokenix/filters/demo.toml");
    let edited = std::fs::read_to_string(&path).unwrap() + "# edited\n";
    std::fs::write(&path, edited).unwrap();
    let revoked = sb.tokenix(&["run", cmd]).stdout;
    assert!(
        revoked.contains("noise-line"),
        "any edit revokes trust: {revoked}"
    );
}

/// A `;`-joined compound command runs each segment as an independent process
/// whose raw stdout is concatenated into one blob before any filter sees it.
/// Matching an *allowlist* filter (`keep_lines_matching`) off one inner
/// segment (a real bundled example: `git diff --stat` at the tail of `cat
/// notes.yaml; git diff --stat …`, whose `git-diffstat.toml` keeps only lines
/// that look like a diffstat) and then running it over the *whole* blob
/// silently drops the other segments' output — with no cap marker, since
/// that path is a filter match, not the token-budget cap. Reproduced here
/// with a synthetic allowlist filter that only targets the tail segment:
/// before the fix, its `keep_lines_matching` ate the head segment's line too.
#[test]
fn sequential_compound_command_does_not_let_the_tail_segments_allowlist_filter_eat_the_head_segment(
) {
    let sb = Sandbox::new("sequential-compound");
    sb.write(
        ".tokenix/filters/tail-only.toml",
        "[filters.tail-only]\nmatch_command = \"^echo tail-marker\"\nkeep_lines_matching = [\"^tail-marker$\"]\n",
    );
    assert_eq!(sb.tokenix(&["trust"]).code, 0);

    let cmd = "echo head-marker; echo tail-marker";
    let out = sb.tokenix(&["run", cmd]).stdout;
    assert!(
        out.contains("head-marker"),
        "an allowlist filter matched off the tail segment must not eat the \
         head segment's output: {out}"
    );
    assert!(out.contains("tail-marker"), "{out}");

    // Sanity check the filter is real: applied directly (single segment, no
    // sequential operator) it still keeps only the allowed line.
    let direct = sb.tokenix(&["run", "echo tail-marker"]).stdout;
    assert_eq!(direct.trim(), "tail-marker", "{direct}");
}

/// A filter's regex can fail to compile — e.g. a look-ahead the `regex` crate
/// does not support — without ever blocking the command it matches. But the
/// stderr warning that fires on every matching run has to say *where to look*,
/// or the only way to find the offending filter is grepping every `*.toml`
/// under `~/.tokenix/filters` by hand. Pins the `tokenix doctor` pointer added
/// to `invalid_regex_warning`: fails on the bare `tokenix: ignoring invalid
/// filter regex "...": ...` message, passes once it names the fix.
#[test]
fn invalid_user_filter_regex_still_names_the_fix() {
    let sb = Sandbox::new("bad-user-regex");
    std::fs::create_dir_all(sb.home.join("filters")).unwrap();
    std::fs::write(
        sb.home.join("filters").join("regression.toml"),
        "[filters.regression]\nmatch_command = \"^echo regression-marker\"\n\
         replace_patterns = [[\"[0-9]{2,4}(?=x)\", \"<n>\"]]\n",
    )
    .unwrap();

    let run = sb.tokenix(&["run", "echo regression-marker 42x"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.contains("regression-marker"),
        "an unusable rule must not swallow the command's real output: {}",
        run.stdout
    );
    assert!(
        run.stderr.contains("tokenix doctor"),
        "the warning must point at the command that finds the offending filter: {}",
        run.stderr
    );
}
#[test]
fn an_edited_file_is_searchable_without_reindexing() {
    let sb = Sandbox::indexed("freshness");
    let main = sb.path("src/main.rs");
    let edited = std::fs::read_to_string(&main).unwrap()
        + "\nfn late_added_symbol() -> u8 {\n    let answer = 6 * 7;\n    answer\n}\n";
    std::fs::write(&main, edited).unwrap();

    let run = sb.tokenix(&["symbols", "late_added_symbol"]);
    assert!(
        run.stdout.contains("src/main.rs") && run.stdout.contains("late_added_symbol"),
        "{}",
        run.stdout
    );
}

#[test]
fn files_that_never_get_indexed_do_not_refresh_on_every_query() {
    let sb = Sandbox::indexed("no-perpetual-refresh");
    sb.write("notes/empty.md", "");

    sb.tokenix(&["symbols", "greet"]);
    let second = sb.tokenix(&["symbols", "greet"]);
    assert!(
        !second.stderr.contains("index refreshed"),
        "an empty file must not cost a refresh on every command: {}",
        second.stderr
    );
}

/// A copy of a bundled filter taken before it was fixed keeps its broken rule and
/// hides the fixed one. `doctor --fix` moves it out of the way and touches nothing else.
#[test]
fn doctor_fix_restores_the_bundled_filter_behind_a_broken_copy() {
    let sb = Sandbox::new("doctor-fix");
    let dir = sb.home.join("filters");
    std::fs::create_dir_all(&dir).unwrap();
    let broken = |name: &str| {
        format!(
            "[filters.{name}]\nmatch_command = \"^{name}\\\\b\"\nreplace_patterns = [[\"[a-f0-9]{{7,12}}(?= )\", \"<hash>\"]]\n"
        )
    };
    std::fs::write(dir.join("git-log.toml"), broken("git-log")).unwrap();
    std::fs::write(dir.join("mine.toml"), broken("my-own-tool")).unwrap();
    std::fs::write(
        dir.join("typo.toml"),
        "[filters.x]\nmatch_comand = \"^x\"\n",
    )
    .unwrap();

    let report = sb.tokenix(&["doctor"]);
    assert_eq!(report.code, 0, "{}", report.stderr);
    assert!(report.stdout.contains("tokenix doctor --fix"));
    assert!(
        report.stdout.contains("typo.toml:"),
        "a skipped file is named: {}",
        report.stdout
    );
    assert!(
        dir.join("git-log.toml").exists(),
        "plain doctor is read-only"
    );

    let fixed = sb.tokenix(&["doctor", "--fix"]);
    assert_eq!(fixed.code, 0, "{}", fixed.stderr);
    assert!(!dir.join("git-log.toml").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("git-log.toml.bak")).unwrap(),
        broken("git-log"),
        "the copy is kept"
    );
    assert!(
        dir.join("mine.toml").exists(),
        "a filter with no bundled version is the user's to fix"
    );
    assert!(dir.join("typo.toml").exists());

    let after = sb.tokenix(&["doctor"]).stdout;
    assert!(!after.contains("git-log"), "{after}");
    assert!(after.contains("my-own-tool"), "{after}");
}

/// Repo filters are reported only as pending until approved, and a fix there
/// never renews the approval by itself.
#[test]
fn doctor_fix_leaves_repo_trust_to_the_user() {
    let sb = Sandbox::new("doctor-trust");
    sb.write(
        ".tokenix/filters/git-log.toml",
        "[filters.git-log]\nmatch_command = \"^git log(\"\n",
    );
    let pending = sb.tokenix(&["doctor", "--fix"]).stdout;
    assert!(pending.contains("1 file(s) not in use"), "{pending}");
    assert!(sb.path(".tokenix/filters/git-log.toml").exists());

    sb.write(
        ".tokenix/filters/keep.toml",
        "[filters.keep]\nmatch_command = \"^keep\"\n",
    );
    assert_eq!(sb.tokenix(&["trust"]).code, 0);
    let fixed = sb.tokenix(&["doctor", "--fix"]).stdout;
    assert!(fixed.contains("tokenix trust"), "{fixed}");
    assert!(sb.path(".tokenix/filters/git-log.toml.bak").exists());
    let after = sb.tokenix(&["doctor"]).stdout;
    assert!(after.contains("1 file(s) not in use"), "{after}");
}

/// `doctor` reports what the user's own agent loads, and `--json` carries the same
/// findings for a script. Unix only: Windows finds the home without `HOME`.
#[cfg(unix)]
#[test]
fn doctor_reports_the_agent_setup() {
    let sb = Sandbox::new("doctor-agents");
    let home = sb.home.to_str().unwrap();
    let env = [
        ("HOME", home),
        ("CLAUDE_CONFIG_DIR", ""),
        ("CODEX_HOME", ""),
    ];
    let empty = sb.tokenix_with_env(&["doctor"], &env).stdout;
    assert!(empty.contains("no agent configuration found"), "{empty}");

    let skill = sb.home.join(".claude/skills/deploy");
    std::fs::create_dir_all(&skill).unwrap();
    let text = "---\ndescription: Ship the app\n---\nSteps\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    sb.write("CLAUDE.md", &"A project rule.\n".repeat(250));

    let report = sb.tokenix_with_env(&["doctor"], &env).stdout;
    assert!(report.contains("1 skill(s)"), "{report}");
    assert!(report.contains("CLAUDE.md has 250 lines"), "{report}");
    assert!(report.contains("tokenix install-hook --tool claude-code"));

    let json = sb.tokenix_with_env(&["doctor", "--json"], &env).stdout;
    let json: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    let agent = &json["agents"][0];
    assert_eq!(agent["agent"], "claude-code");
    assert_eq!(agent["skills"][0]["name"], "deploy");
    assert_eq!(agent["findings"].as_array().unwrap().len(), 2);
}
