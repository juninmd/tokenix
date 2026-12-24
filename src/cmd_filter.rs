use std::collections::HashMap;
#[cfg(feature = "authoring")]
use std::io::{self, BufRead, Write};
use std::path::Path;
#[cfg(feature = "authoring")]
use std::process::{Command, Stdio};

use anyhow::{bail, Result};
use colored::Colorize;

use crate::ui::{self, box_header, format_num};
use crate::{filters, recordings, store};

struct CmdStats {
    base_cmd: String,
    count: usize,
    total_original: i64,
    total_saved: i64,
    unique_commands: HashMap<String, (usize, i64)>,
}

/// Base command for a Bash event. Prefers the stored `command` field (set at
/// log time); falls back to parsing legacy logs' input_preview, which only works
/// when the preview wasn't truncated before `tool_input.command`.
fn base_command(ev: &store::HookEvent) -> Option<String> {
    if !ev.command.is_empty() {
        return extract_base_from_command(&ev.command);
    }
    extract_base_command(&ev.input_preview)
}

fn extract_base_from_command(cmd: &str) -> Option<String> {
    let eff = filters::get_effective_command(cmd);
    eff.split_whitespace().next().map(str::to_string)
}

fn extract_base_command(input_preview: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(input_preview).ok()?;
    let cmd = v["tool_input"]["command"].as_str()?;
    extract_base_from_command(cmd)
}

fn is_filter_savings_event(e: &store::HookEvent) -> bool {
    matches!(e.tool.as_str(), "Bash" | "PowerShell")
        && matches!(e.phase.as_str(), "post" | "ToolOutputCompressed")
}

#[cfg(feature = "authoring")]
/// Reject command names that aren't plain executable identifiers. `base_cmd`
/// reaches `cmd /C <base_cmd> --help` (Windows shell metacharacter injection),
/// a `<base_cmd>.toml` filename (path traversal), and a git branch / PR head.
/// Allow only a leading alphanumeric followed by `[A-Za-z0-9._-]` — no spaces,
/// no `& | ; > < $ ` ( ) `, no path separators.
fn validate_command_name(cmd: &str) -> Result<()> {
    let mut chars = cmd.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && cmd.len() <= 64;
    if !valid {
        bail!(
            "refusing unsafe command name {cmd:?}: only [A-Za-z0-9._-] (≤64 chars, \
             alphanumeric start) are allowed for filter generation"
        );
    }
    Ok(())
}

fn collect_stats(repo_root: &Path) -> Vec<CmdStats> {
    let mut stats = collect_all_stats(repo_root);
    stats.truncate(20);
    stats
}

/// Every command's stats, biggest waste first, without the top-20 cap.
fn collect_all_stats(repo_root: &Path) -> Vec<CmdStats> {
    let events = store::read_hook_log(repo_root);
    let mut map: HashMap<String, CmdStats> = HashMap::new();
    for ev in events.iter().filter(|e| is_filter_savings_event(e)) {
        if let Some(base) = base_command(ev) {
            let entry = map.entry(base.clone()).or_insert(CmdStats {
                base_cmd: base,
                count: 0,
                total_original: 0,
                total_saved: 0,
                unique_commands: HashMap::new(),
            });
            entry.count += 1;
            entry.total_original += ev.original_estimate;
            entry.total_saved += ev.saved_tokens;

            let full_cmd = if !ev.command.is_empty() {
                ev.command.clone()
            } else {
                "(unknown arguments)".to_string()
            };

            let cmd_entry = entry.unique_commands.entry(full_cmd).or_insert((0, 0));
            cmd_entry.0 += 1;
            cmd_entry.1 += ev.original_estimate - ev.saved_tokens;
        }
    }
    let mut stats: Vec<CmdStats> = map.into_values().collect();
    stats.sort_by_key(|s| -(s.total_original - s.total_saved));
    stats
}

/// A command-by-command hint for the Studio tab: how many tokens it wasted, and
/// whether it already has a filter / any recorded samples. Used to surface the
/// biggest *unfiltered* sinks as filter candidates.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub struct FilterSuggestion {
    pub base_cmd: String,
    pub wasted: i64,
    pub has_recording: bool,
}

/// True when `active` already contains a filter targeting `base`. Mirrors the
/// loose match used by the Studio preview: an exact name, a `match_command` that
/// mentions the base, or a base that extends the filter name (e.g. `cargo-nextest`).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
fn base_has_filter(base: &str, active: &[filters::ActiveFilter]) -> bool {
    active.iter().any(|f| {
        f.name == base
            || mentions_word(&f.filter.match_command, base)
            || extends_name(base, &f.name)
    })
}

/// True when `word` appears in `text` bounded by non-identifier characters, so
/// `go` matches `^go test` but not `cargo`.
fn mentions_word(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// True when `base` is `name` followed by a separator, e.g. `cargo-nextest`
/// extends `cargo`, but `gitleaks` does not extend `git`.
fn extends_name(base: &str, name: &str) -> bool {
    base.strip_prefix(name)
        .is_some_and(|rest| rest.starts_with(['-', '.', '_']))
}

/// Cross the tokens-wasted ranking with the active filters and recordings to
/// surface unfiltered token sinks, biggest waste first. Filtered commands are
/// dropped — they are already handled.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn suggest_filters(
    repo_root: &Path,
    active: &[filters::ActiveFilter],
) -> Vec<FilterSuggestion> {
    // Filter first, then cap: the top-20 waste list includes commands that
    // already have a filter, which would otherwise hide unfiltered sinks.
    collect_all_stats(repo_root)
        .into_iter()
        .filter_map(|s| {
            let wasted = s.total_original - s.total_saved;
            if wasted <= 0 || base_has_filter(&s.base_cmd, active) {
                return None;
            }
            let has_recording = recordings::read_samples(repo_root, &s.base_cmd, 1).is_some();
            Some(FilterSuggestion {
                base_cmd: s.base_cmd,
                wasted,
                has_recording,
            })
        })
        .take(20)
        .collect()
}

pub fn cmd_filter_list(index: Option<usize>, repo_root: &Path) -> Result<()> {
    let stats = collect_stats(repo_root);

    if let Some(idx) = index {
        if idx == 0 || idx > stats.len() {
            bail!(
                "invalid index {} — choose between 1 and {}",
                idx,
                stats.len()
            );
        }
        let s = &stats[idx - 1];
        box_header(&format!("filter · {}", s.base_cmd));
        println!(
            "  wasted {}   ·   {} calls",
            format_num(s.total_original - s.total_saved).red().bold(),
            s.count
        );
        println!("\n  {}", "Top unique invocations:".bold());
        let mut unique: Vec<_> = s.unique_commands.iter().collect();
        unique.sort_by_key(|(_, stats)| -stats.1);
        let rows: Vec<Vec<String>> = unique
            .iter()
            .take(10)
            .map(|(cmd, (count, wasted))| {
                vec![
                    count.to_string(),
                    format_num(*wasted),
                    ui::accent(&truncate(cmd, 56)).to_string(),
                ]
            })
            .collect();
        ui::print_table(&["Calls", "Wasted", "Command"], &rows, &[0, 1]);

        println!(
            "\n  {} build a filter from these:  {}",
            "→".cyan(),
            format!("tokenix filter generate {}", s.base_cmd).green()
        );
        println!();
        return Ok(());
    }

    print_stats_table(&stats);
    println!(
        "  {} drill into one:  {}",
        "→".cyan(),
        "tokenix filter list <#>".green()
    );
    Ok(())
}

pub fn cmd_filter_active() -> Result<()> {
    let filters = filters::load_active_filters();
    if filters.is_empty() {
        println!("{}", "No active filters found.".yellow());
        return Ok(());
    }

    box_header("filter · active output filters");
    let rows: Vec<Vec<String>> = filters
        .into_iter()
        .map(|f| {
            let desc = f.filter.description.unwrap_or_default();
            vec![
                truncate(&f.name, 28),
                f.source.to_string(),
                truncate(&f.filter.match_command, 52),
                truncate(&desc, 42),
            ]
        })
        .collect();
    ui::print_table(
        &["Name", "Source", "Match command", "Description"],
        &rows,
        &[],
    );
    println!();
    Ok(())
}

/// Explain why a shell command will (or will not) be compressed: resolution
/// through the local/user/bundled groups, the effective command and candidates,
/// bypass reasons, and an optional before/after preview from the filter's own
/// embedded sample. Runs nothing.
pub fn cmd_filter_explain(command: &str, json: bool, preview: bool) -> Result<()> {
    let explanation = filters::explain_command(command);
    let preview_sample = if preview {
        explanation.matched.as_ref().and_then(|m| {
            filters::sample_inputs().remove(&m.name).map(|input| {
                let output = filters::apply_filter(&input, &m.filter);
                let before = crate::chunker::count_tokens(&input);
                let after = crate::chunker::count_tokens(&output);
                (before, after, output)
            })
        })
    } else {
        None
    };

    if json {
        let matched = explanation.matched.as_ref().map(|m| {
            serde_json::json!({
                "name": m.name,
                "source": m.source,
                "match_command": m.filter.match_command,
                "description": m.filter.description,
            })
        });
        let mut value = serde_json::json!({
            "command": command,
            "effective_command": explanation.effective_command,
            "candidates": explanation.candidates,
            "bypass": explanation.bypass,
            "untrusted_repo_filters": explanation.untrusted_repo_filters,
            "matched": matched,
        });
        if let Some((before, after, output)) = preview_sample {
            value["preview"] = serde_json::json!({
                "before_tokens": before,
                "after_tokens": after,
                "output": output,
            });
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    ui::box_header("filter · explain");
    ui::kv("Command", command);
    ui::kv("Effective", &explanation.effective_command);
    if let Some(reason) = explanation.bypass {
        ui::kv(
            "Result",
            &format!("pass through ({reason})").yellow().to_string(),
        );
    } else if let Some(m) = &explanation.matched {
        ui::kv("Result", &"matched".green().to_string());
        ui::kv("Filter", &format!("{} [{}]", m.name, m.source));
        ui::kv("Match", &m.filter.match_command);
        if let Some(desc) = &m.filter.description {
            if !desc.is_empty() {
                ui::kv("About", desc);
            }
        }
    } else {
        ui::kv("Result", &"no filter match".yellow().to_string());
    }
    if explanation.untrusted_repo_filters {
        println!(
            "  {} repo-local filters are present but NOT trusted — run `tokenix trust`",
            "!".yellow()
        );
    }
    println!("\n  {} (most specific first)", "Candidates".bold());
    for candidate in &explanation.candidates {
        println!("    {candidate}");
    }
    match (&explanation.matched, preview_sample) {
        (Some(m), Some((before, after, output))) => {
            let pct = if before > 0 {
                (1.0 - after as f64 / before as f64) * 100.0
            } else {
                0.0
            };
            println!("\n  {} (embedded sample for {})", "Preview".bold(), m.name);
            ui::kv(
                "Tokens",
                &format!(
                    "{} → {} ({pct:.1}% saved)",
                    format_num(before as i64),
                    format_num(after as i64)
                ),
            );
            println!("\n{output}");
        }
        (Some(m), None) if preview => {
            println!(
                "\n  Preview: no embedded sample output for filter {}",
                m.name
            );
        }
        _ => {}
    }
    println!();
    Ok(())
}

fn print_stats_table(stats: &[CmdStats]) {
    if stats.is_empty() {
        println!("No Bash hook events found. Run some commands to populate the log.");
        return;
    }
    box_header("filter · commands by tokens wasted");
    let rows: Vec<Vec<String>> = stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            vec![
                (i + 1).to_string(),
                s.base_cmd.clone(),
                s.count.to_string(),
                format_num(s.total_original - s.total_saved),
                format_num(s.total_saved),
            ]
        })
        .collect();
    ui::print_table(
        &["#", "Command", "Calls", "Tokens Wasted", "Tokens Saved"],
        &rows,
        &[0, 2, 3, 4],
    );
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    format!("{}~", s.chars().take(keep).collect::<String>())
}

#[cfg(feature = "authoring")]
pub fn cmd_filter_generate(command: Option<String>, repo_root: &Path) -> Result<()> {
    let base_cmd = match command {
        Some(c) => c,
        None => {
            let stats = collect_stats(repo_root);
            print_stats_table(&stats);
            if stats.is_empty() {
                return Ok(());
            }
            print!("\nSelect command to generate filter (1-{}): ", stats.len());
            io::stdout().flush()?;
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line)?;
            let line = line.trim();
            if line.is_empty() {
                bail!(
                    "Interactive selection unavailable. Specify the command:\n\
                     tokenix filter generate <command>\n\
                     Example: tokenix filter generate cargo"
                );
            }
            let idx: usize = line.parse().unwrap_or(0);
            if idx == 0 || idx > stats.len() {
                bail!("invalid selection");
            }
            stats[idx - 1].base_cmd.clone()
        }
    };

    // Security gate: base_cmd reaches a shell, a filename, and git/PR args.
    validate_command_name(&base_cmd)?;

    box_header(&format!("filter generate · {}", base_cmd));

    // Prefer real outputs captured during a `tokenix filter record` session —
    // they give the AI diverse, realistic noise instead of a single re-run.
    let sample = if let Some((recorded, used)) =
        recordings::read_samples(repo_root, &base_cmd, 64 * 1024)
    {
        println!(
            "  {} using {} recorded sample(s) from `tokenix filter record`",
            "→".cyan(),
            used
        );
        recorded
    } else {
        // No recordings — re-run the latest real invocation from the log, or the
        // base command as-is (NEVER `--help`; it has the wrong noise profile).
        let full_cmd_to_run = find_latest_unfiltered_command(&base_cmd)
            .as_deref()
            .and_then(sample_argv)
            .unwrap_or_else(|| vec![base_cmd.clone()]);
        // A recovered log line is a real past invocation, and re-running it
        // has real side effects — `terraform apply -auto-approve` and
        // `npm publish` both survive `sample_argv`. Ask before executing
        // anything the user did not type in this command.
        let full_cmd_to_run = if full_cmd_to_run.len() > 1 && !confirm_rerun(&full_cmd_to_run)? {
            println!("  {} running `{}` instead", "→".cyan(), base_cmd);
            vec![base_cmd.clone()]
        } else {
            full_cmd_to_run
        };
        println!(
            "  {} running `{}` for sample output...",
            "→".cyan(),
            full_cmd_to_run.join(" ")
        );
        run_command_sample(&full_cmd_to_run)
    };

    // Show preview and let user confirm or replace
    let sample = preview_and_confirm_sample(&base_cmd, sample)?;
    if sample.is_empty() {
        return Ok(());
    }

    // Detect available AI CLIs
    let clis = detect_ai_clis();
    if clis.is_empty() {
        bail!(
            "No AI CLI found. Install one of: claude (Claude Code), gemini, codex\n\
             Claude Code: https://claude.ai/code"
        );
    }

    let chosen_cli = if clis.len() == 1 {
        println!("Using AI CLI: {}", clis[0].0.green());
        clis[0].clone()
    } else {
        println!("\nAvailable AI CLIs:");
        for (i, (name, _)) in clis.iter().enumerate() {
            println!("  [{}] {}", i + 1, name);
        }
        print!("Select CLI (1-{}): ", clis.len());
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        // Empty input picks the first CLI; anything else must be a listed number.
        let choice = line.trim();
        if choice.is_empty() {
            clis[0].clone()
        } else {
            match choice.parse::<usize>() {
                Ok(n) if (1..=clis.len()).contains(&n) => clis[n - 1].clone(),
                _ => bail!(
                    "invalid choice {choice:?}: expected a number from 1 to {}",
                    clis.len()
                ),
            }
        }
    };

    // Build and send prompt
    println!(
        "{} asking {} to generate filter...",
        "→".cyan(),
        chosen_cli.0.green()
    );
    let prompt = filters::build_filter_prompt(&base_cmd, &sample);
    let toml_output = invoke_ai_cli(&chosen_cli.0, &chosen_cli.1, &prompt)?;
    let toml_clean = extract_toml_from_response(&toml_output);

    // Show only the extracted TOML (not AI prose)
    println!("\n{}", "Generated filter:".bold());
    println!("{}", "─".repeat(60));
    println!("{}", toml_clean.cyan());
    println!("{}", "─".repeat(60));

    if toml::from_str::<toml::Value>(&toml_clean).is_err() {
        println!("{} TOML is invalid — edit before saving.", "⚠".yellow());
        println!("  Raw AI response saved to stderr for reference.");
        eprintln!("\n--- raw AI response ---\n{}\n---", toml_output.trim());
    }

    // Confirm save
    print!("\nSave to ~/.tokenix/filters/{}.toml? [Y/n]: ", base_cmd);
    io::stdout().flush()?;
    let mut ans = String::new();
    io::stdin().lock().read_line(&mut ans)?;
    if matches!(ans.trim().to_ascii_lowercase().as_str(), "n" | "no") {
        println!("Discarded.");
        return Ok(());
    }

    let dir = filters::filters_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.toml", base_cmd));
    std::fs::write(&path, toml_clean.trim())?;
    println!("{} Saved to {}", "✓".green(), path.display());

    // Offer PR contribution
    print!("\nContribute this filter to tokenix? [y/N]: ");
    io::stdout().flush()?;
    let mut ans = String::new();
    io::stdin().lock().read_line(&mut ans)?;
    if matches!(ans.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        contribute_filter(&base_cmd, toml_clean.trim());
    }

    Ok(())
}

#[cfg(feature = "authoring")]
fn preview_and_confirm_sample(cmd: &str, sample: String) -> Result<String> {
    let preview_lines: Vec<&str> = sample.lines().take(30).collect();
    println!(
        "\n{} (first 30 lines):",
        format!("Sample output for `{}`", cmd).bold()
    );
    println!("{}", "─".repeat(60));
    for line in &preview_lines {
        println!("{}", line);
    }
    let total = sample.lines().count();
    if total > 30 {
        println!("{}", format!("  ... ({} more lines)", total - 30).dimmed());
    }
    println!("{}", "─".repeat(60));

    print!("\n[U]se this sample  [P]aste your own  [Q]uit: ");
    io::stdout().flush()?;
    let mut ans = String::new();
    io::stdin().lock().read_line(&mut ans)?;
    match ans.trim().to_lowercase().as_str() {
        "u" | "" => Ok(sample),
        "p" => {
            println!(
                "Paste your sample output, then enter a line with just a single dot (.) to finish:"
            );
            let mut pasted = String::new();
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                let line = line?;
                if line.trim() == "." {
                    break;
                }
                pasted.push_str(&line);
                pasted.push('\n');
            }
            Ok(pasted)
        }
        _ => Ok(String::new()),
    }
}

#[cfg(feature = "authoring")]
/// Read the log `compress::log_unfiltered_cmd` writes — the *home* directory,
/// never a repo-local path. A repo-local file would be authored by whatever
/// repository the user happens to be in, and the line it yields is executed.
fn find_latest_unfiltered_command(base_cmd: &str) -> Option<String> {
    let log_path = crate::store::global_dir()?.join("unfiltered_cmds.log");
    if !log_path.exists() {
        return None;
    }

    let content = std::fs::read_to_string(&log_path).ok()?;
    let mut latest_match = None;

    for line in content.lines() {
        let trimmed = line.trim();
        // Match exact command or command with arguments
        if trimmed == base_cmd || trimmed.starts_with(&format!("{} ", base_cmd)) {
            latest_match = Some(trimmed.to_string());
        }
    }

    latest_match
}

#[cfg(feature = "authoring")]
/// Split a logged command line into argv. Returns `None` when the line carries
/// shell metacharacters: those would need a shell to run, and a shell must never
/// see a command line we did not build ourselves.
fn sample_argv(full_cmd: &str) -> Option<Vec<String>> {
    const SHELL_META: &[char] = &[
        '&', '|', ';', '<', '>', '$', '`', '(', ')', '{', '}', '\'', '"', '\n', '\r', '%', '^',
        '*', '?', '~', '!', '#',
    ];
    if full_cmd.contains(SHELL_META) {
        return None;
    }
    let parts: Vec<String> = full_cmd.split_whitespace().map(str::to_string).collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

#[cfg(feature = "authoring")]
/// Confirm before re-executing a command recovered from the unfiltered-command
/// log. Defaults to "no": the safe answer is the bare base command.
fn confirm_rerun(argv: &[String]) -> Result<bool> {
    println!(
        "\n  {} tokenix wants to re-run your last invocation to capture a sample:",
        "?".yellow()
    );
    println!("     {}", argv.join(" ").yellow());
    print!("  Run it? [y/N]: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(feature = "authoring")]
/// Run the sample command directly (no shell): argv elements reach the child
/// verbatim, so nothing in the logged line can be re-interpreted as syntax.
fn run_command_sample(argv: &[String]) -> String {
    let full_cmd = argv.join(" ");
    let Some(program) = resolve_program(&argv[0]) else {
        return format!("(could not run `{}`)", full_cmd);
    };
    let output = program_command(program)
        .args(&argv[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();

    match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let stderr = String::from_utf8_lossy(&o.stderr);
            // Both streams: a command that prints diagnostics to stderr and some
            // results to stdout would otherwise show the AI only half of it.
            let combined = [stdout.as_ref(), stderr.as_ref()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<&str>>()
                .join("\n");
            // Cap at 150 lines
            combined.lines().take(150).collect::<Vec<_>>().join("\n")
        }
        Err(_) => format!("(could not run `{}`)", full_cmd),
    }
}

#[cfg(feature = "authoring")]
/// Returns Vec of (name, invoke_flag) for detected, working AI CLIs.
fn detect_ai_clis() -> Vec<(String, String)> {
    // flag: how to pass the prompt as an argument
    let candidates = [("claude", "-p"), ("gemini", "-p"), ("codex", "-p")];
    let mut found = Vec::new();
    for (name, flag) in candidates {
        if is_cli_available(name) {
            found.push((name.to_string(), flag.to_string()));
        }
    }
    found
}

#[cfg(feature = "authoring")]
/// Probe the CLI by running `--version` — filters out stale shims in PATH.
fn is_cli_available(name: &str) -> bool {
    let Some(program) = resolve_program(name) else {
        return false;
    };
    program_command(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(feature = "authoring")]
/// A `Command` that never searches the current directory for programs the
/// child itself launches (a `.cmd` shim calling `node`, say). Windows-only
/// switch; harmless elsewhere.
fn program_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    cmd
}

#[cfg(feature = "authoring")]
/// PATH lookup that never returns a hit from the current directory. `cmd` and
/// `where` search the cwd before PATH on Windows, so a cloned repo shipping
/// `claude.cmd` would run as soon as `filter generate` probed for the CLI
/// (CWE-427). Relative and empty PATH entries are dropped for the same reason.
fn resolve_in_path(
    name: &str,
    path_var: &std::ffi::OsStr,
    pathext: &[String],
    cwd: Option<&Path>,
) -> Option<std::path::PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let cwd = cwd.and_then(|c| c.canonicalize().ok());
    let lower = name.to_ascii_lowercase();
    let has_ext = pathext
        .iter()
        .any(|e| lower.ends_with(&e.to_ascii_lowercase()));
    let mut names = Vec::new();
    if has_ext {
        names.push(name.to_string());
    } else {
        names.extend(pathext.iter().map(|e| format!("{name}{e}")));
    }
    for dir in std::env::split_paths(path_var) {
        if !dir.is_absolute() {
            continue;
        }
        if let (Some(cwd), Ok(canon)) = (&cwd, dir.canonicalize()) {
            if &canon == cwd {
                continue;
            }
        }
        for n in &names {
            let cand = dir.join(n);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

#[cfg(feature = "authoring")]
pub fn is_gh_available() -> bool {
    is_cli_available("gh")
}

#[cfg(feature = "authoring")]
/// Resolve an executable through PATH/PATHEXT without routing it through
/// `cmd /C`. `cmd` re-parses the joined command line, so `& | > < ^ %` in an
/// argument stay live even when Rust passes that argument as its own argv slot
/// — and the prompt here embeds repo-controlled sample output.
fn resolve_program(name: &str) -> Option<std::path::PathBuf> {
    if !cfg!(windows) {
        return Some(std::path::PathBuf::from(name));
    }
    let pathext: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| e.starts_with('.'))
        .map(str::to_string)
        .collect();
    let path = std::env::var_os("PATH")?;
    resolve_in_path(
        name,
        &path,
        &pathext,
        std::env::current_dir().ok().as_deref(),
    )
}

#[cfg(feature = "authoring")]
fn invoke_ai_cli(name: &str, flag: &str, prompt: &str) -> Result<String> {
    // On Windows these CLIs are usually .cmd/.bat shims, which is why PATHEXT
    // resolution is needed — but resolve the path and spawn it directly instead
    // of handing the whole line to `cmd /C` (see `resolve_program`).
    let program = resolve_program(name)
        .ok_or_else(|| anyhow::anyhow!("could not resolve {} on PATH", name))?;
    let mut cmd = program_command(program);
    cmd.args([flag, prompt]);
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("failed to start {}: {}", name, e))?;

    let output = child.wait_with_output()?;
    if output.stdout.is_empty() {
        bail!("{} returned no output", name);
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(feature = "authoring")]
/// Extract TOML from AI response — handles prose + fences, partial fences, bare TOML.
fn extract_toml_from_response(s: &str) -> String {
    // 1. Find ```toml...``` block anywhere (AI often wraps in markdown)
    if let Some(start) = s.find("```toml") {
        let after = &s[start + 7..];
        let body_start = after.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after[body_start..];
        let end = body.find("```").unwrap_or(body.len());
        return body[..end].trim().to_string();
    }

    // 2. Find ``` block that contains a [filters. section
    if let Some(start) = s.find("```\n") {
        let after = &s[start + 4..];
        let end = after.find("```").unwrap_or(after.len());
        let candidate = after[..end].trim().to_string();
        if candidate.contains("[filters.") {
            return candidate;
        }
    }

    // 3. Find bare [filters. section — skip any leading prose
    if let Some(start) = s.find("[filters.") {
        return s[start..].trim().to_string();
    }

    s.trim().to_string()
}

#[cfg(feature = "authoring")]
fn contribute_filter(cmd: &str, toml_content: &str) {
    if !is_gh_available() {
        println!("{} gh CLI not found — manual steps:", "⚠".yellow());
        print_contribution_instructions(cmd, toml_content);
        return;
    }
    if let Err(e) = create_pr(cmd, toml_content) {
        println!("{} PR failed: {} — manual steps:", "⚠".yellow(), e);
        print_contribution_instructions(cmd, toml_content);
    }
}

#[cfg(feature = "authoring")]
fn create_pr(cmd: &str, toml_content: &str) -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("tokenix-filter-{}", cmd));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;

    println!("{} forking juninmd/tokenix...", "→".cyan());
    gh_run(&["repo", "fork", "juninmd/tokenix", "--clone"], &tmp)?;

    let repo = tmp.join("tokenix");
    let branch = format!("filter-{}", cmd);

    git_run(&["-C", repo.to_str().unwrap(), "checkout", "-b", &branch])?;

    let filters_dir = repo.join("filters");
    std::fs::create_dir_all(&filters_dir)?;
    std::fs::write(filters_dir.join(format!("{}.toml", cmd)), toml_content)?;

    git_run(&[
        "-C",
        repo.to_str().unwrap(),
        "add",
        &format!("filters/{}.toml", cmd),
    ])?;
    git_run(&[
        "-C",
        repo.to_str().unwrap(),
        "commit",
        "-m",
        &format!("filter: add {} filter", cmd),
    ])?;
    git_run(&["-C", repo.to_str().unwrap(), "push", "origin", &branch])?;

    println!("{} creating PR...", "→".cyan());
    let title = format!("filter: add {} filter", cmd);
    let body = format!(
        "New community filter for `{cmd}`.\n\nGenerated by `tokenix filter generate {cmd}`.\n\n```toml\n{toml_content}\n```\n"
    );
    gh_run(
        &[
            "pr",
            "create",
            "--repo",
            "juninmd/tokenix",
            "--title",
            &title,
            "--body",
            &body,
            "--base",
            "main",
            "--head",
            &branch,
        ],
        &repo,
    )?;

    println!(
        "{} PR created at github.com/juninmd/tokenix/pulls",
        "✓".green()
    );
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[cfg(feature = "authoring")]
/// Run a `gh` subcommand, optionally in a working directory.
fn gh_run(args: &[&str], cwd: &std::path::Path) -> Result<()> {
    // Direct spawn, not `cmd /C`: the PR body carries AI-generated TOML built
    // from repo-controlled sample output.
    let program =
        resolve_program("gh").ok_or_else(|| anyhow::anyhow!("could not resolve gh on PATH"))?;
    let ok = program_command(program)
        .args(args)
        .current_dir(cwd)
        .status()?;
    if ok.success() {
        Ok(())
    } else {
        bail!("gh {:?} failed", args)
    }
}

#[cfg(feature = "authoring")]
/// Run a `git` subcommand (no working-dir needed; uses -C flag instead).
fn git_run(args: &[&str]) -> Result<()> {
    let program =
        resolve_program("git").ok_or_else(|| anyhow::anyhow!("could not resolve git on PATH"))?;
    let ok = program_command(program).args(args).status()?;
    if ok.success() {
        Ok(())
    } else {
        bail!("git {:?} failed", args)
    }
}

#[cfg(feature = "authoring")]
fn print_contribution_instructions(cmd: &str, toml_content: &str) {
    println!("  1. Fork https://github.com/juninmd/tokenix");
    println!("  2. Create file: filters/{}.toml", cmd);
    println!("{}", "─".repeat(60));
    println!("{}", toml_content);
    println!("{}", "─".repeat(60));
    println!("  3. PR title: \"filter: add {} filter\"", cmd);
}

#[cfg(feature = "authoring")]
pub fn cmd_filter_record_start(command: Option<String>, repo_root: &Path) -> Result<()> {
    if recordings::is_active(repo_root) {
        println!(
            "{} A recording session is already running. Stop it first with \
             `tokenix filter record stop`.",
            "⚠".yellow()
        );
        return Ok(());
    }
    if let Some(c) = &command {
        validate_command_name(c)?;
    }
    let session = recordings::start(repo_root, command)?;
    let scope = match &session.command {
        Some(c) => format!("`{}`", c).bold().to_string(),
        None => "all commands".bold().to_string(),
    };

    box_header("filter record · started");
    println!("  {} capturing {} output", "●".green(), scope);
    println!("  {} {}", "into".dimmed(), ".tokenix/recordings".cyan());
    println!("\n  Run your commands as usual, then finish with:");
    println!("    {}", "tokenix filter record stop".green());
    println!();
    Ok(())
}

#[cfg(feature = "authoring")]
pub fn cmd_filter_record_stop(repo_root: &Path) -> Result<()> {
    if !recordings::is_active(repo_root) {
        println!("{} No active recording session.", "⚠".yellow());
        return Ok(());
    }
    let econ = recordings::economy(repo_root);
    recordings::stop(repo_root)?;

    box_header("filter record · stopped");
    if econ.is_empty() {
        println!("  {} No command output was captured.", "⚠".yellow());
        println!(
            "  {}",
            "Did the recorded commands produce output? Is the hook installed?".dimmed()
        );
        println!();
        return Ok(());
    }

    print_economy_table(&econ);

    // Recommend the command with the most absolute token waste that lacks a
    // matching filter — that is where a freshly generated filter pays off most.
    let target = econ
        .iter()
        .find(|e| !e.matched)
        .or_else(|| econ.first())
        .unwrap();
    println!(
        "\n  {} turn the biggest win into a filter:  {}",
        "→".cyan(),
        format!("tokenix filter generate {}", target.command).green()
    );
    println!();
    Ok(())
}

#[cfg(feature = "authoring")]
/// Visualize captured-command token economy: a per-command bar of how much the
/// matching bundled filter would compress the recorded output, plus a total.
fn print_economy_table(econ: &[recordings::Economy]) {
    let raw_total: usize = econ.iter().map(|e| e.raw_tokens).sum();
    let out_total: usize = econ.iter().map(|e| e.filtered_tokens).sum();
    let total_pct = if raw_total == 0 {
        0.0
    } else {
        (raw_total.saturating_sub(out_total) as f64 / raw_total as f64) * 100.0
    };

    println!(
        "  {:<18} {:>5} {:>9} {:>8}  {}",
        "Command".bold(),
        "Caps".bold(),
        "Tokens".bold(),
        "Saved".bold(),
        "Compression".bold()
    );
    println!("  {}", "─".repeat(64).bright_black());
    for e in econ {
        let pct = e.saved_pct();
        let bar = savings_bar(pct);
        let saved_cell = if e.matched {
            format!("{:>3.0}%", pct)
        } else {
            "  —".to_string()
        };
        let saved_colored = if !e.matched {
            saved_cell.dimmed().to_string()
        } else if pct >= 70.0 {
            saved_cell.green().to_string()
        } else if pct >= 40.0 {
            saved_cell.yellow().to_string()
        } else {
            saved_cell.red().to_string()
        };
        let tokens_cell = format!("{}→{}", e.raw_tokens, e.filtered_tokens);
        println!(
            "  {:<18} {:>5} {:>9} {:>8}  {}",
            truncate(&e.command, 18),
            e.captures,
            tokens_cell,
            saved_colored,
            bar
        );
    }
    println!("  {}", "─".repeat(64).bright_black());
    println!(
        "  {:<18} {:>5} {:>9} {:>8}",
        "TOTAL".bold(),
        econ.iter().map(|e| e.captures).sum::<usize>(),
        format!("{}→{}", raw_total, out_total),
        format!("{:>3.0}%", total_pct).green().bold(),
    );
    if econ.iter().any(|e| !e.matched) {
        println!(
            "\n  {} dash = no bundled filter yet — best candidates to generate.",
            "—".dimmed()
        );
    }
}

#[cfg(feature = "authoring")]
/// 12-cell bar visualizing percent compression. Filled cells scale with pct.
fn savings_bar(pct: f64) -> String {
    const WIDTH: usize = 12;
    let filled = ((pct / 100.0) * WIDTH as f64)
        .round()
        .clamp(0.0, WIDTH as f64) as usize;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(WIDTH - filled));
    if pct >= 70.0 {
        bar.green().to_string()
    } else if pct >= 40.0 {
        bar.yellow().to_string()
    } else {
        bar.bright_black().to_string()
    }
}

#[cfg(feature = "authoring")]
pub fn cmd_filter_record_status(repo_root: &Path) -> Result<()> {
    match recordings::active_session(repo_root) {
        Some(s) => {
            let scope = match &s.command {
                Some(c) => format!("`{}`", c).bold().to_string(),
                None => "all commands".bold().to_string(),
            };
            box_header("filter record · active");
            println!("  {} recording {}", "●".green(), scope);
        }
        None => {
            box_header("filter record · idle");
            println!(
                "  {} no active session — start one with `tokenix filter record start`",
                "○".yellow()
            );
        }
    }

    let econ = recordings::economy(repo_root);
    if !econ.is_empty() {
        println!("\n  {}", "Captured so far — filter preview:".bold());
        print_economy_table(&econ);
    }
    println!();
    Ok(())
}

// ---------------------------------------------------------------------------
// `tokenix filter verify` — run user/project filters' embedded golden tests
// through the real apply_filter pipeline from the installed binary, so filter
// authors don't need the repo + cargo toolchain to validate their TOMLs.
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct VerifyCase {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    command: Option<String>,
    input: String,
    expected: String,
}

#[derive(serde::Deserialize)]
struct VerifyFile {
    #[serde(default)]
    filters: HashMap<String, filters::FilterDef>,
    #[serde(default)]
    tests: HashMap<String, Vec<VerifyCase>>,
}

fn verify_sources() -> Vec<(String, std::path::PathBuf)> {
    let mut sources = Vec::new();
    let user_dir = filters::filters_dir();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = store::find_project_root(&cwd);
    // Every other consumer of repo-local filters checks the trust gate first
    // (`filters::load_local_filters_named`, `filters::sample_inputs`). Verify
    // did not, so an untrusted clone's regexes ran and its chosen `expected` /
    // `on_empty` strings were printed as tool output.
    let mut dirs = vec![("user", user_dir)];
    if filters::repo_inputs_trusted(&root) {
        dirs.push(("project", root.join(".tokenix").join("filters")));
    } else {
        eprintln!(
            "{} skipping repo-local filters: not trusted — run `tokenix trust` to include them",
            "warning:".yellow()
        );
    }
    for (label, dir) in dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                    sources.push((label.to_string(), path));
                }
            }
        }
    }
    sources
}

pub fn cmd_filter_verify(only: Option<&str>, require_all: bool) -> Result<()> {
    box_header("filter · verify user/project filters");
    let sources = verify_sources();
    if sources.is_empty() {
        println!("{}", "No user or project filter files found.".yellow());
        return Ok(());
    }

    let (mut passed, mut failed, mut untested) = (0usize, 0usize, Vec::new());
    let mut matched = 0usize;
    for (label, path) in sources {
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                failed += 1;
                println!("  {} {} — cannot read: {e}", "✗".red(), path.display());
                continue;
            }
        };
        let file: VerifyFile = match toml::from_str(&content) {
            Ok(f) => f,
            Err(e) => {
                failed += 1;
                println!("  {} {} — invalid TOML: {e}", "✗".red(), path.display());
                continue;
            }
        };
        for (name, def) in &file.filters {
            if only.is_some_and(|o| o != name) {
                continue;
            }
            matched += 1;
            let cases = file.tests.get(name).map(Vec::as_slice).unwrap_or(&[]);
            if cases.is_empty() {
                untested.push(format!("{name} ({label})"));
                continue;
            }
            for (i, case) in cases.iter().enumerate() {
                let case_name = case
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("case {}", i + 1));
                if let Some(cmd) = &case.command {
                    let one = [def.clone()];
                    if filters::find_filter(cmd, &one).is_none() {
                        failed += 1;
                        println!(
                            "  {} {name} / {case_name}: command {cmd:?} does not match match_command",
                            "✗".red()
                        );
                        continue;
                    }
                }
                let actual = filters::apply_filter(&case.input, def);
                if actual == case.expected {
                    passed += 1;
                } else {
                    failed += 1;
                    println!("  {} {name} / {case_name} ({label})", "✗".red());
                    println!("    expected: {:?}", case.expected);
                    println!("    actual:   {actual:?}");
                }
            }
        }
    }

    if let Some(o) = only {
        if matched == 0 {
            println!(
                "  {} no filter named {o:?} in the user or project filter files",
                "✗".red()
            );
            std::process::exit(1);
        }
    }

    println!(
        "\n  {passed} passed · {failed} failed · {} filter(s) without tests",
        untested.len()
    );
    for name in &untested {
        println!("  {} no [[tests]]: {name}", "!".yellow());
    }
    if failed > 0 || (require_all && !untested.is_empty()) {
        std::process::exit(1);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `tokenix trust` / `untrust` — SHA-256 gate for repo-controlled inputs.
// ---------------------------------------------------------------------------

pub fn cmd_trust(status_only: bool) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = store::find_project_root(&cwd);
    let hashes = filters::repo_input_hashes(&root);
    if hashes.is_empty() {
        println!("No repo-controlled tokenix inputs found — nothing to trust.");
        println!("  (looked for .tokenix/filters/*.toml, .mcp.json, opencode.json, opencode.jsonc, .vscode/mcp.json)");
        return Ok(());
    }
    let trusted = filters::repo_inputs_trusted(&root);
    if status_only {
        for name in hashes.keys() {
            println!("  {name}");
        }
        println!(
            "\n  {} file(s) — {}",
            hashes.len(),
            if trusted {
                "trusted (applied)".green().to_string()
            } else {
                "NOT trusted (skipped) — run `tokenix trust`"
                    .yellow()
                    .to_string()
            }
        );
        return Ok(());
    }
    let count = filters::set_repo_inputs_trust(&root, true)?;
    println!(
        "{} Trusted {count} repo-controlled input file(s) for {}",
        "✓".green(),
        root.display()
    );
    println!("  Any edit to these files revokes trust until you run `tokenix trust` again.");
    Ok(())
}

pub fn cmd_untrust() -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = store::find_project_root(&cwd);
    let count = filters::set_repo_inputs_trust(&root, false)?;
    if count == 0 {
        println!("No trust entry for {}", root.display());
    } else {
        println!(
            "{} Revoked trust for {count} repo input file(s) — they will be skipped.",
            "✓".green()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "authoring")]
    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tokenix-cwd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(feature = "authoring")]
    #[test]
    fn command_sample_keeps_both_stdout_and_stderr() {
        let argv: Vec<String> = ["sh", "-c", "echo out-line; echo err-line >&2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let sample = run_command_sample(&argv);
        assert!(sample.contains("out-line"), "{sample}");
        assert!(sample.contains("err-line"), "{sample}");
    }

    #[cfg(feature = "authoring")]
    #[test]
    fn resolve_in_path_skips_cwd_and_relative_entries_but_finds_path_copy() {
        let cwd = scratch("cwd");
        let bin = scratch("bin");
        std::fs::write(cwd.join("zzcli.cmd"), "@echo pwned").unwrap();
        let ext = vec![".cmd".to_string()];
        let path = std::env::join_paths([cwd.clone(), std::path::PathBuf::from("."), bin.clone()])
            .unwrap();

        // Only the cwd copy exists: nothing may resolve.
        assert_eq!(resolve_in_path("zzcli", &path, &ext, Some(&cwd)), None);

        // A PATH copy still resolves, and wins over the cwd one.
        std::fs::write(bin.join("zzcli.cmd"), "@echo ok").unwrap();
        assert_eq!(
            resolve_in_path("zzcli", &path, &ext, Some(&cwd)),
            Some(bin.join("zzcli.cmd"))
        );
        assert_eq!(
            resolve_in_path("zzcli.cmd", &path, &ext, Some(&cwd)),
            Some(bin.join("zzcli.cmd"))
        );
        assert_eq!(resolve_in_path(".\\zzcli", &path, &ext, Some(&cwd)), None);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&bin);
    }

    #[cfg(all(windows, feature = "authoring"))]
    #[test]
    fn resolve_program_ignores_cwd_shim_on_windows() {
        // Synthetic shim in a dir that is not the process cwd but is on PATH
        // only via `resolve_in_path`'s cwd argument; guards the real wiring.
        let cwd = scratch("win");
        std::fs::write(cwd.join("zzcli.bat"), "@echo pwned").unwrap();
        let ext = vec![".BAT".to_string()];
        let path = std::env::join_paths([cwd.clone()]).unwrap();
        assert_eq!(resolve_in_path("zzcli", &path, &ext, Some(&cwd)), None);
        assert!(resolve_program("zzcli-does-not-exist").is_none());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[cfg(feature = "authoring")]
    #[test]
    fn validate_command_name_accepts_real_commands() {
        for ok in [
            "cargo",
            "npm",
            "git",
            "uv",
            "docker-compose",
            "go.test",
            "a",
        ] {
            assert!(validate_command_name(ok).is_ok(), "{ok} should be allowed");
        }
    }

    fn ev(command: &str, input_preview: &str) -> store::HookEvent {
        store::HookEvent {
            ts: 0.0,
            tool: "Bash".to_string(),
            action: "intercepted".to_string(),
            reason: String::new(),
            saved_tokens: 0,
            actual_tokens: 0,
            original_estimate: 0,
            input_preview: input_preview.to_string(),
            phase: "post".to_string(),
            command: command.to_string(),
        }
    }

    #[test]
    fn base_command_prefers_stored_command_field() {
        // The real Claude payload front-loads session_id/cwd, so input_preview is
        // truncated before tool_input.command — the stored field must win.
        let truncated = r#"{"session_id":"abc","transcript_path":"x","cwd":"y","#;
        assert_eq!(
            base_command(&ev("cargo build --release", truncated)),
            Some("cargo".to_string())
        );
    }

    #[test]
    fn base_command_falls_back_to_legacy_preview() {
        let legacy = r#"{"tool_input":{"command":"git status"}}"#;
        assert_eq!(base_command(&ev("", legacy)), Some("git".to_string()));
    }

    #[test]
    fn base_command_unwraps_cd_prefix() {
        assert_eq!(
            base_command(&ev("cd /app && cargo test", "")),
            Some("cargo".to_string())
        );
        assert_eq!(
            base_command(&ev("Set-Location D:/app; git diff", "")),
            Some("git".to_string())
        );
    }

    #[test]
    fn filter_stats_accept_current_power_shell_compression_events() {
        let mut current = ev("git status", "");
        current.tool = "PowerShell".to_string();
        current.phase = "ToolOutputCompressed".to_string();
        assert!(is_filter_savings_event(&current));

        let mut rewrite_marker = ev("git status", "");
        rewrite_marker.phase = "pre".to_string();
        assert!(!is_filter_savings_event(&rewrite_marker));
    }

    #[cfg(feature = "authoring")]
    #[test]
    fn validate_command_name_rejects_injection_and_traversal() {
        for bad in [
            "cargo & calc",     // command chaining
            "foo|bar",          // pipe
            "rm;ls",            // semicolon
            "$(whoami)",        // substitution
            "../../etc/passwd", // path traversal
            "a/b",              // path separator
            "-rf",              // leading dash (flag injection)
            "",                 // empty
            "foo bar",          // space
        ] {
            assert!(
                validate_command_name(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    fn active(name: &str, match_command: &str) -> filters::ActiveFilter {
        let filter: filters::FilterDef =
            toml::from_str(&format!("match_command = {match_command:?}")).unwrap();
        filters::ActiveFilter {
            name: name.to_string(),
            source: "test",
            filter,
        }
    }

    fn temp_repo(sub: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let p = std::env::temp_dir()
            .join("tokenix_test_cmdfilter")
            .join(format!("{}_{}_{}", sub, std::process::id(), unique));
        let _ = std::fs::remove_dir_all(&p);
        let _ = std::fs::create_dir_all(&p);
        p
    }

    fn savings_event(command: &str, original: i64, saved: i64) -> store::HookEvent {
        store::HookEvent {
            ts: 0.0,
            tool: "Bash".to_string(),
            action: "intercepted".to_string(),
            phase: "post".to_string(),
            reason: String::new(),
            saved_tokens: saved,
            actual_tokens: original - saved,
            original_estimate: original,
            input_preview: String::new(),
            command: command.to_string(),
        }
    }

    #[test]
    fn suggest_filters_ranks_unfiltered_sinks_by_waste() {
        let repo = temp_repo("suggest");
        // cargo wastes more than npm; both currently unfiltered.
        store::log_hook_event(&repo, &savings_event("cargo build --release", 1000, 200)).unwrap();
        store::log_hook_event(&repo, &savings_event("npm install --no-audit", 400, 100)).unwrap();

        // No active filters → both surface, biggest waste first.
        let none: Vec<filters::ActiveFilter> = vec![];
        let ranked = suggest_filters(&repo, &none);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].base_cmd, "cargo");
        assert_eq!(ranked[0].wasted, 800);
        assert_eq!(ranked[1].base_cmd, "npm");
        assert_eq!(ranked[1].wasted, 300);

        // A cargo filter already exists → cargo is dropped, only npm remains.
        let active = vec![active("cargo", "^cargo")];
        let ranked = suggest_filters(&repo, &active);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].base_cmd, "npm");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn base_has_filter_matches_name_or_command_but_not_strangers() {
        // a substring of a longer word is not the same command
        let cargo_only = vec![active("cargo", "^cargo")];
        let git_only = vec![active("git", "^git status")];
        assert!(!base_has_filter("go", &cargo_only));
        assert!(!base_has_filter("gitleaks", &git_only));

        let active = vec![active("cargo", "^cargo"), active("x", "^npm test")];
        // exact filter name
        assert!(base_has_filter("cargo", &active));
        // base mentioned in another filter's match_command
        assert!(base_has_filter("npm", &active));
        // base that extends a filter name (e.g. cargo-nextest)
        assert!(base_has_filter("cargo-nextest", &active));
        // unrelated command — no filter
        assert!(!base_has_filter("pytest", &active));
    }
}
