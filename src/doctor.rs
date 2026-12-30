use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use colored::Colorize;
use serde_json::json;

use crate::filters::{self, FilterDef};
use crate::harness::{self, Agent, Finding, Setup};
use crate::ui::{kv, section};

/// One user or repo filter file, as the filter loader reads it.
struct FilterFile {
    path: PathBuf,
    /// `Err` holds why the whole file is skipped.
    filters: Result<Vec<(String, FilterDef)>, String>,
}

impl FilterFile {
    fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// Every problem in the file, as `filter: what is wrong`.
    fn issues(&self) -> Vec<String> {
        match &self.filters {
            Err(e) => vec![format!("skipped, invalid TOML: {e}")],
            Ok(defs) => defs
                .iter()
                .flat_map(|(name, def)| {
                    filters::semantic_filter_issues(def)
                        .into_iter()
                        .chain(filters::regex_issues(def))
                        .map(move |issue| format!("{name}: {issue}"))
                })
                .collect(),
        }
    }

    /// The file only gets in the way: a rule in it can never compile, and every
    /// filter it defines has a bundled one with the same name that works.
    fn is_stale_override(&self, bundled: &[(String, FilterDef)]) -> bool {
        let Ok(defs) = &self.filters else {
            return false; // skipped as a whole, so it overrides nothing
        };
        defs.iter()
            .any(|(_, def)| !filters::regex_issues(def).is_empty())
            && defs.iter().all(|(name, _)| {
                bundled
                    .iter()
                    .any(|(b, def)| b == name && filters::regex_issues(def).is_empty())
            })
    }
}

/// The `*.toml` files of a filters directory, sorted by name.
fn filter_files(dir: &Path) -> Vec<FilterFile> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| FilterFile {
            filters: std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|c| filters::parse_filter_file(&c).map_err(|e| e.message().to_string())),
            path,
        })
        .collect()
}

/// Rename `path` to the first free `<name>.bak`, `<name>.bak2`, … next to it.
fn set_aside(path: &Path) -> Result<PathBuf> {
    let candidate = |n: usize| {
        let suffix = if n == 1 { String::new() } else { n.to_string() };
        PathBuf::from(format!("{}.bak{suffix}", path.display()))
    };
    let backup = (1..)
        .map(candidate)
        .find(|p| !p.exists())
        .expect("an unbounded range has a free name");
    std::fs::rename(path, &backup).with_context(|| format!("cannot rename {}", path.display()))?;
    Ok(backup)
}

/// The setups of the agents this user has, with what each one sends on every request.
fn agent_setups() -> Vec<(Agent, Setup)> {
    let Some(env) = std::env::current_dir()
        .ok()
        .and_then(|cwd| harness::Env::current(&cwd))
    else {
        return Vec::new();
    };
    Agent::all()
        .into_iter()
        .filter(|agent| env.uses(*agent))
        .map(|agent| (agent, harness::inspect(agent, &env)))
        .filter(|(_, setup)| !setup.is_empty() || !setup.findings.is_empty())
        .collect()
}

/// `tokenix doctor --json` — the agent setups for a script or an agent to act on.
pub fn run_json() -> Result<()> {
    let agents: Vec<_> = agent_setups()
        .iter()
        .map(|(agent, setup)| {
            let findings: Vec<_> = setup
                .findings
                .iter()
                .map(|f| json!({"message": f.message, "fix": f.fix, "saves_tokens": f.saves}))
                .collect();
            let skills: Vec<_> = setup
                .skills
                .iter()
                .map(|s| {
                    json!({"name": s.name, "path": s.path.to_string_lossy(),
                        "listing_tokens": s.listing, "body_tokens": s.body})
                })
                .collect();
            let files: Vec<_> = setup
                .instructions
                .iter()
                .map(|i| json!({"path": i.path.to_string_lossy(), "tokens": i.tokens}))
                .collect();
            json!({
                "agent": agent.key(),
                "tokens_per_request": setup.always_on(),
                "instruction_files": files,
                "skill_listing_tokens": setup.listing_tokens(),
                "skill_listing_budget": setup.budget,
                "skills": skills,
                "hooks": setup.hook_count(),
                "findings": findings,
            })
        })
        .collect();
    let out = json!({"version": env!("CARGO_PKG_VERSION"), "agents": agents});
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn print_agents() {
    section("Agents");
    let setups = agent_setups();
    if setups.is_empty() {
        kv("setup", "no agent configuration found");
    }
    for (agent, setup) in &setups {
        kv(
            agent.label(),
            &format!(
                "~{} tok in every request · {} instruction file(s) ~{} · {} skill(s) ~{} · {} hook(s)",
                setup.always_on(),
                setup.instructions.len(),
                setup.instruction_tokens(),
                setup.skills.len(),
                setup.listing_tokens(),
                setup.hook_count()
            ),
        );
        for Finding {
            message,
            fix,
            saves,
        } in &setup.findings
        {
            let saves = match saves {
                0 => String::new(),
                n => format!(" (~{n} tok per request)"),
            };
            println!("    {} {message}{}", "!".yellow(), saves.bold());
            println!("      {} {fix}", "→".dimmed());
        }
    }
    println!();
}

/// `tokenix doctor` — diagnose the install: bundled and user filters, what each
/// agent loads into every request, and any active recording session. Read-only unless `fix` is set.
pub fn run_doctor(fix: bool) -> Result<()> {
    println!();
    println!("{}", "tokenix doctor".bold());
    println!("{}", "  environment diagnostics".dimmed());
    println!();

    section("Build");
    kv("version", env!("CARGO_PKG_VERSION"));
    println!();

    section("Filters");
    let bundled = filters::load_bundled_filters_named();
    let cases = filters::bundled_test_case_count();
    kv(
        "bundled",
        &format!("{} filters · {cases} embedded golden cases", bundled.len()),
    );
    let root = std::env::current_dir().map(|cwd| crate::store::find_project_root(&cwd));
    let trusted = root.as_ref().is_ok_and(|r| filters::repo_inputs_trusted(r));
    let mut files = filter_files(&filters::filters_dir());
    let local_dir = filters::local_filters_dir();
    let local = filter_files(&local_dir);
    if trusted {
        files.extend(local);
    } else if !local.is_empty() {
        kv(
            "repo filters",
            &format!(
                "{} file(s) not in use — review them, then `tokenix trust`",
                local.len()
            ),
        );
    }

    let (mut issue_count, mut stale) = (0usize, Vec::new());
    for file in &files {
        let issues = file.issues();
        for issue in &issues {
            kv(&file.name(), issue);
        }
        issue_count += issues.len();
        if file.is_stale_override(&bundled) {
            stale.push(file);
        }
    }
    if issue_count == 0 {
        let loaded: usize = files.iter().flat_map(|f| &f.filters).map(Vec::len).sum();
        kv(
            "user/local filters",
            &format!("{loaded} loaded, no config issues"),
        );
    }
    let mut failed = 0usize;
    for file in &stale {
        if !fix {
            kv(
                "fix",
                &format!(
                    "`tokenix doctor --fix` sets {} aside; the bundled filter works",
                    file.name()
                ),
            );
            continue;
        }
        match set_aside(&file.path) {
            Ok(backup) => {
                let name = backup.file_name().unwrap_or_default().to_string_lossy();
                kv(
                    "fixed",
                    &format!("{} → {name}; the bundled filter is back", file.name()),
                );
            }
            Err(e) => {
                failed += 1;
                kv("not fixed", &format!("{e:#}"));
            }
        }
    }
    // Trust covers an exact set of files. Moving one is a change to that set, and
    // approving it again is the user's call.
    if fix && stale.iter().any(|f| f.path.starts_with(&local_dir)) {
        kv(
            "repo filters",
            "changed — run `tokenix trust` to approve the ones left",
        );
    }
    println!();

    print_agents();

    section("Recordings");
    match root {
        Ok(root) => {
            if crate::recordings::is_active(&root) {
                let summary = crate::recordings::summary(&root);
                let captures: usize = summary.iter().map(|(_, n, _)| n).sum();
                let bytes: u64 = summary.iter().map(|(_, _, b)| b).sum();
                kv(
                    "session",
                    &format!(
                        "● active — {} command(s), {} capture(s), {:.0} KB",
                        summary.len(),
                        captures,
                        bytes as f64 / 1024.0
                    ),
                );
                kv("stop with", "tokenix filter record stop");
            } else {
                kv("session", "none — start with `tokenix filter record start`");
            }
        }
        Err(_) => kv("session", "unknown (no working directory)"),
    }
    println!();

    if failed > 0 {
        bail!("{failed} filter file(s) could not be set aside");
    }
    Ok(())
}
