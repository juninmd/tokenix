//! What each coding agent puts in the prompt before the user types anything:
//! instruction files, the skill listing and hooks.
//!
//! `doctor` prints the findings and `prompt-audit` adds the totals to the MCP
//! weight, so the loading rules of every agent live here and nowhere else. They
//! follow each agent's published behaviour; docs/ARCHITECTURE.md has the table.
//! Everything is read from disk: nothing is spawned and no file is changed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;
use walkdir::WalkDir;

use crate::chunker::count_tokens;

/// Listing budgets are a share of the context window, and no config file states
/// the window. Without `TOKENIX_CONTEXT_WINDOW`, a listing is compared with this
/// one, where it overflows first, and the report says so.
const SMALL_WINDOW: usize = 200_000;
/// Claude Code cuts `description` + `when_to_use` here (`skillListingMaxDescChars`).
const CLAUDE_DESC_CHARS: usize = 1_536;
/// Claude Code's documented target for one CLAUDE.md.
const CLAUDE_MD_LINES: usize = 200;
/// After a compaction Claude Code keeps this much of an invoked skill.
const HEAVY_SKILL_TOKENS: usize = 5_000;
/// Codex stops reading project instructions here (`project_doc_max_bytes`).
const CODEX_DOC_BYTES: usize = 32 * 1024;
/// `@path` imports are followed this deep.
const IMPORT_HOPS: usize = 4;
/// Repeated text below this is not worth a line in the report.
const MIN_REPEATED_TOKENS: usize = 100;
/// A skill is called unused only with at least this many sessions to look at.
#[cfg(feature = "forensics")]
const MIN_SESSIONS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    Codex,
    Copilot,
    OpenCode,
    Antigravity,
}

impl Agent {
    pub fn all() -> [Agent; 5] {
        [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Copilot,
            Agent::OpenCode,
            Agent::Antigravity,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Copilot => "Copilot",
            Agent::OpenCode => "OpenCode",
            Agent::Antigravity => "Antigravity",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude-code",
            Agent::Codex => "codex",
            Agent::Copilot => "copilot",
            Agent::OpenCode => "opencode",
            Agent::Antigravity => "antigravity",
        }
    }
}

/// Where to look. Built from the environment once, so tests can point it elsewhere.
pub struct Env {
    pub cwd: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub copilot: PathBuf,
    pub opencode: PathBuf,
    /// `TOKENIX_CONTEXT_WINDOW`, in tokens.
    pub window: Option<usize>,
    /// `ENABLE_TOOL_SEARCH` and friends, as the shell exports them.
    pub vars: HashMap<String, String>,
}

impl Env {
    pub fn current(cwd: &Path) -> Option<Env> {
        let home = dirs::home_dir()?;
        let dir = |var: &str, default: &str| match std::env::var_os(var) {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => home.join(default),
        };
        let xdg = std::env::var_os("XDG_CONFIG_HOME");
        Some(Env {
            root: crate::find_repo_root(cwd),
            cwd: cwd.to_path_buf(),
            claude: dir("CLAUDE_CONFIG_DIR", ".claude"),
            codex: dir("CODEX_HOME", ".codex"),
            copilot: dir("COPILOT_HOME", ".copilot"),
            opencode: crate::opencode_global_dir_with(xdg.as_deref().map(Path::new), &home),
            window: std::env::var("TOKENIX_CONTEXT_WINDOW")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|w| *w > 0),
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            home,
        })
    }

    /// The agent left a config directory in this user's home.
    pub fn uses(&self, agent: Agent) -> bool {
        match agent {
            Agent::ClaudeCode => self.claude.is_dir(),
            Agent::Codex => self.codex.is_dir(),
            Agent::Copilot => self.copilot.is_dir(),
            Agent::OpenCode => self.opencode.is_dir(),
            Agent::Antigravity => self.home.join(".gemini").is_dir(),
        }
    }

    /// The working directory and its parents, nearest first, ending at `last`.
    fn up_to<'a>(&'a self, last: &'a Path) -> impl Iterator<Item = &'a Path> {
        let mut done = false;
        self.cwd.ancestors().take_while(move |dir| {
            let take = !done;
            done |= *dir == last;
            take
        })
    }

    fn in_repo(&self) -> impl Iterator<Item = &Path> {
        self.up_to(&self.root)
    }
}

pub struct Instruction {
    pub path: PathBuf,
    pub tokens: usize,
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Listing {
    Full,
    NameOnly,
    /// The model never sees it; the user can still run it.
    Hidden,
}

pub struct Skill {
    pub name: String,
    pub path: PathBuf,
    /// Cost of its line in the listing, on every request.
    pub listing: usize,
    /// Cost of the body, only when the skill runs.
    pub body: usize,
    name_tokens: usize,
    desc_chars: usize,
    /// The plugin it came from, as `enabledPlugins` names it.
    plugin: Option<String>,
    /// `skillOverrides` can still shorten its entry.
    overridable: bool,
}

pub struct Finding {
    pub message: String,
    pub fix: String,
    /// Tokens the fix takes off every request, when that can be computed.
    pub saves: usize,
}

struct Hook {
    event: String,
    matcher: String,
    kind: String,
    command: String,
    has_if: bool,
    /// Settings files share one handler; each plugin keeps its own copy.
    plugin: Option<String>,
}

#[derive(Default)]
pub struct Setup {
    pub instructions: Vec<Instruction>,
    /// Skills the model can see.
    pub skills: Vec<Skill>,
    /// The agent cuts the listing down to this many tokens. `None` when that
    /// depends on a context window nobody stated.
    pub budget: Option<usize>,
    hooks: Vec<Hook>,
    pub findings: Vec<Finding>,
}

impl Setup {
    pub fn instruction_tokens(&self) -> usize {
        self.instructions.iter().map(|i| i.tokens).sum()
    }

    /// The skill listing as the model receives it.
    pub fn listing_tokens(&self) -> usize {
        self.sent(self.skills.iter().map(|s| s.listing).sum())
    }

    /// Names always go out; the budget only takes descriptions away.
    fn sent(&self, listing: usize) -> usize {
        let names = self.skills.iter().map(|s| s.name_tokens).sum();
        self.budget.map_or(listing, |b| listing.min(b.max(names)))
    }

    /// Tokens paid on every request, before the agent does anything.
    pub fn always_on(&self) -> usize {
        self.instruction_tokens() + self.listing_tokens()
    }

    pub fn hook_count(&self) -> usize {
        self.hooks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty() && self.skills.is_empty() && self.hooks.is_empty()
    }

    pub fn heavy_skills(&self) -> Vec<&Skill> {
        let mut heavy: Vec<&Skill> = self
            .skills
            .iter()
            .filter(|s| s.body >= HEAVY_SKILL_TOKENS)
            .collect();
        heavy.sort_by_key(|s| std::cmp::Reverse(s.body));
        heavy
    }

    fn find(&mut self, saves: usize, message: String, fix: impl Into<String>) {
        self.findings.push(Finding {
            message,
            fix: fix.into(),
            saves,
        });
    }

    fn read(&mut self, path: PathBuf) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        if text.trim().is_empty() || self.instructions.iter().any(|i| i.path == path) {
            return;
        }
        self.instructions.push(Instruction {
            tokens: count_tokens(&text),
            path,
            text,
        });
    }
}

/// Load `agent`'s setup and check it.
pub fn inspect(agent: Agent, env: &Env) -> Setup {
    let mut setup = match agent {
        Agent::ClaudeCode => claude(env),
        Agent::Codex => codex(env),
        Agent::Copilot => copilot(env),
        Agent::OpenCode => opencode(env),
        Agent::Antigravity => antigravity(env),
    };
    check_repeated_text(&mut setup);
    check_heavy_skills(&mut setup);
    setup
        .findings
        .sort_by_key(|finding| std::cmp::Reverse(finding.saves));
    setup
}

// ---------------------------------------------------------------------------
// Frontmatter and skills
// ---------------------------------------------------------------------------

/// The top-level `key: value` pairs of a Markdown file's YAML frontmatter.
/// Block scalars, folded lines and lists are joined with spaces, which is all a
/// token estimate needs.
fn frontmatter(raw: &str) -> HashMap<String, String> {
    let raw = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut out: HashMap<String, String> = HashMap::new();
    let Some((head, _)) = raw
        .strip_prefix("---\n")
        .and_then(|body| body.split_once("\n---"))
    else {
        return out;
    };
    let mut key = String::new();
    for line in head.lines() {
        let nested = line.starts_with([' ', '\t', '-']);
        match line.split_once(':') {
            Some((k, v)) if !nested => {
                key = k.trim().to_string();
                let v = v.trim();
                let block = v.starts_with(['|', '>']) && v.len() <= 3;
                out.insert(key.clone(), if block { "" } else { v }.to_string());
            }
            _ => {
                if let Some(value) = out.get_mut(&key) {
                    if !value.is_empty() {
                        value.push(' ');
                    }
                    value.push_str(line.trim());
                }
            }
        }
    }
    for value in out.values_mut() {
        for quote in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
                *value = value[1..value.len() - 1].to_string();
                break;
            }
        }
    }
    out
}

fn is_true(meta: &HashMap<String, String>, key: &str) -> bool {
    meta.get(key).is_some_and(|v| v == "true")
}

struct SkillFile {
    name: String,
    path: PathBuf,
    meta: HashMap<String, String>,
    /// First line of text, which some agents show when there is no description.
    first_line: String,
    body: usize,
}

fn skill_file(path: &Path, fallback: &str) -> Option<SkillFile> {
    let raw = std::fs::read_to_string(path).ok()?;
    let meta = frontmatter(&raw);
    let text = match raw.strip_prefix("---") {
        Some(rest) if !meta.is_empty() => rest.split_once("\n---").map_or("", |(_, t)| t),
        _ => raw.as_str(),
    };
    Some(SkillFile {
        name: meta
            .get("name")
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| fallback.to_string()),
        path: path.to_path_buf(),
        first_line: text
            .lines()
            .map(|l| l.trim_matches(['#', ' ', '-']))
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string(),
        body: count_tokens(&raw),
        meta,
    })
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.is_dir() && !file_name(p).starts_with('.'))
        .collect();
    dirs.sort();
    dirs
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// `path` with links resolved, without the `\\\\?\\` prefix Windows adds to it.
fn real_path(path: &Path) -> PathBuf {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    match real.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => real,
    }
}

/// `<dir>/<name>/SKILL.md`, one level deep.
fn skills_in(dir: &Path) -> Vec<SkillFile> {
    subdirs(dir)
        .iter()
        .filter_map(|d| skill_file(&d.join("SKILL.md"), &file_name(d)))
        .collect()
}

fn listed(file: SkillFile, description: &str, max_chars: usize, listing: Listing) -> Skill {
    let shown: String = description.chars().take(max_chars).collect();
    let name_tokens = count_tokens(&file.name);
    Skill {
        listing: match listing {
            Listing::Full => count_tokens(&format!("{}: {shown}", file.name)),
            Listing::NameOnly => name_tokens,
            Listing::Hidden => 0,
        },
        name_tokens,
        desc_chars: description.chars().count(),
        name: file.name,
        path: file.path,
        body: file.body,
        plugin: None,
        overridable: false,
    }
}

/// Skills of the agents that share the open format: a description to be listed,
/// and one name or setting that hides a skill.
fn add_open_skills(
    setup: &mut Setup,
    dirs: impl IntoIterator<Item = PathBuf>,
    hidden: impl Fn(&SkillFile) -> bool,
) {
    let mut seen = HashSet::new();
    for file in dirs.into_iter().flat_map(|d| skills_in(&d)) {
        let real = real_path(&file.path);
        let description = file.meta.get("description").cloned().unwrap_or_default();
        if !seen.insert(real) || description.is_empty() || hidden(&file) {
            continue;
        }
        setup
            .skills
            .push(listed(file, &description, usize::MAX, Listing::Full));
    }
}

/// Compare the listing with its budget, or with the one a small window gives
/// (`small`) when the window is not known.
fn check_budget(setup: &mut Setup, small: usize, effect: &str, fix: &str) {
    let full: usize = setup.skills.iter().map(|s| s.listing).sum();
    if full <= setup.budget.unwrap_or(small) {
        return;
    }
    let limit = match setup.budget {
        Some(budget) => format!("over its budget of ~{budget}: {effect}"),
        None => format!(
            "over the ~{small} it gets in a {}k-token window. In a window that small, {effect}",
            SMALL_WINDOW / 1000
        ),
    };
    let mut top: Vec<&Skill> = setup.skills.iter().collect();
    top.sort_by_key(|s| std::cmp::Reverse(s.listing));
    let top: Vec<String> = top
        .iter()
        .take(3)
        .map(|s| format!("{} ~{}", s.name, s.listing))
        .collect();
    let message = format!(
        "the skill listing takes ~{full} tok, {limit}. Largest: {}",
        top.join(", ")
    );
    setup.find(0, message, fix);
}

fn check_heavy_skills(setup: &mut Setup) {
    let heavy = setup.heavy_skills();
    if heavy.is_empty() {
        return;
    }
    let names: Vec<String> = heavy
        .iter()
        .take(3)
        .map(|s| format!("{} ~{}", s.name, s.body))
        .collect();
    let message = format!(
        "{} skill(s) load over {HEAVY_SKILL_TOKENS} tokens when they run: {}",
        heavy.len(),
        names.join(", ")
    );
    setup.find(
        0,
        message,
        "keep the steps in SKILL.md and move reference text to files it links to",
    );
}

/// The same line in two files the agent loads together is paid for twice.
fn check_repeated_text(setup: &mut Setup) {
    let mut owner: HashMap<&str, usize> = HashMap::new();
    let mut repeated: HashMap<(usize, usize), usize> = HashMap::new();
    for (i, file) in setup.instructions.iter().enumerate() {
        for line in file.text.lines().map(str::trim).filter(|l| l.len() >= 20) {
            let first = *owner.entry(line).or_insert(i);
            if first != i {
                *repeated.entry((first, i)).or_default() += count_tokens(line);
            }
        }
    }
    let mut pairs: Vec<_> = repeated
        .into_iter()
        .filter(|(_, tokens)| *tokens >= MIN_REPEATED_TOKENS)
        .collect();
    pairs.sort();
    for ((a, b), tokens) in pairs {
        let (a, b) = (
            setup.instructions[a].path.display().to_string(),
            setup.instructions[b].path.display().to_string(),
        );
        setup.find(
            tokens,
            format!("the same text is loaded twice, from {a} and {b}"),
            "keep it in one of the two files",
        );
    }
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

fn json(path: &Path) -> Option<Value> {
    crate::parse_jsonc(&std::fs::read_to_string(path).ok()?).ok()
}

/// User, project and local settings, weakest first.
struct ClaudeSettings(Vec<Value>);

impl ClaudeSettings {
    fn load(env: &Env) -> Self {
        let project = env.root.join(".claude");
        let files = [
            env.claude.join("settings.json"),
            project.join("settings.json"),
            project.join("settings.local.json"),
        ];
        ClaudeSettings(files.iter().filter_map(|f| json(f)).collect())
    }

    /// A plain key: the strongest file that sets it wins.
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().rev().find_map(|s| s.get(key))
    }

    /// One entry of a map key such as `skillOverrides`, merged across files.
    fn entry(&self, key: &str, name: &str) -> Option<&Value> {
        self.0.iter().rev().find_map(|s| s.get(key)?.get(name))
    }

    /// An environment variable: the shell's value, or the one `env` sets.
    fn var(&self, env: &Env, name: &str) -> Option<String> {
        self.entry("env", name)
            .and_then(|v| v.as_str().map(String::from))
            .or_else(|| env.vars.get(name).cloned())
    }

    fn list(&self, key: &str) -> Vec<String> {
        self.0
            .iter()
            .filter_map(|s| s.get(key)?.as_array())
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect()
    }
}

/// Why Claude Code sends MCP tool schemas up front instead of on demand, or
/// `None` while tool search defers them.
pub fn claude_loads_schemas_upfront(env: &Env) -> Option<&'static str> {
    let settings = ClaudeSettings::load(env);
    let off = |v: String| matches!(v.to_ascii_lowercase().as_str(), "false" | "0");
    let on = |v: String| matches!(v.to_ascii_lowercase().as_str(), "true" | "1");
    if settings.var(env, "ENABLE_TOOL_SEARCH").is_some_and(off) {
        return Some("ENABLE_TOOL_SEARCH");
    }
    settings
        .var(env, "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS")
        .is_some_and(on)
        .then_some("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS")
}

struct Plugin {
    /// `name@marketplace`, the key of `enabledPlugins`.
    id: String,
    dir: PathBuf,
}

impl Plugin {
    fn name(&self) -> &str {
        self.id.split('@').next().unwrap_or(&self.id)
    }
}

/// Plugins that load in this repository. The cache keeps old versions and
/// disabled plugins on disk, so only the install record says what is in use.
fn claude_plugins(env: &Env, settings: &ClaudeSettings) -> Vec<Plugin> {
    let base = env.claude.join("plugins");
    let enabled = |id: &str| {
        settings
            .entry("enabledPlugins", id)
            .and_then(Value::as_bool)
    };
    let mut out = Vec::new();
    let record = json(&base.join("installed_plugins.json")).unwrap_or_default();
    for (id, installs) in record["plugins"].as_object().into_iter().flatten() {
        if enabled(id) != Some(true) {
            continue;
        }
        let installs = installs.as_array().cloned().unwrap_or_default();
        let here = installs.iter().find(|i| {
            i["projectPath"]
                .as_str()
                .is_none_or(|p| env.cwd.starts_with(p))
        });
        if let Some(dir) = here.and_then(|i| i["installPath"].as_str()) {
            out.push(Plugin {
                id: id.clone(),
                dir: PathBuf::from(dir),
            });
        }
    }
    // Plugins of the user's account: on unless a settings file turns them off.
    for dir in subdirs(&base.join("synced"))
        .iter()
        .flat_map(|bucket| subdirs(bucket))
    {
        let Some(manifest) = json(&dir.join(".claude-plugin").join("plugin.json")) else {
            continue;
        };
        let name = manifest["name"].as_str().unwrap_or_default();
        let id = format!("{name}@synced");
        let default = manifest["defaultEnabled"].as_bool().unwrap_or(true);
        if enabled(&id).unwrap_or(default) {
            out.push(Plugin { id, dir });
        }
    }
    out
}

fn claude(env: &Env) -> Setup {
    let settings = ClaudeSettings::load(env);
    let plugins = claude_plugins(env, &settings);
    let mut setup = Setup::default();
    claude_instructions(env, &settings, &mut setup);
    claude_skills(env, &settings, &plugins, &mut setup);
    claude_hooks(env, &settings, &plugins, &mut setup);

    if let Some(var) = claude_loads_schemas_upfront(env) {
        setup.find(
            0,
            format!("{var} turns tool search off, so every MCP schema is sent up front"),
            format!("unset {var}; `tokenix prompt-audit` shows what the schemas weigh"),
        );
    }
    setup
}

fn claude_instructions(env: &Env, settings: &ClaudeSettings, setup: &mut Setup) {
    let mut excludes = globset::GlobSetBuilder::new();
    for glob in settings.list("claudeMdExcludes") {
        if let Ok(glob) = globset::Glob::new(&glob) {
            excludes.add(glob);
        }
    }
    let excludes = excludes.build().unwrap_or_default();

    let mut files = vec![env.claude.join("CLAUDE.md")];
    files.extend(rules(&env.claude.join("rules")));
    let user = env.claude.join("CLAUDE.md");
    let dirs: Vec<&Path> = env.cwd.ancestors().collect();
    let project: Vec<PathBuf> = dirs
        .iter()
        .flat_map(|d| {
            [
                d.join("CLAUDE.md"),
                d.join(".claude").join("CLAUDE.md"),
                d.join("CLAUDE.local.md"),
            ]
        })
        .filter(|f| f.is_file() && *f != user)
        .collect();
    // AGENTS.md is read in place of CLAUDE.md, not next to it.
    let options = "cc-plugin-agents-md@builtin";
    let mode = json(&env.claude.join("settings.json"))
        .and_then(|s| {
            let value = &s["pluginConfigs"][options]["options"]["instructionFiles"];
            value.as_str().map(String::from)
        })
        .unwrap_or_default();
    if project.is_empty() || mode == "claude-md-and-agents-md" {
        for dir in &dirs {
            files.push(dir.join("AGENTS.md"));
            files.push(dir.join(".claude").join("AGENTS.md"));
        }
    }
    files.extend(project);
    files.extend(
        env.in_repo()
            .flat_map(|d| rules(&d.join(".claude").join("rules"))),
    );

    // An import loads with the file that names it, at full cost.
    let mut queue: Vec<(PathBuf, usize)> = files.into_iter().map(|f| (f, 0)).collect();
    queue.reverse();
    while let Some((file, hops)) = queue.pop() {
        if excludes.is_match(&file) {
            continue;
        }
        let before = setup.instructions.len();
        // Resolving links means a CLAUDE.md that points at AGENTS.md counts once.
        setup.read(real_path(&file));
        let Some(loaded) = setup.instructions.get(before) else {
            continue;
        };
        if hops < IMPORT_HOPS {
            for import in imports(&loaded.text, &loaded.path, &env.home) {
                queue.push((import, hops + 1));
            }
        }
    }

    let long: Vec<(String, usize, usize)> = setup
        .instructions
        .iter()
        .filter(|i| i.path.extension().is_some_and(|e| e == "md"))
        .map(|i| {
            (
                i.path.display().to_string(),
                i.text.lines().count(),
                i.tokens,
            )
        })
        .filter(|(_, lines, _)| *lines > CLAUDE_MD_LINES)
        .collect();
    for (path, lines, tokens) in long {
        setup.find(
            0,
            format!("{path} has {lines} lines (~{tokens} tok) in every request; the guide is {CLAUDE_MD_LINES}"),
            "move what only some files need to .claude/rules/*.md with `paths:`, and procedures to a skill",
        );
    }
}

/// Rule files that load at start. One scoped with `paths:` (or `applyTo:`, the
/// other spelling) waits for a matching file.
fn rules(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkDir::new(dir)
        .follow_links(true)
        .into_iter()
        .flatten()
        .map(|entry| entry.into_path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .filter(|p| {
            std::fs::read_to_string(p).is_ok_and(|raw| {
                let meta = frontmatter(&raw);
                let scope = meta.get("paths").or(meta.get("applyTo"));
                scope.is_none_or(|globs| globs == "**")
            })
        })
        .collect();
    files.sort();
    files
}

/// The files named by `@path`, outside code spans and fences.
fn imports(text: &str, from: &Path, home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        // Odd pieces between backticks are code.
        for piece in line.split('`').step_by(2) {
            for word in piece.split_whitespace() {
                let Some(target) = word.strip_prefix('@') else {
                    continue;
                };
                let target = target.trim_end_matches(['.', ',', ';', ':', ')']);
                let path = match target.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => from.parent().unwrap_or(from).join(target),
                };
                if !target.is_empty() && path.is_file() {
                    out.push(real_path(&path));
                }
            }
        }
    }
    out
}

fn claude_skills(env: &Env, settings: &ClaudeSettings, plugins: &[Plugin], setup: &mut Setup) {
    let max_chars = settings
        .get("skillListingMaxDescChars")
        .and_then(Value::as_u64)
        .map_or(CLAUDE_DESC_CHARS, |n| n as usize);
    let chars = settings
        .var(env, "SLASH_COMMAND_TOOL_CHAR_BUDGET")
        .and_then(|v| v.parse::<usize>().ok());
    let share = settings
        .get("skillListingBudgetFraction")
        .and_then(Value::as_f64)
        .filter(|f| *f > 0.0 && *f <= 1.0)
        .unwrap_or(0.01);
    setup.budget = chars
        .map(|c| c / 4)
        .or(env.window.map(|w| (w as f64 * share) as usize));

    // Personal beats project, and a skill beats a command of the same name.
    let project: Vec<PathBuf> = env.in_repo().map(|d| d.join(".claude")).collect();
    let mut files: Vec<(SkillFile, Option<String>)> = Vec::new();
    for base in std::iter::once(&env.claude).chain(&project) {
        let own = skills_in(&base.join("skills"));
        files.extend(own.into_iter().map(|f| (f, None)));
    }
    for base in std::iter::once(&env.claude).chain(&project) {
        files.extend(commands(&base.join("commands")).map(|f| (f, None)));
    }
    let own = files.len();
    for plugin in plugins {
        let mut found = skills_in(&plugin.dir.join("skills"));
        found.extend(skill_file(&plugin.dir.join("SKILL.md"), plugin.name()));
        found.extend(commands(&plugin.dir.join("commands")));
        for mut file in found {
            let prefix = format!("{}:", plugin.name());
            if !file.name.starts_with(&prefix) {
                file.name.insert_str(0, &prefix);
            }
            files.push((file, Some(plugin.id.clone())));
        }
    }
    let synced = env.claude.join("skills").join("synced");
    for bucket in subdirs(&synced) {
        files.extend(skills_in(&bucket).into_iter().map(|f| (f, None)));
    }

    let (mut paths, mut names) = (HashSet::new(), HashSet::new());
    for (i, (file, plugin)) in files.into_iter().enumerate() {
        let real = real_path(&file.path);
        if !paths.insert(real) || (i < own && !names.insert(file.name.clone())) {
            continue;
        }
        // Plugin skills ignore overrides; `/plugin` is where they are managed.
        let state = settings
            .entry("skillOverrides", &file.name)
            .filter(|_| plugin.is_none())
            .and_then(Value::as_str);
        let listing = match state {
            _ if is_true(&file.meta, "disable-model-invocation") => Listing::Hidden,
            Some("off" | "user-invocable-only") => Listing::Hidden,
            Some("name-only") => Listing::NameOnly,
            _ => Listing::Full,
        };
        if listing == Listing::Hidden {
            continue;
        }
        let mut description = file
            .meta
            .get("description")
            .filter(|d| !d.is_empty())
            .unwrap_or(&file.first_line)
            .clone();
        if let Some(when) = file.meta.get("when_to_use") {
            description = format!("{description} {when}");
        }
        let mut skill = listed(file, &description, max_chars, listing);
        skill.overridable = plugin.is_none() && listing == Listing::Full;
        skill.plugin = plugin;
        setup.skills.push(skill);
    }

    let unused = unused_skills(env, &setup.skills);
    check_unused(setup, unused);
    check_budget(
        setup,
        (SMALL_WINDOW as f64 * share) as usize,
        "the least used skills lose their description and stop being picked",
        "shorten the largest descriptions, turn off plugins you do not use, or list rare skills by name (`skillOverrides`: \"name-only\")",
    );
    check_cut_descriptions(setup, max_chars);
}

/// `.claude/commands/**/*.md`, the older format. A subdirectory is a prefix.
fn commands(dir: &Path) -> impl Iterator<Item = SkillFile> {
    let mut files: Vec<SkillFile> = WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
        .filter_map(|e| {
            let rel = e.path().strip_prefix(dir).ok()?.with_extension("");
            let name: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
            let mut file = skill_file(e.path(), "")?;
            file.name = name.join(":");
            Some(file)
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files.into_iter()
}

fn check_cut_descriptions(setup: &mut Setup, max_chars: usize) {
    let cut: Vec<&str> = setup
        .skills
        .iter()
        .filter(|s| s.desc_chars > max_chars)
        .map(|s| s.name.as_str())
        .collect();
    if !cut.is_empty() {
        let message = format!(
            "{} skill description(s) are cut at {max_chars} characters: {}",
            cut.len(),
            shorten(&cut)
        );
        setup.find(0, message, "put the main use case first and trim the rest");
    }
}

/// The first names of a long list, and how many are left.
fn shorten(names: &[&str]) -> String {
    let shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(5) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Skills no recent session ran, with the number of sessions read. `None` when
/// there is too little history to tell.
#[cfg(feature = "forensics")]
fn unused_skills(env: &Env, skills: &[Skill]) -> Option<(usize, HashSet<String>)> {
    let used = SkillUse::read(&env.claude.join("projects"));
    (used.sessions >= MIN_SESSIONS).then(|| {
        let unused = skills.iter().filter(|s| !used.ran(&s.name));
        (used.sessions, unused.map(|s| s.name.clone()).collect())
    })
}

#[cfg(not(feature = "forensics"))]
fn unused_skills(_: &Env, _: &[Skill]) -> Option<(usize, HashSet<String>)> {
    None
}

/// Skills that ran in recent Claude Code sessions, by the model or the user.
#[cfg(feature = "forensics")]
struct SkillUse {
    sessions: usize,
    names: HashSet<String>,
}

#[cfg(feature = "forensics")]
impl SkillUse {
    /// Newest transcripts first, until the size limit keeps `doctor` quick.
    fn read(projects: &Path) -> Self {
        const MAX_BYTES: u64 = 256 * 1024 * 1024;
        let mut files: Vec<_> = crate::transcripts::transcript_files(projects, "claude")
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .filter_map(|p| {
                let meta = p.metadata().ok()?;
                Some((meta.modified().ok()?, meta.len(), p))
            })
            .collect();
        files.sort_by(|a, b| b.cmp(a));
        let mut out = SkillUse {
            sessions: 0,
            names: HashSet::new(),
        };
        let mut read = 0;
        for (_, size, path) in files {
            read += size;
            if read > MAX_BYTES {
                break;
            }
            let Ok(raw) = std::fs::read(&path) else {
                continue;
            };
            // A subagent's file belongs to the session that started it.
            let subagent =
                path.iter().any(|c| c == "subagents") || file_name(&path).starts_with("agent-");
            let raw = String::from_utf8_lossy(&raw);
            // A session the model never answered had no chance to use a skill.
            let answered = raw.contains("\"type\":\"assistant\"");
            out.sessions += usize::from(answered && !subagent);
            raw.lines().for_each(|line| out.read_line(line));
        }
        out
    }

    fn read_line(&mut self, line: &str) {
        for part in line.split("<command-name>").skip(1) {
            if let Some((name, _)) = part.split_once("</command-name>") {
                self.names.insert(name.trim_start_matches('/').to_string());
            }
        }
        if !line.contains("\"Skill\"") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        for block in value["message"]["content"].as_array().into_iter().flatten() {
            if block["name"] == "Skill" {
                let name = block["input"]["skill"].as_str().unwrap_or_default();
                self.names.insert(name.trim_start_matches('/').to_string());
            }
        }
    }

    /// A skill can run under its full name or the part after the plugin prefix.
    fn ran(&self, skill: &str) -> bool {
        let last = |name: &str| name.rsplit(':').next().unwrap_or(name).to_string();
        let short = last(skill);
        self.names.iter().any(|n| last(n) == short)
    }
}

fn check_unused(setup: &mut Setup, unused: Option<(usize, HashSet<String>)>) {
    let Some((sessions, unused)) = unused else {
        return;
    };
    let full: usize = setup.skills.iter().map(|s| s.listing).sum();
    let saved = |setup: &Setup, cut: usize| setup.sent(full) - setup.sent(full - cut);

    let own: Vec<&Skill> = setup
        .skills
        .iter()
        .filter(|s| s.overridable && unused.contains(&s.name))
        .collect();
    if !own.is_empty() {
        let names: Vec<&str> = own.iter().map(|s| s.name.as_str()).collect();
        let cut = own.iter().map(|s| s.listing - s.name_tokens).sum();
        let map: serde_json::Map<String, Value> = names
            .iter()
            .map(|n| (n.to_string(), "name-only".into()))
            .collect();
        let message = format!(
            "{} skill(s) not used in the last {sessions} sessions: {}",
            names.len(),
            shorten(&names)
        );
        let fix = format!(
            "list them by name only, in .claude/settings.local.json: {}",
            serde_json::json!({ "skillOverrides": map })
        );
        setup.find(saved(setup, cut), message, fix);
    }

    // A plugin is idle when none of its listed skills ran.
    let mut plugins: Vec<&str> = setup
        .skills
        .iter()
        .filter_map(|s| s.plugin.as_deref())
        .collect();
    plugins.dedup();
    plugins.retain(|id| {
        let mut skills = setup.skills.iter();
        skills.all(|s| s.plugin.as_deref() != Some(id) || unused.contains(&s.name))
    });
    if !plugins.is_empty() {
        let of_plugin = |s: &&Skill| s.plugin.as_deref().is_some_and(|p| plugins.contains(&p));
        let cut = setup
            .skills
            .iter()
            .filter(of_plugin)
            .map(|s| s.listing)
            .sum();
        let message = format!(
            "{} plugin(s) with no skill used in the last {sessions} sessions: {}",
            plugins.len(),
            shorten(&plugins)
        );
        setup.find(
            saved(setup, cut),
            message,
            "`claude plugin disable <name>`, unless you need its hooks, agents or MCP servers",
        );
    }
}

// ---------------------------------------------------------------------------
// Hooks (Claude Code and Codex share the schema)
// ---------------------------------------------------------------------------

/// Read `{ Event: [{ matcher, hooks: [handler] }] }`.
fn hooks_from(map: Option<&Value>, plugin: Option<&str>) -> Vec<Hook> {
    let mut out = Vec::new();
    for (event, groups) in map.and_then(Value::as_object).into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            for handler in group["hooks"].as_array().into_iter().flatten() {
                let text = |key: &str| handler[key].as_str().unwrap_or_default().to_string();
                out.push(Hook {
                    event: event.clone(),
                    matcher: group["matcher"].as_str().unwrap_or_default().to_string(),
                    kind: text("type"),
                    command: text("command"),
                    has_if: handler.get("if").is_some(),
                    plugin: plugin.map(String::from),
                });
            }
        }
    }
    out
}

fn is_tokenix(hook: &Hook) -> bool {
    hook.event == "PreToolUse" && hook.command.contains("tokenix") && hook.command.contains("hook")
}

fn claude_hooks(env: &Env, settings: &ClaudeSettings, plugins: &[Plugin], setup: &mut Setup) {
    for file in &settings.0 {
        setup.hooks.extend(hooks_from(file.get("hooks"), None));
    }
    for plugin in plugins {
        let file = json(&plugin.dir.join("hooks").join("hooks.json")).unwrap_or_default();
        let hooks = hooks_from(file.get("hooks"), Some(&plugin.id));
        setup.hooks.extend(hooks);
    }
    if settings.get("disableAllHooks") == Some(&Value::Bool(true)) {
        setup.find(
            0,
            "`disableAllHooks` is on, so tokenix filters nothing".to_string(),
            "remove `disableAllHooks` from the settings file that sets it",
        );
        setup.hooks.clear();
        return;
    }
    if !setup.hooks.iter().any(is_tokenix) {
        setup.find(
            0,
            "the tokenix hook is not installed, so command output is not filtered".to_string(),
            "tokenix install-hook --tool claude-code",
        );
    }
    check_hooks(env, setup);
}

fn check_hooks(env: &Env, setup: &mut Setup) {
    let mut found = Vec::new();
    let mut seen: HashMap<(&str, &str, &str), &Option<String>> = HashMap::new();
    for hook in &setup.hooks {
        let on = match hook.matcher.as_str() {
            "" => hook.event.clone(),
            matcher => format!("{} ({matcher})", hook.event),
        };
        if let Some(script) = missing_program(&hook.command, env) {
            found.push((
                format!("the {on} hook points at a file that does not exist: {script}"),
                "restore the file or remove the hook; it fails each time the event fires",
            ));
        }
        let per_tool = matches!(hook.event.as_str(), "PreToolUse" | "PostToolUse");
        let every_tool = matches!(hook.matcher.as_str(), "" | "*") && !hook.has_if;
        if per_tool && every_tool && matches!(hook.kind.as_str(), "prompt" | "agent") {
            found.push((
                format!("the {on} hook asks a model about every tool call"),
                "give it a `matcher` or an `if`, or make it a command",
            ));
        }
        if hook.command.is_empty() {
            continue;
        }
        // The same handler in two settings files runs once; a plugin's copy runs again.
        let key = (
            hook.event.as_str(),
            hook.matcher.as_str(),
            hook.command.as_str(),
        );
        match seen.get(&key) {
            Some(other) if **other != hook.plugin => found.push((
                format!("the {on} hook runs twice, from a plugin and from another source"),
                "keep one of the two",
            )),
            _ => {
                seen.insert(key, &hook.plugin);
            }
        }
    }
    for (message, fix) in found {
        setup.find(0, message, fix);
    }
}

/// The program of a hook command, when it is a plain path and nothing is there.
/// Anything a shell would have to interpret is left alone.
fn missing_program(command: &str, env: &Env) -> Option<String> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split_whitespace().next()?,
    };
    let project = env.root.to_string_lossy();
    let home = env.home.to_string_lossy();
    let mut path = program
        .replace("${CLAUDE_PROJECT_DIR}", &project)
        .replace("$CLAUDE_PROJECT_DIR", &project)
        .replace("${HOME}", &home)
        .replace("$HOME", &home);
    if let Some(rest) = path.strip_prefix("~/") {
        path = format!("{home}/{rest}");
    }
    let plain = !path.contains(['$', '`', '\'', '"', '*', ';', '&', '|', '(', '%']);
    (plain && Path::new(&path).is_absolute() && !Path::new(&path).exists())
        .then(|| program.to_string())
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

fn codex(env: &Env) -> Setup {
    let mut setup = Setup::default();
    let config: toml::Value = std::fs::read_to_string(env.codex.join("config.toml"))
        .ok()
        .and_then(|raw| toml::from_str(&raw).ok())
        .unwrap_or(toml::Value::Table(Default::default()));
    let config: Value = serde_json::to_value(config).unwrap_or_default();

    // One file per directory: the override, AGENTS.md, then the fallbacks.
    let mut names = vec!["AGENTS.override.md".to_string(), "AGENTS.md".to_string()];
    let first = |dir: &Path, names: &[String]| {
        let mut files = names.iter().map(|n| dir.join(n));
        files.find(|f| f.is_file())
    };
    if let Some(file) = first(&env.codex, &names) {
        setup.read(file);
    }
    let fallbacks = config["project_doc_fallback_filenames"].as_array();
    names.extend(
        fallbacks
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from)),
    );
    let limit = config["project_doc_max_bytes"]
        .as_u64()
        .map_or(CODEX_DOC_BYTES, |n| n as usize);
    let mut dirs: Vec<&Path> = env.in_repo().collect();
    dirs.reverse();
    let (mut total, mut left) = (0, limit);
    for file in dirs.iter().filter_map(|d| first(d, &names)) {
        let before = setup.instructions.len();
        setup.read(file);
        let Some(doc) = setup.instructions.get_mut(before) else {
            continue;
        };
        total += doc.text.len();
        if doc.text.len() > left {
            let end = (0..=left).rev().find(|i| doc.text.is_char_boundary(*i));
            doc.text.truncate(end.unwrap_or(0));
            doc.tokens = count_tokens(&doc.text);
        }
        left -= doc.text.len().min(left);
    }
    if total > limit {
        setup.find(
            0,
            format!("project instructions are {total} bytes and Codex reads the first {limit}; the rest is dropped"),
            "shorten AGENTS.md, or move parts of it to subdirectories or skills",
        );
    }

    let off: Vec<&Value> = config["skills"]["config"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["enabled"] == false)
        .collect();
    let mut dirs: Vec<PathBuf> = env
        .in_repo()
        .map(|d| d.join(".agents").join("skills"))
        .collect();
    dirs.push(env.home.join(".agents").join("skills"));
    dirs.push(env.codex.join("skills"));
    dirs.push(PathBuf::from("/etc/codex/skills"));
    if config["skills"]["include_instructions"] != false {
        add_open_skills(&mut setup, dirs, |file| {
            let policy = file.path.with_file_name("agents").join("openai.yaml");
            let explicit_only = std::fs::read_to_string(policy).is_ok_and(|raw| {
                raw.lines()
                    .any(|l| l.trim().replace(' ', "") == "allow_implicit_invocation:false")
            });
            explicit_only
                || off.iter().any(|entry| {
                    entry["name"] == file.name.as_str()
                        || entry["path"].as_str().map(Path::new) == Some(&file.path)
                })
        });
    }
    setup.budget = match config["skills"]["max_context_tokens"].as_u64() {
        Some(tokens) => Some((tokens as usize).min(10_000)),
        None => env.window.map(|w| w * 2 / 100),
    };
    check_budget(
        &mut setup,
        SMALL_WINDOW * 2 / 100,
        "Codex shortens descriptions and may drop skills",
        "shorten descriptions, or turn skills off with [[skills.config]] in config.toml",
    );

    if config["features"]["hooks"] != false {
        let file = json(&env.codex.join("hooks.json")).unwrap_or_default();
        setup.hooks = hooks_from(file.get("hooks"), None);
        setup.hooks.extend(hooks_from(config.get("hooks"), None));
        check_hooks(env, &mut setup);
    }
    setup
}

// ---------------------------------------------------------------------------
// Copilot, OpenCode, Antigravity
// ---------------------------------------------------------------------------

fn copilot(env: &Env) -> Setup {
    let mut setup = Setup::default();
    setup.read(env.copilot.join("copilot-instructions.md"));
    // All of these are merged, in the repository root and the working directory.
    let mut dirs = vec![env.root.clone()];
    if env.cwd != env.root {
        dirs.push(env.cwd.clone());
    }
    for dir in &dirs {
        for name in ["AGENTS.md", "CLAUDE.md", "GEMINI.md"] {
            setup.read(dir.join(name));
        }
        setup.read(dir.join(".github").join("copilot-instructions.md"));
        for rules_dir in [".claude/rules", ".github/instructions"] {
            for rule in rules(&dir.join(rules_dir)) {
                setup.read(rule);
            }
        }
    }
    let settings = json(&env.copilot.join("settings.json")).unwrap_or_default();
    let off: HashSet<String> = settings["disabledSkills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_lowercase))
        .collect();
    let mut dirs: Vec<PathBuf> = [".github", ".claude", ".agents"]
        .iter()
        .map(|d| env.root.join(d).join("skills"))
        .collect();
    dirs.push(env.copilot.join("skills"));
    dirs.push(env.home.join(".agents").join("skills"));
    add_open_skills(&mut setup, dirs, |file| {
        off.contains(&file.name.to_lowercase())
    });
    setup
}

fn opencode(env: &Env) -> Setup {
    let mut setup = Setup::default();
    let either = |own: PathBuf, fallback: PathBuf| if own.is_file() { own } else { fallback };
    setup.read(either(
        env.opencode.join("AGENTS.md"),
        env.home.join(".claude").join("CLAUDE.md"),
    ));
    let last = match env.cwd.starts_with(&env.home) {
        true => &env.home,
        false => &env.root,
    };
    for dir in env.up_to(last) {
        setup.read(either(dir.join("AGENTS.md"), dir.join("CLAUDE.md")));
    }
    let mut dirs = vec![
        env.opencode.join("skills"),
        env.home.join(".claude").join("skills"),
        env.home.join(".agents").join("skills"),
    ];
    for dir in env.cwd.ancestors() {
        dirs.extend([".opencode", ".claude", ".agents"].map(|d| dir.join(d).join("skills")));
    }
    let denied = denied_skills(env);
    add_open_skills(&mut setup, dirs, |file| {
        is_true(&file.meta, "disable-model-invocation") || denied(&file.name)
    });
    setup
}

/// Skills a `skill` permission of `deny` hides. The last rule that matches wins,
/// in both the V1 map and the V2 list. The map arrives sorted by key, which puts
/// a wildcard before the names it covers, the order the documentation asks for.
fn denied_skills(env: &Env) -> impl Fn(&str) -> bool {
    let mut rules: Vec<(globset::GlobMatcher, bool)> = Vec::new();
    let mut add = |pattern: &str, effect: &Value| {
        if let Ok(glob) = globset::Glob::new(pattern) {
            rules.push((glob.compile_matcher(), effect == "deny"));
        }
    };
    for dir in [&env.opencode, &env.root] {
        for name in ["opencode.json", "opencode.jsonc"] {
            let config = json(&dir.join(name)).unwrap_or_default();
            match &config["permission"]["skill"] {
                Value::Object(map) => map.iter().for_each(|(k, v)| add(k, v)),
                effect @ Value::String(_) => add("*", effect),
                _ => {}
            }
            for rule in config["permissions"].as_array().into_iter().flatten() {
                if matches!(rule["action"].as_str(), Some("skill" | "*")) {
                    add(rule["resource"].as_str().unwrap_or("*"), &rule["effect"]);
                }
            }
        }
    }
    move |name| {
        let last = rules.iter().rev().find(|(glob, _)| glob.is_match(name));
        last.is_some_and(|(_, deny)| *deny)
    }
}

fn antigravity(env: &Env) -> Setup {
    let mut setup = Setup::default();
    let gemini = env.home.join(".gemini");
    let mut skills = vec![
        gemini.join("config").join("skills"),
        env.home.join(".agents").join("skills"),
    ];
    let mut bases = vec![gemini.clone(), gemini.join("config")];
    for dir in env.in_repo() {
        bases.push(dir.to_path_buf());
        bases.push(dir.join(".agents"));
        skills.push(dir.join(".agents").join("skills"));
    }
    for base in bases {
        setup.read(base.join("AGENTS.md"));
        setup.read(base.join("GEMINI.md"));
    }
    add_open_skills(&mut setup, skills, |_| false);
    setup
}

#[cfg(test)]
#[path = "harness_tests.rs"]
mod tests;
