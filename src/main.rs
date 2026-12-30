mod artifacts;
#[cfg(feature = "forensics")]
mod benchmark;
mod blast;
mod callpath;
mod chunker;
mod cmd_filter;
mod compress;
#[cfg(feature = "forensics")]
mod conversation_audit;
mod cycles;
#[cfg(feature = "forensics")]
mod discover;
/// Documentation screenshots are a test-time artifact, so this never ships in
/// the binary. See `tui::tests::render_docs_svg`.
#[cfg(all(test, feature = "tui"))]
mod docshot;
mod doctor;
#[cfg(feature = "forensics")]
mod envfacts;
mod filters;
mod freshness;
mod gain;
mod graph;
mod harness;
mod hook;
mod indexer;
mod loopguard;
mod mcp;
#[cfg(feature = "forensics")]
mod mcp_audit;
mod mcp_proxy;
mod modules;
mod pack;
mod recall;
mod recordings;
mod redact;
mod self_update;
mod store;
#[cfg(feature = "forensics")]
mod transcripts;
#[cfg(feature = "tui")]
mod tui;
mod ui;
#[cfg(feature = "forensics")]
mod usage;

/// Set to `1` by any tokenix process that must print instead of opening the
/// shell: the TUI's own self-exec captures, and the user's `--no-tui` escape.
pub const NO_TUI_ENV: &str = "TOKENIX_NO_TUI";

use anyhow::Result;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use colored::Colorize;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use ui::format_num;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser)]
#[command(
    name = "tokenix",
    version = VERSION,
    about = "Local code index and output filters for LLM token optimization",
    help_template = HELP_TEMPLATE
)]
struct Cli {
    /// No-op, kept so existing scripts that pass it keep working.
    #[arg(long = "only-cpu", global = true, hide = true)]
    _only_cpu: bool,

    /// Print plain text instead of opening the interactive shell. Human report
    /// commands (stats, doctor, gain, usage, tokenmap, graph, filter list) open the shell on their tab when stdout is a
    /// terminal; this flag (or TOKENIX_NO_TUI=1) forces the old plain output.
    #[arg(long, global = true)]
    no_tui: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

/// Top-level help layout: wordmark banner (before-help) → usage → grouped
/// command catalog + examples (after-help). The default flat `{subcommands}`
/// block is intentionally omitted so commands can be grouped by audience.
const HELP_TEMPLATE: &str = "{before-help}{usage-heading} {usage}{after-help}";

/// CPU usage profile for indexing: scales the number of chunking worker
/// threads.
#[derive(Clone, Copy, ValueEnum, Debug, Default)]
enum CpuProfile {
    /// 1 worker thread — minimal footprint.
    Low,
    /// Use all available cores (safe default).
    #[default]
    Default,
    /// Same as default; kept for existing scripts.
    Max,
}

#[derive(Clone, ValueEnum, Debug)]
enum Tool {
    #[value(name = "claude-code")]
    ClaudeCode,
    #[cfg(feature = "agents-extra")]
    #[value(name = "copilot")]
    Copilot,
    #[cfg(feature = "agents-extra")]
    #[value(name = "codex")]
    Codex,
    #[cfg(feature = "agents-extra")]
    #[value(name = "mcp")]
    Mcp,
    #[cfg(feature = "agents-extra")]
    #[value(name = "opencode")]
    OpenCode,
    #[cfg(feature = "agents-extra")]
    #[value(name = "antigravity")]
    Antigravity,
    #[value(name = "all")]
    All,
}

#[cfg(feature = "forensics")]
#[derive(Clone, Copy, ValueEnum, Debug)]
enum AuditAgent {
    #[value(name = "claude")]
    Claude,
    #[value(name = "codex")]
    Codex,
    #[value(name = "copilot")]
    Copilot,
    #[value(name = "opencode")]
    OpenCode,
    #[value(name = "antigravity")]
    Antigravity,
    #[value(name = "all")]
    All,
}

#[cfg(feature = "forensics")]
#[derive(Clone, Copy, ValueEnum, Debug)]
enum ConversationAgent {
    #[value(name = "claude")]
    Claude,
    #[value(name = "codex")]
    Codex,
    #[value(name = "copilot")]
    Copilot,
    #[value(name = "openai")]
    OpenAi,
    #[value(name = "all")]
    All,
}

#[cfg(feature = "forensics")]
impl ConversationAgent {
    fn to_audit_agent(self) -> conversation_audit::Agent {
        match self {
            ConversationAgent::Claude => conversation_audit::Agent::Claude,
            ConversationAgent::Codex => conversation_audit::Agent::Codex,
            ConversationAgent::Copilot => conversation_audit::Agent::Copilot,
            ConversationAgent::OpenAi => conversation_audit::Agent::OpenAi,
            ConversationAgent::All => conversation_audit::Agent::All,
        }
    }
}

/// `--format` / `--output`, shared by every command that can draw a graph.
#[derive(clap::Args, Clone)]
struct RenderArgs {
    #[arg(
        long,
        default_value = "text",
        help = "Output format: text | json | mermaid | dot | html (which ones depend on the command)"
    )]
    format: String,
    #[arg(short, long, help = "Write the output to this file instead of stdout")]
    output: Option<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Index a repository (chunks and symbol graph)
    Index {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(short, long, help = "Force reindex all files")]
        force: bool,
        #[arg(long, help = "Skip if index is fresh (used by session hooks)")]
        if_stale: bool,
        #[arg(
            long,
            value_enum,
            default_value = "default",
            help = "CPU usage profile: low | default | max"
        )]
        cpu_profile: CpuProfile,
        #[arg(
            long,
            help = "Max rayon worker threads for chunking/search during indexing"
        )]
        jobs: Option<usize>,
        #[arg(
            long,
            hide = true,
            help = "No-op, kept so existing scripts keep working"
        )]
        no_embed: bool,
        #[arg(
            long = "embed-batch",
            hide = true,
            help = "No-op, kept for existing scripts"
        )]
        _embed_batch: Option<usize>,
        #[arg(long = "model", hide = true, help = "No-op, kept for existing scripts")]
        _model: Option<String>,
        #[arg(
            long,
            help = "Keep normal process priority (default lowers it so indexing never starves the PC)"
        )]
        no_low_priority: bool,
    },
    /// Smart file reader - shows outline by default for large files
    Read {
        file: String,
        #[arg(short, long, help = "Specific symbol to show")]
        symbol: Option<String>,
        #[arg(short, long, help = "Line range e.g. 10-50")]
        lines: Option<String>,
        #[arg(
            long,
            help = "Read mode: full | outline | signatures | diff | density:X (e.g. density:40)"
        )]
        mode: Option<String>,
        #[arg(long, help = "Emit machine-readable JSON instead of text")]
        json: bool,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Find indexed symbols by name or path
    Symbols {
        query: String,
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        #[arg(
            short,
            long,
            help = "Filter by symbol kind (function, struct, class, method, ...)"
        )]
        kind: Option<String>,
        #[arg(long, help = "Emit machine-readable JSON instead of text")]
        json: bool,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show symbols that call a target symbol
    Callers {
        symbol: String,
        #[arg(
            short,
            long,
            default_value_t = 1,
            help = "Caller hops to follow (1 = direct callers)"
        )]
        depth: usize,
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show symbols called by a target symbol
    Callees {
        symbol: String,
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show file-level import dependencies of a file
    Deps {
        file: String,
        #[arg(long, help = "Show files that import the target instead")]
        reverse: bool,
        #[arg(long, help = "Follow resolved imports transitively")]
        transitive: bool,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Trace forward execution flow from an entry point
    Flow {
        symbol: String,
        #[arg(short, long, default_value_t = 3)]
        depth: usize,
        #[arg(short, long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show the shortest call path from one symbol to another
    Path {
        /// Symbol or file path to start from
        from: String,
        /// Symbol or file path to reach
        to: String,
        #[arg(
            long,
            default_value_t = 12,
            help = "Maximum caller-to-callee hops to follow"
        )]
        max_depth: usize,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Blast radius of the current diff: which symbols depend on what changed
    Blast {
        #[arg(
            long,
            default_value = "HEAD",
            help = "Diff against this ref (e.g. origin/main)"
        )]
        since: String,
        #[arg(short, long, default_value_t = 2, help = "Caller hops to follow")]
        depth: usize,
        #[arg(short, long, default_value_t = 50)]
        limit: usize,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Group the repo into functional modules discovered from the symbol graph
    Modules {
        #[arg(long, default_value_t = 12, help = "How many modules to show")]
        top: usize,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Find circular file imports or symbol call/reference cycles
    Cycles {
        #[arg(
            long,
            value_enum,
            default_value = "imports",
            help = "Which graph to scan: imports | calls | all"
        )]
        kind: cycles::CycleKind,
        #[arg(
            short,
            long,
            default_value_t = 20,
            help = "Maximum cycles reported per graph"
        )]
        limit: usize,
        #[arg(long, help = "Exit 1 when at least one cycle is found (useful in CI)")]
        check: bool,
        #[arg(long, help = "Shorthand for --format json")]
        json: bool,
        #[command(flatten)]
        render: RenderArgs,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show token savings analytics
    Gain {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        #[arg(long, help = "Show per-call history")]
        history: bool,
        #[arg(long, help = "Show the per-model cost-estimate table")]
        cost_estimate: bool,
        #[arg(
            long,
            help = "Price savings against your OWN transcript spend mix (real $ saved)"
        )]
        economics: bool,
        #[arg(
            long,
            help = "Aggregate savings across all indexed projects (ignores --path)"
        )]
        global: bool,
    },
    #[cfg(feature = "forensics")]
    /// Show absolute token spend and USD cost from agent transcripts
    Usage {
        /// Breakdown dimension
        #[arg(value_enum, default_value = "daily")]
        group: usage::Group,
        /// Only count records on/after this date (YYYY-MM-DD)
        #[arg(long)]
        since: Option<String>,
        /// Only count records on/before this date (YYYY-MM-DD)
        #[arg(long)]
        until: Option<String>,
        /// Aggregate across all projects (default: current repo only)
        #[arg(long)]
        all_projects: bool,
        /// How to derive cost: auto | calculate | display
        #[arg(long, value_enum, default_value = "auto")]
        cost_mode: usage::CostMode,
        /// Emit a compact one-line summary for a status bar hook
        #[arg(long)]
        statusline: bool,
        /// Emit machine-readable JSON instead of a table
        #[arg(long)]
        json: bool,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Pack focused repository context for AI tools that cannot call tokenix hooks
    Pack {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        #[arg(long, alias = "mode", value_enum, default_value = "plan")]
        profile: pack::PackProfile,
        #[arg(long, default_value_t = 8_000)]
        budget: usize,
        #[arg(long, value_enum, default_value = "markdown")]
        format: pack::PackFormat,
        #[arg(long, help = "Pack only changed files plus focused context")]
        changed: bool,
        #[arg(long, help = "Pack files changed since this git ref")]
        since: Option<String>,
        #[arg(long, help = "Include per-file token map and safety report")]
        token_map: bool,
        #[arg(short, long, help = "Write pack output to a file instead of stdout")]
        output: Option<PathBuf>,
    },
    #[cfg(feature = "forensics")]
    /// Run a reproducible token-savings benchmark
    Benchmark {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        #[arg(long, help = "Refresh index metadata before measuring")]
        refresh_index: bool,
        #[arg(long, help = "Emit machine-readable benchmark summary")]
        json: bool,
    },
    /// Install hook for one or more AI coding tools
    InstallHook {
        #[arg(
            long,
            value_enum,
            default_value = "all",
            help = "Target tool (default: every agent this build supports; see possible values)"
        )]
        tool: Tool,
        #[arg(
            long = "local",
            help = "Install workspace-local config where supported (Claude Code, Copilot, OpenCode, Antigravity)"
        )]
        local: bool,
    },
    /// Remove tokenix hooks
    RemoveHook {
        #[arg(long, value_enum, default_value = "all")]
        tool: Tool,
        #[arg(long = "local")]
        local: bool,
    },
    /// Copy this executable to a per-user bin directory on PATH (global install)
    InstallBinary,
    /// Check for or install updates from GitHub releases
    #[command(alias = "self-update", alias = "upgrade")]
    Update {
        /// Check if an update is available without downloading or installing
        #[arg(short, long)]
        check: bool,
        /// Force update or reinstall even if already at latest version
        #[arg(short, long)]
        force: bool,
        /// Automatically update if a new version is available
        #[arg(long)]
        auto: bool,
        /// Enable automatic background updates
        #[arg(long, conflicts_with = "disable_auto")]
        enable_auto: bool,
        /// Disable automatic background updates
        #[arg(long, conflicts_with = "enable_auto")]
        disable_auto: bool,
        /// Output update status in JSON format
        #[arg(long)]
        json: bool,
        /// No-op, kept so existing update scripts keep working
        #[arg(long = "directml", hide = true)]
        _directml: bool,
        /// Target a specific version tag (e.g. "v0.64.1") instead of latest
        #[arg(long)]
        version: Option<String>,
        /// Custom destination path for the installed binary
        #[arg(long)]
        target_path: Option<PathBuf>,
        /// Internal: run background check and optional auto-update
        #[arg(long, hide = true)]
        check_background: bool,
    },
    /// Show index statistics
    Stats {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show a directory tree map with token counts per file/folder
    Tokenmap {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        #[arg(long, help = "Output format: text | html", default_value = "text")]
        format: String,
        #[arg(
            short,
            long,
            help = "Output file path for html format",
            default_value = "tokenmap.html"
        )]
        output: String,
    },
    /// Diagnose the install and what each agent loads into every request
    /// (instruction files, skills, hooks)
    Doctor {
        /// Machine-readable report of the agent setups
        #[arg(long, conflicts_with = "fix")]
        json: bool,
        /// Set aside (as `.toml.bak`) filter files whose rules cannot compile and
        /// that only replace bundled filters, so the bundled version applies again
        #[arg(long)]
        fix: bool,
    },
    /// Trust this repo's .tokenix/filters so they are applied (SHA-256 pinned)
    Trust {
        /// Show trust state without changing it
        #[arg(long)]
        status: bool,
    },
    /// Revoke trust for this repo's .tokenix/filters
    Untrust,
    /// Generate and manage per-command output filters
    Filter {
        #[command(subcommand)]
        action: Option<FilterAction>,
    },
    /// Run a command and compress its output using tokenix filters (used by PreToolUse rewrite)
    Run {
        /// Command to execute
        command: String,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        /// Shell used to execute the command: auto (sh; on Windows the Git Bash it was launched from, else cmd), or pwsh/powershell
        #[arg(long, default_value = "auto")]
        shell: String,
        /// Print the command's raw stdout/stderr unmodified (no compression,
        /// dedup, or recall stash). For a script/pipeline that consumes the
        /// exact output — auto-detecting that case is not reliable (the agent
        /// harness's own stdout capture looks identical to a pipe), so this is
        /// an explicit opt-out. Also set by TOKENIX_RAW=1.
        #[arg(long)]
        raw: bool,
    },
    /// Wrap another MCP server and compress its tool results before they reach
    /// the agent (the only path that reaches MCP output — hooks cannot)
    McpProxy {
        /// Label for this server in `tokenix gain` (defaults to the program name)
        #[arg(long)]
        name: Option<String>,
        /// Server command after `--`, e.g. `-- npx -y some-mcp-server`
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Print an output stashed by a previous compressed run (see the key in a
    /// `[tokenix: ...]` marker) — recovery without re-running the command
    Retrieve {
        /// Stash key from a tokenix marker
        key: String,
        /// Extract a 1-based line or range (e.g. `42`, `10-40`, `50-`, `-20`)
        #[arg(long)]
        lines: Option<String>,
        /// Print only the first N matching lines
        #[arg(long)]
        head: Option<usize>,
        /// Print only the last N matching lines
        #[arg(long)]
        tail: Option<usize>,
        /// Keep only lines matching a regex (smart-case: case-insensitive if lowercase)
        #[arg(long)]
        grep: Option<String>,
    },
    #[cfg(feature = "forensics")]
    /// Audit MCP/tool "weight" of the effective system prompt across AI agents
    PromptAudit {
        /// Which agent to audit (default: all that have config)
        #[arg(long, value_enum, default_value = "all")]
        agent: AuditAgent,
        /// Emit machine-readable JSON instead of a human report
        #[arg(long)]
        json: bool,
        /// Include token-saving recommendations
        #[arg(long)]
        recommend: bool,
        /// Show the prompt weight of tokenix's own MCP tool schemas
        #[arg(long)]
        profile_impact: bool,
    },
    #[cfg(feature = "forensics")]
    /// Summarize token economy risks for this session/repository
    SessionAudit {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
        /// Emit machine-readable JSON instead of a human report
        #[arg(long)]
        json: bool,
        /// Check prompt-cache hygiene inputs such as MCP churn and hook/index freshness
        #[arg(long)]
        cache_hygiene: bool,
    },
    #[cfg(feature = "forensics")]
    /// Environment facts sessions in this repository keep rediscovering by
    /// failing at them (`pytest` missing, `python -m pytest` works). Report
    /// only: prints lines for AGENTS.md / CLAUDE.md, injects nothing
    Facts {
        /// Repository to report on
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Which agent's transcript history to scan
        #[arg(long, value_enum, default_value = "all")]
        agent: ConversationAgent,
        /// Sessions a failure must recur in before it is reported as a fact
        #[arg(long, default_value_t = 3)]
        min_sessions: usize,
        /// Only scan transcripts modified in the last N days (0 = no limit)
        #[arg(long, default_value_t = 30)]
        since_days: u64,
        /// Read every project's transcripts, not only this repository's
        #[arg(long)]
        all_projects: bool,
        /// Print only the Markdown lines, ready to paste into an instructions file
        #[arg(long, conflicts_with = "json")]
        md: bool,
        /// Emit machine-readable JSON instead of a human report
        #[arg(long)]
        json: bool,
    },
    #[cfg(feature = "forensics")]
    /// Scan agent transcripts for missed savings: replay the current filters
    /// over historical command outputs and rank recoverable + uncovered waste
    Discover {
        /// Which agent's transcript history to scan
        #[arg(long, value_enum, default_value = "all")]
        agent: ConversationAgent,
        /// Max rows per section
        #[arg(long, default_value_t = 15)]
        top: usize,
        /// Only scan transcripts modified in the last N days (0 = no limit)
        #[arg(long, default_value_t = 30)]
        since_days: u64,
        /// Emit machine-readable JSON instead of a human report
        #[arg(long)]
        json: bool,
    },
    #[cfg(feature = "forensics")]
    /// Audit local AI conversation histories for token-waste patterns
    ConversationAudit {
        /// Which agent's conversation history to audit
        #[arg(long, value_enum, default_value = "all")]
        agent: ConversationAgent,
        /// Minimum assistant-visible string size to classify
        #[arg(long, default_value_t = 5000)]
        min_chars: usize,
        /// Max findings to keep in the report
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Emit machine-readable JSON instead of a human report
        #[arg(long)]
        json: bool,
        /// Emit ready-to-run `tokenix filter generate` commands for command-output
        /// waste that has no filter yet (closes the audit -> action loop)
        #[arg(long)]
        generate: bool,
    },
    /// Manage context artifacts (non-code files in .tokenix/artifacts.json)
    #[command(subcommand)]
    Artifacts(ArtifactsAction),
    /// Hook handler called by AI tools (not for direct use)
    Hook,
    /// Antigravity hook handler (not for direct use)
    HookAntigravity,
    /// PostToolUse hook handler for output compression (not for direct use)
    HookPost,
    /// Run as a Model Context Protocol (MCP) server over stdin/stdout
    Mcp,
    /// Generate agent ignore files (.claudeignore, .geminiignore, etc.) from .gitignore
    GenerateIgnores {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
}

#[derive(Subcommand)]
enum ArtifactsAction {
    /// List all context artifacts
    List {
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
    /// Show the content of a context artifact
    Show {
        name: String,
        #[arg(short, long, default_value = ".")]
        path: PathBuf,
    },
}

#[derive(Subcommand)]
enum FilterAction {
    /// List top Bash commands by tokens wasted (no custom filter yet)
    List {
        /// Optional index from the list to see detailed command invocations
        index: Option<usize>,
    },
    /// List active user and bundled output filters
    Active,
    #[cfg(feature = "authoring")]
    /// Generate a TOML filter for a command using an AI CLI
    Generate {
        /// Base command name (e.g. cargo, git). Omit to select from the list.
        command: Option<String>,
    },
    #[cfg(feature = "authoring")]
    /// Record real command output into .tokenix/recordings for richer generation
    Record {
        #[command(subcommand)]
        action: RecordAction,
    },
    /// Run the embedded [[tests]] golden cases of user/project filter files
    Verify {
        /// Verify a single filter by name (default: all user + project filters)
        name: Option<String>,
        /// Fail when a filter has no embedded tests
        #[arg(long)]
        require_all: bool,
    },
    /// Explain how a shell command resolves through the filter chain (without running it)
    Explain {
        /// Shell command to resolve (quote it: "cargo test --all")
        command: String,
        /// Emit machine-readable JSON instead of text
        #[arg(long)]
        json: bool,
        /// Show before/after tokens from the matched filter's embedded sample output
        #[arg(long)]
        preview: bool,
    },
}

#[cfg(feature = "authoring")]
#[derive(Subcommand)]
enum RecordAction {
    /// Start capturing command output (optionally limited to one command)
    Start {
        /// Base command to capture (e.g. cargo). Omit to capture everything.
        command: Option<String>,
    },
    /// Stop capturing and show a summary of what was recorded
    Stop,
    /// Show whether a session is active and what has been captured
    Status,
}

#[cfg(feature = "tui")]
/// The shell entry a direct command should be redirected to, or `None` when it
/// must keep printing: not a terminal, `--no-tui`/`TOKENIX_NO_TUI`, or the
/// invocation asked for output the tab cannot represent (JSON, a status line,
/// a file/HTML target, a drill-down index, `--history`, `--economics`, …).
///
/// This table is the single place that decides CLI-vs-shell. Agent-facing
/// commands are absent on purpose — a hook, `run`, `mcp` or `query` must never
/// be answered with a terminal UI.
fn tui_entry_for(command: &Commands) -> Option<tui::Entry> {
    let (machine, entry) = tui_target(command)?;
    tui::should_open(machine).then_some(entry)
}

#[cfg(feature = "tui")]
/// The pure half of the rule: where a command *would* open and whether this
/// invocation demands plain output. Split out from the TTY gate so the whole
/// table is unit-testable.
fn tui_target(command: &Commands) -> Option<(bool, tui::Entry)> {
    // (this invocation needs plain output, where it would open)
    let (machine, entry) = match command {
        Commands::Stats { path } => (elsewhere(path), tui::Entry::tab(tui::Cmd::Stats)),
        Commands::Doctor { fix, json } => (*fix || *json, tui::Entry::tab(tui::Cmd::Doctor)),
        // Exhaustive on purpose: destructuring every field means a new flag
        // cannot be added without the compiler forcing a decision here, which
        // is how flags stopped being silently dropped by the redirect.
        Commands::Tokenmap {
            format,
            path,
            output: _,
        } => (
            !format.eq_ignore_ascii_case("text") || elsewhere(path),
            tui::Entry::tab(tui::Cmd::Tokenmap),
        ),
        Commands::Gain {
            history,
            cost_estimate,
            economics,
            global,
            path,
        } => (
            // The Gain tab renders the headline + source split + tables and
            // toggles the cost table; per-call history and the transcript-mix
            // economics view have no tab equivalent, so they stay on stdout.
            *history || *economics || elsewhere(path),
            tui::Entry {
                tab: tui::Cmd::Gain,
                global: *global,
                gain_cost: *cost_estimate,
                ..tui::Entry::default()
            },
        ),
        Commands::Usage {
            group,
            since,
            until,
            all_projects,
            cost_mode,
            statusline,
            json,
            path,
        } => (
            *json
                || *statusline
                || since.is_some()
                || until.is_some()
                || elsewhere(path)
                // The tab re-runs `usage <group> [--all-projects]`; anything
                // else the invocation asked for would be silently dropped.
                || !matches!(cost_mode, usage::CostMode::Auto),
            tui::Entry {
                tab: tui::Cmd::Usage,
                usage_group: usage_tab_index(group)?,
                global: *all_projects,
                ..tui::Entry::default()
            },
        ),
        Commands::Discover {
            agent,
            top,
            since_days,
            json,
        } => (
            *json || *top != 15 || *since_days != 30 || !matches!(agent, ConversationAgent::All),
            tui::Entry::tab(tui::Cmd::Discover),
        ),
        Commands::PromptAudit {
            agent,
            json,
            recommend,
            profile_impact,
        } => (
            *json || *recommend || *profile_impact || !matches!(agent, AuditAgent::All),
            tui::Entry::tab(tui::Cmd::Audit),
        ),
        Commands::Filter { action } => match action {
            None | Some(FilterAction::Active) => (false, tui::Entry::tab(tui::Cmd::Filters)),
            // `filter list` ranks unfiltered commands — that is the Studio
            // tab's left column, which also offers record/generate on it.
            Some(FilterAction::List { index }) => {
                (index.is_some(), tui::Entry::tab(tui::Cmd::Studio))
            }
            _ => return None,
        },
        _ => return None,
    };
    Some((machine, entry))
}

#[cfg(feature = "tui")]
/// True when `--path` points somewhere other than the current directory. The
/// shell always reports on the repo it was opened in, so a foreign `--path`
/// must keep printing instead of silently answering about the wrong project.
fn elsewhere(path: &Path) -> bool {
    path != Path::new(".")
}

#[cfg(feature = "tui")]
/// Usage breakdown → Usage tab index, or `None` for a breakdown the tab cannot
/// cycle to (weekly / monthly), which therefore keeps printing.
fn usage_tab_index(group: &usage::Group) -> Option<usize> {
    match group {
        usage::Group::Daily => Some(0),
        usage::Group::Model => Some(1),
        usage::Group::Blocks => Some(2),
        usage::Group::Project => Some(3),
        usage::Group::Session => Some(4),
        _ => None,
    }
}

fn find_repo_root(start: &Path) -> PathBuf {
    store::find_project_root(start)
}

/// Load an agent's JSON config for in-place editing. An unreadable/invalid file
/// is an error, never an empty object: falling back to `{}` here would make the
/// subsequent write silently replace the user's whole configuration.
fn load_agent_config(path: &Path) -> Result<serde_json::Value> {
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let raw = std::fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON ({e}) — refusing to overwrite it. \
             Fix or move the file, then re-run.",
            path.display()
        )
    })
}

/// Returns the tokenix binary path, normalized for use in config files.
/// On Windows returns forward-slash path so shell scripts work cross-platform.
fn tokenix_bin_path() -> Result<String> {
    let exe = std::env::current_exe()?;
    // Normalize to forward slashes so generated shell and JSON configs work on Windows too.
    Ok(exe.to_string_lossy().replace('\\', "/"))
}

fn hook_command(tokenix_bin: &str, subcommand: &str) -> String {
    format!("\"{}\" {}", tokenix_bin, subcommand)
}

fn should_check_update_on_start(command: Option<&Commands>) -> bool {
    !matches!(
        command,
        Some(
            Commands::Update { .. }
                | Commands::Hook
                | Commands::HookAntigravity
                | Commands::HookPost
                | Commands::Mcp
                | Commands::McpProxy { .. }
                | Commands::Run { .. }
                | Commands::Pack { .. }
                | Commands::Read { .. }
                | Commands::Retrieve { .. }
        )
    )
}

/// Escape text placed in HTML element content or attribute values.
fn html_escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn main() -> Result<()> {
    // Build the command via the factory so the wordmark banner and grouped
    // command catalog (both runtime-colored) can be attached as styled help.
    let mut cmd = Cli::command()
        .before_help(banner())
        .after_help(help_catalog());
    let matches = cmd.clone().get_matches();
    let cli = Cli::from_arg_matches(&matches)?;

    // `tokenix ... | head` closes stdout early; the default SIGPIPE handling in
    // Rust turns the next `println!` into a panic (exit 101) with an ugly
    // "failed printing to stdout" message. Restore the Unix default so the
    // process just ends quietly, like every other CLI in a pipeline.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    // `--no-tui` is just the flag form of the env every nested tokenix already
    // honors, so a single check covers both the flag and self-exec'd children.
    if cli.no_tui {
        set_env_override(NO_TUI_ENV, "1");
    }

    // Only foreground, human invocations trigger the background updater. Hooks,
    // MCP and commands used by agents must keep their latency and output contract.
    // In particular, do this before the bare command enters the TUI.
    if std::io::stdout().is_terminal() && should_check_update_on_start(cli.command.as_ref()) {
        self_update::maybe_print_update_hint();
    }

    // Bare `tokenix`: launch the interactive launcher on a TTY (one cursor menu
    // over the human commands), else fall back to the grouped help for pipes/CI.
    let command = match cli.command {
        Some(command) => command,
        None => {
            #[cfg(feature = "tui")]
            if tui::should_open(false) {
                return tui::run();
            }
            cmd.print_help()?;
            println!();
            std::process::exit(0);
        }
    };

    // One visual interface: a human report command run on a terminal opens the
    // shell on its own tab instead of printing a second, divergent rendering.
    // `machine` is the per-command "this invocation asked for text I must not
    // swallow" test — JSON, a status line, a file/HTML target, or a flag the
    // tab cannot express. Agent-facing commands (hook, run, mcp, query, …) are
    // deliberately absent from this table.
    // Route the TUI through the same error handler as everything else — a bare
    // `return` here propagated to `fn main`'s `Result`, which Rust reports by
    // panicking-style exit 101 instead of the documented exit 1.
    #[cfg(feature = "tui")]
    if let Some(entry) = tui_entry_for(&command) {
        finish(tui::run_entry(entry));
    }

    let res = match command {
        Commands::Index {
            path,
            force,
            if_stale,
            cpu_profile,
            jobs,
            no_embed: _,
            _embed_batch: _,
            _model: _,
            no_low_priority,
        } => {
            configure_index_limits(cpu_profile, jobs);
            // PC-friendliness: indexing is the one long CPU-bound run; drop to
            // below-normal priority unless the user opts out (flag or env).
            if !no_low_priority && std::env::var_os("TOKENIX_FOREGROUND").is_none() {
                indexer::lower_process_priority();
            }
            cmd_index(&path, force, if_stale)
        }
        Commands::Read {
            file,
            symbol,
            lines,
            mode,
            json,
            path,
        } => cmd_read(
            &file,
            symbol.as_deref(),
            lines.as_deref(),
            mode.as_deref(),
            json,
            &path,
        ),
        Commands::Symbols {
            query,
            limit,
            kind,
            json,
            path,
        } => cmd_symbols(&query, limit, kind.as_deref(), json, &path),
        Commands::Callers {
            symbol,
            depth,
            limit,
            json,
            render,
            path,
        } => cmd_graph_relations(&symbol, depth, limit, json, &render, &path, true),
        Commands::Callees {
            symbol,
            limit,
            json,
            render,
            path,
        } => cmd_graph_relations(&symbol, 1, limit, json, &render, &path, false),
        Commands::Flow {
            symbol,
            depth,
            limit,
            render,
            path,
        } => cmd_flow(&symbol, depth, limit, &render, &path),
        Commands::Path {
            from,
            to,
            max_depth,
            json,
            render,
            path,
        } => cmd_path(&from, &to, max_depth, json, &render, &path),
        Commands::Deps {
            file,
            reverse,
            transitive,
            json,
            render,
            path,
        } => cmd_deps(&file, reverse, transitive, json, &render, &path),
        Commands::Blast {
            since,
            depth,
            limit,
            json,
            render,
            path,
        } => cmd_blast(&since, depth, limit, json, &render, &path),
        Commands::Modules {
            top,
            json,
            render,
            path,
        } => cmd_modules(top, json, &render, &path),
        Commands::Cycles {
            kind,
            limit,
            check,
            json,
            render,
            path,
        } => cmd_cycles(kind, limit, check, json, &render, &path),
        Commands::Gain {
            path,
            history,
            cost_estimate,
            economics,
            global,
        } => {
            if global {
                cmd_gain_global(history, cost_estimate, economics)
            } else {
                cmd_gain(&path, history, cost_estimate, economics)
            }
        }
        #[cfg(feature = "forensics")]
        Commands::Usage {
            group,
            since,
            until,
            all_projects,
            cost_mode,
            statusline,
            json,
            path,
        } => usage::run(usage::Options {
            group,
            since,
            until,
            all_projects,
            cost_mode,
            statusline,
            json,
            path,
        }),
        Commands::Pack {
            path,
            profile,
            budget,
            format,
            changed,
            since,
            token_map,
            output,
        } => cmd_pack(
            &path, profile, budget, format, changed, since, token_map, output,
        ),
        #[cfg(feature = "forensics")]
        Commands::Benchmark {
            path,
            refresh_index,
            json,
        } => {
            let repo_root = find_repo_root(&path);
            benchmark::run_benchmark(&repo_root, refresh_index, json)
        }
        Commands::InstallHook { tool, local } => cmd_install_hook(tool, local),
        Commands::InstallBinary => cmd_install_binary(),
        Commands::Update {
            check,
            force,
            auto,
            enable_auto,
            disable_auto,
            json,
            _directml: _,
            version,
            target_path,
            check_background,
        } => self_update::run_update(self_update::UpdateOptions {
            check,
            force,
            auto,
            enable_auto,
            disable_auto,
            json,
            version: version.clone(),
            target_path: target_path.clone(),
            check_background,
        }),
        Commands::RemoveHook { tool, local } => cmd_remove_hook(tool, local),
        Commands::Stats { path } => cmd_stats(&path),
        Commands::Tokenmap {
            path,
            format,
            output,
        } => cmd_tokenmap(&path, &format, &output),
        Commands::Doctor { json: true, .. } => doctor::run_json(),
        Commands::Doctor { fix, .. } => doctor::run_doctor(fix),
        Commands::Filter { action } => {
            let repo_root = find_repo_root(&PathBuf::from("."));
            // A TTY already went to the Filters tab in `tui_entry_for`; getting
            // here means plain output was asked for (pipe / --no-tui / CI).
            let Some(action) = action else {
                return cmd_filter::cmd_filter_list(None, &repo_root);
            };
            match action {
                FilterAction::List { index } => cmd_filter::cmd_filter_list(index, &repo_root),
                FilterAction::Active => cmd_filter::cmd_filter_active(),
                #[cfg(feature = "authoring")]
                FilterAction::Generate { command } => {
                    cmd_filter::cmd_filter_generate(command, &repo_root)
                }
                #[cfg(feature = "authoring")]
                FilterAction::Record { action } => match action {
                    RecordAction::Start { command } => {
                        cmd_filter::cmd_filter_record_start(command, &repo_root)
                    }
                    RecordAction::Stop => cmd_filter::cmd_filter_record_stop(&repo_root),
                    RecordAction::Status => cmd_filter::cmd_filter_record_status(&repo_root),
                },
                FilterAction::Verify { name, require_all } => {
                    cmd_filter::cmd_filter_verify(name.as_deref(), require_all)
                }
                FilterAction::Explain {
                    command,
                    json,
                    preview,
                } => cmd_filter::cmd_filter_explain(&command, json, preview),
            }
        }
        Commands::Trust { status } => cmd_filter::cmd_trust(status),
        Commands::Untrust => cmd_filter::cmd_untrust(),
        Commands::Run {
            command,
            path,
            shell,
            raw,
        } => {
            // `--path` defaults to "."; only pass a real override through so the
            // normal case keeps the caller's cwd untouched.
            let cwd = (path != Path::new(".")).then_some(path);
            let raw = raw || std::env::var("TOKENIX_RAW").is_ok_and(|v| v == "1" || v == "true");
            let code = if raw {
                compress::run_command_raw(&command, &shell, cwd.as_deref())?
            } else {
                compress::run_command_and_compress(&command, &shell, cwd.as_deref())?
            };
            std::process::exit(code);
        }
        Commands::McpProxy { name, command } => {
            let label = name.unwrap_or_else(|| {
                command
                    .first()
                    .map(|p| {
                        std::path::Path::new(p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.clone())
                    })
                    .unwrap_or_else(|| "mcp".to_string())
            });
            let code = mcp_proxy::run_proxy(&label, &command)?;
            std::process::exit(code);
        }
        Commands::Retrieve {
            key,
            lines,
            head,
            tail,
            grep,
        } => match recall::retrieve(&key) {
            Some(content) => {
                if lines.is_none() && head.is_none() && tail.is_none() && grep.is_none() {
                    print!("{content}");
                } else {
                    let sliced = recall::slice_output(
                        &content,
                        lines.as_deref(),
                        head,
                        tail,
                        grep.as_deref(),
                    )?;
                    print!("{sliced}");
                }
                Ok(())
            }
            None => {
                anyhow::bail!("no stashed output for key `{key}` (it may have been pruned)")
            }
        },
        #[cfg(feature = "forensics")]
        Commands::PromptAudit {
            agent,
            json,
            recommend,
            profile_impact,
        } => {
            let filter = match agent {
                AuditAgent::Claude => Some(mcp_audit::Agent::ClaudeCode),
                AuditAgent::Codex => Some(mcp_audit::Agent::Codex),
                AuditAgent::Copilot => Some(mcp_audit::Agent::Copilot),
                AuditAgent::OpenCode => Some(mcp_audit::Agent::OpenCode),
                AuditAgent::Antigravity => Some(mcp_audit::Agent::Antigravity),
                AuditAgent::All => None,
            };
            let cwd = std::env::current_dir()?;
            mcp_audit::run_audit(filter, json, recommend, profile_impact, &cwd)
        }
        #[cfg(feature = "forensics")]
        Commands::SessionAudit {
            path,
            json,
            cache_hygiene,
        } => cmd_session_audit(&path, json, cache_hygiene),
        #[cfg(feature = "forensics")]
        Commands::Facts {
            path,
            agent,
            min_sessions,
            since_days,
            all_projects,
            md,
            json,
        } => envfacts::run(envfacts::Options {
            agent: agent.to_audit_agent(),
            path,
            min_sessions,
            since_days,
            all_projects,
            json,
            markdown: md,
        }),
        #[cfg(feature = "forensics")]
        Commands::Discover {
            agent,
            top,
            since_days,
            json,
        } => discover::run(discover::Options {
            agent: agent.to_audit_agent(),
            top,
            json,
            since_days,
        }),
        #[cfg(feature = "forensics")]
        Commands::ConversationAudit {
            agent,
            min_chars,
            limit,
            json,
            generate,
        } => conversation_audit::run(conversation_audit::Options {
            agent: agent.to_audit_agent(),
            min_chars,
            limit,
            json,
            generate,
        }),
        Commands::Artifacts(action) => match action {
            ArtifactsAction::List { path } => cmd_artifacts_list(&path),
            ArtifactsAction::Show { name, path } => cmd_artifacts_show(&path, &name),
        },
        Commands::Hook => {
            // Hook is a short-lived subprocess: limit thread pools before any init.
            // RAYON_NUM_THREADS prevents rayon from spawning N_CPU worker threads.
            // SAFETY: single-threaded here, no other threads spawned yet.
            #[allow(unused_unsafe)]
            unsafe {
                std::env::set_var("RAYON_NUM_THREADS", "1");
            }
            if let Err(e) = guard_hook(|| hook::run_hook(false)) {
                eprintln!("tokenix hook fail-open: {e:?}");
            }
            std::process::exit(0);
        }
        Commands::HookAntigravity => {
            #[allow(unused_unsafe)]
            unsafe {
                std::env::set_var("RAYON_NUM_THREADS", "1");
            }
            if let Err(e) = guard_hook(|| hook::run_hook(true)) {
                println!(
                    "{}",
                    serde_json::json!({
                        "decision": "allow",
                        "reason": format!("tokenix fail-open: {e}")
                    })
                );
            }
            std::process::exit(0);
        }
        Commands::HookPost => {
            #[allow(unused_unsafe)]
            unsafe {
                std::env::set_var("RAYON_NUM_THREADS", "1")
            };
            if let Err(e) = guard_hook(compress::run_hook_post) {
                eprintln!("tokenix hook-post fail-open: {e:?}");
            }
            std::process::exit(0);
        }
        Commands::Mcp => {
            #[allow(unused_unsafe)]
            unsafe {
                std::env::set_var("RAYON_NUM_THREADS", "1");
            }
            mcp::run_mcp_server()
        }
        Commands::GenerateIgnores { path } => cmd_generate_ignores(&path),
    };

    finish(res)
}

/// Run a hook entry point so a panic becomes an ordinary `Err`.
///
/// The fail-open contract is "exit 0 on any error", but it was only wired for
/// `Err`: a panic unwound past these arms and the process exited 101 with a
/// Rust backtrace on stderr. For Claude Code that is a non-blocking error the
/// user sees for every command; for Antigravity the `decision:allow` line never
/// gets printed, which is the one outcome the contract exists to prevent.
///
/// The panic message still reaches stderr through the default hook, so nothing
/// is swallowed — it just no longer decides the exit code. `run_hook` calls
/// `process::exit` on its own success paths, and an `exit` inside
/// `catch_unwind` terminates normally, so the guard is transparent there.
fn guard_hook(f: impl FnOnce() -> Result<()>) -> Result<()> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(_) => Err(anyhow::anyhow!("panicked (failing open)")),
    }
}

/// Single exit path: print the error and exit 1, or exit 0. Never returns.
fn finish(res: Result<()>) -> ! {
    if let Err(ref e) = res {
        eprintln!("Error: {:?}", e);
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn set_env_default(key: &str, value: impl ToString) {
    #[allow(unused_unsafe)]
    unsafe {
        if std::env::var(key).is_err() {
            std::env::set_var(key, value.to_string());
        }
    }
}

fn set_env_override(key: &str, value: impl ToString) {
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var(key, value.to_string());
    }
}

fn configure_index_limits(profile: CpuProfile, jobs: Option<usize>) {
    if matches!(profile, CpuProfile::Low) {
        set_env_override("RAYON_NUM_THREADS", jobs.unwrap_or(1).max(1));
        return;
    }
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    set_env_default("RAYON_NUM_THREADS", jobs.unwrap_or(cpus).max(1));
}

fn cmd_index(path: &Path, force: bool, if_stale: bool) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("path does not exist: {}", path.display());
    }
    let repo_root = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    if if_stale && !force {
        let staleness = store::index_staleness(&repo_root);
        if !staleness.stale {
            return Ok(());
        }
    }

    println!(
        "{} indexing {}",
        "tokenix".bold(),
        repo_root.display().to_string().cyan()
    );

    let start = std::time::Instant::now();
    let mut progress = |msg: &str| println!("  {}", msg);
    let (result, stats) = indexer::index_repo_with_options(
        &repo_root,
        indexer::IndexOptions {
            force,
            inline: false,
        },
        &mut progress,
    )?;

    println!(
        "\n{} in {:.1}s",
        "Done".green().bold(),
        start.elapsed().as_secs_f64()
    );
    println!(
        "  Files: {} indexed, {} skipped, {} errors",
        result.indexed, result.skipped, result.errors
    );
    println!(
        "  Index: {} chunks, {} tokens stored",
        stats.chunks,
        format_num(stats.total_tokens)
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_pack(
    path: &Path,
    profile: pack::PackProfile,
    budget: usize,
    format: pack::PackFormat,
    changed: bool,
    since: Option<String>,
    token_map: bool,
    output: Option<PathBuf>,
) -> Result<()> {
    let repo_root = find_repo_root(path);
    freshness::refresh_and_announce(&repo_root);
    let options = pack::PackOptions {
        profile,
        budget,
        format,
        changed,
        since,
        token_map,
    };
    let content = pack::build_pack(&repo_root, options)?;
    pack::write_or_print(output, &content)
}

#[cfg(feature = "forensics")]
fn cmd_session_audit(path: &Path, json: bool, cache_hygiene: bool) -> Result<()> {
    let repo_root = find_repo_root(path);
    let conn = store::open_db(&repo_root, false)?;
    let stats = if let Some(conn) = &conn {
        Some(store::count_stats(conn)?)
    } else {
        None
    };
    let stale = conn.as_ref().map(|_| store::index_staleness(&repo_root));
    let age = store::get_index_age(&repo_root);
    let hooks = store::read_hook_log(&repo_root);
    let prompt = mcp_audit::audit_summary(None, &repo_root);

    let mut recommendations = Vec::new();
    if stats.is_none() {
        recommendations.push("index missing: run `tokenix index .`".to_string());
    }
    if stale.as_ref().is_some_and(|s| s.stale) {
        recommendations.push("index stale: run `tokenix index . --if-stale`".to_string());
    }
    if hooks.is_empty() {
        recommendations.push("no hook events found: install hooks or run a hook smoke".to_string());
    }
    if prompt.combined_tokens > 10_000 {
        recommendations.push(format!(
            "prompt weight high (~{} tok of MCP schemas + always-on context): run `tokenix prompt-audit --recommend`",
            prompt.combined_tokens
        ));
    }
    if cache_hygiene && prompt.combined_tokens > 6_000 {
        recommendations
            .push("cache hygiene: keep the MCP server list stable between sessions".to_string());
    }
    if recommendations.is_empty() {
        recommendations.push("token economy looks healthy for this repository".to_string());
    }

    if json {
        let out = serde_json::json!({
            "project": repo_root.display().to_string(),
            "index": stats.as_ref().map(|s| serde_json::json!({
                "files": s.files,
                "chunks": s.chunks,
                "tokens": s.total_tokens,
                "age_seconds": age,
                "stale": stale.as_ref().map(|s| s.stale).unwrap_or(false),
                "reason": stale.as_ref().map(|s| s.reason.clone()).unwrap_or_default(),
            })),
            "hook_events": hooks.len(),
            "prompt_audit": {
                "combined_tokens": prompt.combined_tokens,
                "warnings": prompt.warnings,
            },
            "cache_hygiene": cache_hygiene.then(|| serde_json::json!({
                "stable_prefix_risk": prompt.combined_tokens > 6_000 || stale.as_ref().is_some_and(|s| s.stale),
                "index_stale": stale.as_ref().map(|s| s.stale).unwrap_or(false),
            })),
            "recommendations": recommendations,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("{}", "tokenix session-audit".bold());
    println!("Project: {}", repo_root.display());
    if let Some(stats) = stats {
        println!(
            "Index: {} files, {} chunks, {} tokens{}",
            stats.files,
            stats.chunks,
            format_num(stats.total_tokens),
            age.map(|a| format!(", age {:.0}s", a)).unwrap_or_default()
        );
    } else {
        println!("{}", "Index: missing".yellow());
    }
    if let Some(stale) = &stale {
        let verdict = if stale.stale {
            "stale".yellow()
        } else {
            "fresh".green()
        };
        println!("Staleness: {verdict} ({})", stale.reason);
    }
    println!("Hook events: {}", hooks.len());
    println!(
        "Prompt/tool estimate: ~{} tok ({} warning(s))",
        prompt.combined_tokens,
        prompt.warnings.len()
    );
    if cache_hygiene {
        let stable = prompt.combined_tokens <= 6_000 && !stale.as_ref().is_some_and(|s| s.stale);
        println!(
            "Cache hygiene: {}",
            if stable {
                "stable enough".green()
            } else {
                "review MCP/index churn".yellow()
            }
        );
    }
    println!("\nRecommendations:");
    for rec in recommendations {
        println!("- {rec}");
    }
    Ok(())
}

fn cmd_artifacts_list(path: &Path) -> Result<()> {
    let repo_root = find_repo_root(path);
    crate::artifacts::list_artifacts(&repo_root)
}

fn cmd_artifacts_show(path: &Path, name: &str) -> Result<()> {
    let repo_root = find_repo_root(path);
    crate::artifacts::show_artifact(&repo_root, name)
}

fn open_existing_index(path: &Path) -> Result<rusqlite::Connection> {
    let repo_root = find_repo_root(path);
    // Answer against the working tree, not against the last index run.
    freshness::refresh_and_announce(&repo_root);
    store::open_db(&repo_root, false)?
        .ok_or_else(|| anyhow::anyhow!("Index not found. Run: tokenix index"))
}

fn cmd_symbols(
    query: &str,
    limit: usize,
    kind: Option<&str>,
    json: bool,
    path: &Path,
) -> Result<()> {
    if limit == 0 {
        anyhow::bail!("limit must be >= 1");
    }
    let conn = open_existing_index(path)?;
    let nodes = store::search_graph_nodes_kind(&conn, query, limit, kind)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&nodes)?);
        return Ok(());
    }
    println!(
        "{}",
        graph::format_nodes(&nodes, &format!("Symbols matching `{query}`"))
    );
    Ok(())
}

const RELATION_FORMATS: &[graph::Format] = &[
    graph::Format::Text,
    graph::Format::Json,
    graph::Format::Mermaid,
    graph::Format::Dot,
    graph::Format::Html,
];

/// The format a graph command was asked for. `--json` is the old shorthand for
/// `--format json`; a format the command cannot draw is an error, because an
/// agent cannot tell a typo from a real answer.
fn pick_format(
    render: &RenderArgs,
    json: bool,
    allowed: &[graph::Format],
) -> Result<graph::Format> {
    let format = if json {
        graph::Format::Json
    } else {
        graph::Format::parse(&render.format)?
    };
    if !allowed.contains(&format) {
        let names: Vec<&str> = allowed
            .iter()
            .map(|f| match f {
                graph::Format::Text => "text",
                graph::Format::Json => "json",
                graph::Format::Mermaid => "mermaid",
                graph::Format::Dot => "dot",
                graph::Format::Html => "html",
            })
            .collect();
        anyhow::bail!(
            "--format {:?} is not available here: expected one of {}",
            render.format,
            names.join(" | ")
        );
    }
    Ok(format)
}

/// Print `body`, or write it to `--output` and say so.
fn emit(body: &str, render: &RenderArgs, what: &str) -> Result<()> {
    match render.output.as_deref() {
        Some(dest) => {
            std::fs::write(dest, body)?;
            println!("{} {what} written to {dest}", "ok".green());
        }
        None => println!("{body}"),
    }
    Ok(())
}

fn cmd_graph_relations(
    symbol: &str,
    depth: usize,
    limit: usize,
    json: bool,
    render: &RenderArgs,
    path: &Path,
    callers: bool,
) -> Result<()> {
    if limit == 0 {
        anyhow::bail!("limit must be >= 1");
    }
    let format = pick_format(render, json, RELATION_FORMATS)?;
    let conn = open_existing_index(path)?;
    let depth = depth.max(1);
    let relations = if callers {
        store::graph_callers(&conn, symbol, depth, limit)?
    } else {
        store::graph_callees(&conn, symbol, limit)?
    };
    let title = if callers && depth > 1 {
        format!("Callers of `{symbol}` (depth {depth})")
    } else if callers {
        format!("Callers of `{symbol}`")
    } else {
        format!("Callees of `{symbol}`")
    };
    emit(
        &graph::render_relations(&relations, &title, format)?,
        render,
        &format!("{} graph", render.format),
    )
}

fn cmd_flow(
    symbol: &str,
    depth: usize,
    limit: usize,
    render: &RenderArgs,
    path: &Path,
) -> Result<()> {
    let format = pick_format(render, false, RELATION_FORMATS)?;
    let conn = open_existing_index(path)?;
    let relations = store::graph_flow(&conn, symbol, depth, limit)?;
    let title = format!("Call flow from `{symbol}`");
    emit(
        &graph::render_relations(&relations, &title, format)?,
        render,
        &format!("{} graph", render.format),
    )
}

fn cmd_path(
    from: &str,
    to: &str,
    max_depth: usize,
    json: bool,
    render: &RenderArgs,
    path: &Path,
) -> Result<()> {
    if max_depth == 0 {
        anyhow::bail!("--max-depth must be >= 1");
    }
    let format = pick_format(
        render,
        json,
        &[
            graph::Format::Text,
            graph::Format::Json,
            graph::Format::Mermaid,
            graph::Format::Dot,
        ],
    )?;
    let conn = open_existing_index(path)?;
    let report = callpath::analyze(&conn, from, to, max_depth)?;
    emit(
        &callpath::render(&report, format)?,
        render,
        &format!("call path {}", render.format),
    )
}

fn cmd_blast(
    since: &str,
    depth: usize,
    limit: usize,
    json: bool,
    render: &RenderArgs,
    path: &Path,
) -> Result<()> {
    if limit == 0 {
        anyhow::bail!("--limit must be >= 1");
    }
    let format = pick_format(
        render,
        json,
        &[
            graph::Format::Text,
            graph::Format::Json,
            graph::Format::Mermaid,
        ],
    )?;
    let repo_root = find_repo_root(path);
    let conn = open_existing_index(path)?;
    let report = blast::analyze(&conn, &repo_root, since, depth, limit)?;
    let body = match format {
        graph::Format::Json => serde_json::to_string_pretty(&report)?,
        graph::Format::Mermaid => blast::format_report_mermaid(&report),
        _ => blast::format_report(&report),
    };
    emit(&body, render, &format!("blast {}", render.format))
}

fn cmd_modules(top: usize, json: bool, render: &RenderArgs, path: &Path) -> Result<()> {
    if top == 0 {
        anyhow::bail!("--top must be >= 1");
    }
    let format = pick_format(
        render,
        json,
        &[
            graph::Format::Text,
            graph::Format::Json,
            graph::Format::Mermaid,
            graph::Format::Dot,
        ],
    )?;
    let conn = open_existing_index(path)?;
    let edges = store::load_all_graph_edges(&conn)?;
    let map = modules::detect_module_map(&edges, top);
    let body = match format {
        graph::Format::Json => serde_json::to_string_pretty(&map)?,
        graph::Format::Mermaid => modules::format_modules_mermaid(&map),
        graph::Format::Dot => modules::format_modules_dot(&map),
        _ if map.modules.is_empty() => {
            "No modules found. Run `tokenix index` first, or the graph is too small.".to_string()
        }
        _ => format!(
            "# Modules — {} group(s) over {} edges{}",
            map.modules.len(),
            edges.len(),
            modules::format_modules(&map.modules)
        ),
    };
    emit(&body, render, &format!("modules {}", render.format))
}

fn cmd_cycles(
    kind: cycles::CycleKind,
    limit: usize,
    check: bool,
    json: bool,
    render: &RenderArgs,
    path: &Path,
) -> Result<()> {
    if limit == 0 {
        anyhow::bail!("limit must be >= 1");
    }
    let format = pick_format(
        render,
        json,
        &[
            graph::Format::Text,
            graph::Format::Json,
            graph::Format::Mermaid,
            graph::Format::Dot,
        ],
    )?;
    let conn = open_existing_index(path)?;
    let report = cycles::analyze(&conn, kind, limit)?;
    let body = cycles::render(&report, format)?;
    emit(&body, render, &format!("cycles {}", render.format))?;
    if check && report.has_cycles() {
        anyhow::bail!("circular dependencies found");
    }
    Ok(())
}

fn cmd_deps(
    file: &str,
    reverse: bool,
    transitive: bool,
    json: bool,
    render: &RenderArgs,
    path: &Path,
) -> Result<()> {
    let format = pick_format(
        render,
        json,
        &[
            graph::Format::Text,
            graph::Format::Json,
            graph::Format::Mermaid,
            graph::Format::Dot,
        ],
    )?;
    let conn = open_existing_index(path)?;
    let mut edges = store::file_imports(&conn, file, reverse)?;

    if transitive {
        let mut seen = std::collections::HashSet::new();
        let mut frontier: Vec<String> = edges
            .iter()
            .filter_map(|e| {
                if reverse {
                    Some(e.source_path.clone())
                } else {
                    e.resolved_path.clone()
                }
            })
            .collect();
        while let Some(next) = frontier.pop() {
            if !seen.insert(next.clone()) {
                continue;
            }
            for e in store::file_imports(&conn, &next, reverse)? {
                let hop = if reverse {
                    Some(e.source_path.clone())
                } else {
                    e.resolved_path.clone()
                };
                if let Some(h) = hop {
                    if !seen.contains(&h) {
                        frontier.push(h);
                    }
                }
                edges.push(e);
            }
        }
        edges.sort_by(|a, b| (&a.source_path, a.line).cmp(&(&b.source_path, b.line)));
        edges.dedup_by(|a, b| {
            a.source_path == b.source_path && a.target == b.target && a.line == b.line
        });
    }

    let title = if reverse {
        format!("Files importing `{file}`")
    } else {
        format!("Imports of `{file}`")
    };
    let body = graph::render_imports(&edges, &title, reverse, format)?;
    emit(&body, render, &format!("imports {}", render.format))
}

fn cmd_read(
    file: &str,
    symbol: Option<&str>,
    lines_range: Option<&str>,
    mode: Option<&str>,
    json: bool,
    path: &Path,
) -> Result<()> {
    let repo_root = find_repo_root(path);
    let fp = {
        let p = std::path::Path::new(file);
        if p.exists() {
            p.to_path_buf()
        } else {
            repo_root.join(file)
        }
    };

    if !fp.exists() {
        anyhow::bail!("File not found: {}", file);
    }

    let content = std::fs::read_to_string(&fp)?;
    let file_lines: Vec<&str> = content.lines().collect();

    let rel = fp
        .strip_prefix(&repo_root)
        .unwrap_or(&fp)
        .to_string_lossy()
        .replace('\\', "/");

    if let Some(range) = lines_range {
        let parts: Vec<&str> = range.split('-').collect();
        if parts.len() == 2 {
            if let (Ok(s), Ok(e)) = (parts[0].parse::<usize>(), parts[1].parse::<usize>()) {
                let total = file_lines.len();
                if s == 0 || e == 0 || s > total || e > total || s > e {
                    anyhow::bail!("Invalid line range. File has {} lines (1-{})", total, total);
                }
                // Keep the file's own line endings: a CRLF file read back as LF
                // cannot anchor an exact-match edit.
                let slice = compress::restore_eol(
                    file_lines[s - 1..e].join("\n"),
                    compress::dominant_eol(&content),
                );
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "path": rel, "mode": "lines", "start": s, "end": e,
                            "content": slice,
                        }))?
                    );
                } else {
                    println!("{}", slice);
                }
                return Ok(());
            }
        }
        anyhow::bail!("Invalid --lines format. Use: N-M");
    }

    if let Some(sym) = symbol {
        let chunks = chunker::chunk_file(&rel, &content);
        let found: Vec<_> = chunks
            .iter()
            .filter(|c| c.symbol.to_lowercase().contains(&sym.to_lowercase()))
            .collect();
        if found.is_empty() {
            anyhow::bail!("Symbol not found: '{}'", sym);
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&found)?);
            return Ok(());
        }
        for c in found {
            println!(
                "# L{}-{} [{}] {}",
                c.start_line, c.end_line, c.kind, c.symbol
            );
            println!("{}", c.content);
        }
        return Ok(());
    }

    if json {
        // Symbol outline as data: chunk metadata without bodies keeps the
        // payload small regardless of file size.
        let outline: Vec<serde_json::Value> = chunker::chunk_file(&rel, &content)
            .iter()
            .map(|c| {
                serde_json::json!({
                    "start_line": c.start_line, "end_line": c.end_line,
                    "kind": c.kind, "symbol": c.symbol,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": rel, "mode": "outline", "lines": file_lines.len(),
                "symbols": outline,
            }))?
        );
        return Ok(());
    }

    if let Some(mode) = mode {
        let m = mode.to_lowercase();
        if m == "full" {
            println!("{content}");
        } else if m == "outline" {
            println!("{}", chunker::generate_outline(&content, &rel));
        } else if m == "signatures" {
            let chunks = chunker::chunk_file(&rel, &content);
            for c in &chunks {
                let sig = c
                    .content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim_end();
                println!("L{}: {}", c.start_line, sig);
            }
        } else if m == "diff" {
            println!("{}", chunker::generate_outline(&content, &rel));
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo_root)
                // Against HEAD: plain `git diff` misses staged edits (`git add` then
                // more edits), which are still uncommitted changes.
                .args(["diff", "HEAD", "--", &rel])
                .output();
            match out {
                Ok(o) if o.status.success() && !o.stdout.is_empty() => {
                    println!("\n# changed hunks");
                    println!("{}", String::from_utf8_lossy(&o.stdout));
                }
                Ok(o) if !o.status.success() => {
                    println!(
                        "\n(git diff failed: {})",
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                }
                _ => println!("\n(no uncommitted changes)"),
            }
        } else if m == "density" || m.starts_with("density:") {
            // A malformed or missing value is an error, not a silent 40%.
            let frac = match m.strip_prefix("density:") {
                None => 0.40,
                Some(x) => match x.trim().parse::<f64>() {
                    Ok(p) => (p / 100.0).clamp(0.05, 1.0),
                    Err(_) => anyhow::bail!(
                        "invalid --mode {m:?}: density needs a number, e.g. density:40"
                    ),
                },
            };
            println!("{}", density_filter(&file_lines, frac));
        } else {
            anyhow::bail!("unknown --mode: {mode} (use full|outline|signatures|diff|density:X)");
        }
        return Ok(());
    }

    if file_lines.len() >= 200 {
        println!("{}", chunker::generate_outline(&content, &rel));
        println!("\nUse --symbol <name> or --lines N-M to read specific parts.");
    } else {
        println!("{}", content);
    }
    Ok(())
}

/// Keep the highest-entropy lines until roughly `frac` of the file's tokens
/// remain, preserving original order and collapsing dropped runs into `…`.
/// Deterministic: ranks by Shannon byte-entropy, ties broken by line length.
fn density_filter(lines: &[&str], frac: f64) -> String {
    let total_tokens: usize = lines.iter().map(|l| chunker::count_tokens(l)).sum();
    let budget = ((total_tokens as f64) * frac).ceil() as usize;

    let mut ranked: Vec<usize> = (0..lines.len()).collect();
    ranked.sort_by(|&a, &b| {
        let ea = line_entropy(lines[a]);
        let eb = line_entropy(lines[b]);
        eb.partial_cmp(&ea)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(lines[b].len().cmp(&lines[a].len()))
            .then(a.cmp(&b))
    });

    let mut keep = vec![false; lines.len()];
    let mut used = 0usize;
    for &i in &ranked {
        if used >= budget {
            break;
        }
        keep[i] = true;
        used += chunker::count_tokens(lines[i]).max(1);
    }

    let mut out = String::new();
    let mut gap = false;
    for (i, line) in lines.iter().enumerate() {
        if keep[i] {
            out.push_str(line);
            out.push('\n');
            gap = false;
        } else if !gap {
            out.push_str("…\n");
            gap = true;
        }
    }
    out
}

/// Shannon entropy (bits) of a line's byte distribution.
fn line_entropy(line: &str) -> f64 {
    let bytes = line.trim().as_bytes();
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / len;
            -p * p.log2()
        })
        .sum()
}

fn cmd_generate_ignores(path: &Path) -> Result<()> {
    let repo_root = find_repo_root(path);
    let gitignore = repo_root.join(".gitignore");
    if !gitignore.exists() {
        anyhow::bail!("no .gitignore found at {}", repo_root.display());
    }
    let content = std::fs::read_to_string(&gitignore)?;
    let mut created = Vec::new();
    let mut skipped = Vec::new();
    for name in AGENT_IGNORE_FILES {
        let target = repo_root.join(name);
        if target.exists() {
            skipped.push(*name);
            continue;
        }
        std::fs::write(&target, &content)?;
        created.push(*name);
    }
    if !created.is_empty() {
        println!("{} created: {}", "ok".green(), created.join(", ").bold());
    }
    if !skipped.is_empty() {
        println!(
            "{} skipped (already exist): {}",
            "·".dimmed(),
            skipped.join(", ").dimmed()
        );
    }
    if created.is_empty() && !skipped.is_empty() {
        println!("{} all agent ignore files already exist", "·".dimmed());
    }
    Ok(())
}

/// Session-shape diagnostics appended to the HOOK CALLS column: sessions
/// inferred from time gaps, mean calls per session, and within-session
/// re-requests of the same tool+subject — the measurable share of the
/// "+13.8% turns" mechanism by which savings invert (arXiv 2607.12161).
fn print_session_stats(s: &gain::SessionStats) {
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "",
        "",
        "Sessions",
        format_num(s.sessions as i64)
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "",
        "",
        "Calls/session",
        format!("{:.1}", s.calls_per_session)
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "",
        "",
        "Re-requests",
        format_num(s.re_requests as i64).dimmed()
    );
}

/// Render the `gain --economics` section: real $ saved priced against the
/// user's own transcript spend mix (vs the list-price hypotheticals of
/// --cost-estimate).
fn print_economics_section(tokens_saved: i64) {
    println!();
    println!(
        "  {}",
        "ECONOMICS  (priced against YOUR spend)".bold().underline()
    );
    match gain::economics(tokens_saved) {
        Some(eco) => {
            println!(
                "  saved ≈ {}  ·  {} of your actual spend (${:.2})",
                format!("${:.2}", eco.saved_usd).green().bold(),
                format!("{:.1}%", eco.pct_of_spend).green(),
                eco.spend_usd
            );
            println!(
                "  {}",
                format!(
                    "  {} tokens saved vs {} consumed — cost-per-token derived from your \
                     transcripts' input/output/cache mix, not list prices",
                    format_num(eco.saved_tokens),
                    format_num(eco.total_tokens as i64)
                )
                .dimmed()
            );
        }
        None => println!(
            "  {}",
            "No transcript usage found to price against (see `tokenix usage`).".dimmed()
        ),
    }
}

/// Warn when the TOKENIX_DISABLED escape hatch is being overused — every
/// bypass is unfiltered output the agent paid full price for.
fn print_bypass_warning(stats: &gain::GainStats) {
    let total = stats.intercepted + stats.bypassed;
    if stats.bypassed == 0 || total == 0 {
        return;
    }
    let pct = stats.bypassed as f64 / total as f64 * 100.0;
    if pct >= 10.0 {
        println!();
        println!(
            "  {} {} command(s) bypassed via TOKENIX_DISABLED ({:.0}% of intercepted+bypassed) — remove the prefix to recover savings",
            "⚠".yellow(),
            stats.bypassed,
            pct
        );
    }
}

fn cmd_gain(path: &Path, history: bool, cost_estimate: bool, economics: bool) -> Result<()> {
    let repo_root = find_repo_root(path);
    let stats = gain::compute_gain(&repo_root);

    let project_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project");

    // ── header ────────────────────────────────────────────────────────────────
    ui::box_header(&format!("tokenix gain  ·  {}", project_name));

    if stats.total_calls == 0 {
        println!("{}", "  No hook events found in this project.".yellow());
        println!("\n  Possible causes:");
        println!("  1. tokenix hook is not installed for your AI tool");
        println!("     Run `tokenix install-hook` to fix this.");
        println!("  2. The AI tool is not calling the hook yet");
        println!("     Try reading a file or running a command in Claude Code / Copilot.");
        println!("  3. The hook is running in a different directory");
        println!("     Run `tokenix gain` in the project root (where .git exists).");
        return Ok(());
    }

    // ── token summary + hook calls (side by side) ─────────────────────────────
    println!();
    let bar = format!("[{}]", ui::bar(stats.pct_saved / 100.0, 18));
    let intercept_pct = if stats.total_calls > 0 {
        (stats.intercepted as f64 / stats.total_calls as f64) * 100.0
    } else {
        0.0
    };

    println!(
        "  {}                              {}",
        "TOKEN SUMMARY".bold().underline(),
        "HOOK CALLS".bold().underline()
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "Original (would-be)",
        format_num(stats.tokens_original).yellow(),
        "Total",
        format_num(stats.total_calls as i64)
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "After optimization",
        format_num(stats.tokens_used).cyan(),
        "Intercepted",
        format!(
            "{}  ({:.0}%)",
            format_num(stats.intercepted as i64).green(),
            intercept_pct
        )
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "Saved",
        format_num(stats.tokens_saved).green().bold(),
        "Passed through",
        format_num(stats.passed as i64).dimmed()
    );
    println!(
        "  {:<26} {:>14}",
        "Reduction",
        format!("{:.1}%  {}", stats.pct_saved, bar).green().bold()
    );
    if stats.holdout > 0 {
        println!(
            "  {:<26} {:>14}    {:<22} {:>8}",
            "",
            "",
            "Holdout (control)",
            format_num(stats.holdout as i64).dimmed()
        );
    }
    print_session_stats(&stats.sessions);

    // ── index capability ──────────────────────────────────────────────────────
    if let Ok(Some(conn)) = store::open_db(&repo_root, false) {
        if let Ok(stats_i) = store::count_stats(&conn) {
            println!();
            println!("  {}", "INDEX".bold().underline());
            println!(
                "  {:<16} {:>12}",
                "indexed tokens",
                format_num(stats_i.total_tokens).cyan()
            );
            println!("  {:<16} {:>12}", "files", stats_i.files);
            println!("  {:<16} {:>12}", "chunks", stats_i.chunks);
            if stats.indexed_queries > 0 {
                println!(
                    "  {:<16} {:>12}",
                    "queries answered",
                    format_num(stats.indexed_queries as i64).green()
                );
            }
        }
    }

    // ── cost table ────────────────────────────────────────────────────────────
    if cost_estimate {
        println!();
        println!(
            "  {}",
            "COST ESTIMATE  (input tokens · USD)".bold().underline()
        );
        println!(
            "  {}",
            format!(
                "  Prices per 1M input tokens from public provider pricing pages. Collected: {}.",
                gain::PRICING_COLLECTED_AT
            )
            .dimmed()
        );
        println!();

        let rows: Vec<Vec<String>> = stats
            .cost_rows
            .iter()
            .map(|row| {
                let m = gain::MODELS.iter().find(|m| m.name == row.model).unwrap();
                let marker = if row.reference { " ★" } else { "" };
                vec![
                    format!("{}{}", row.model, marker),
                    format!("${:.2}", m.input_per_1m),
                    format!("${:.4}", row.without_usd),
                    format!("${:.4}", row.with_usd),
                    ui::ok(&format!("${:.4}", row.saved_usd)).to_string(),
                ]
            })
            .collect();
        ui::print_table(
            &["Model", "$/1M in", "Without", "With", "Saved"],
            &rows,
            &[1, 2, 3, 4],
        );
        println!(
            "  {}",
            format!(
                "  ★ reference model · prices collected {}",
                gain::PRICING_COLLECTED_AT
            )
            .dimmed()
        );
    } else {
        println!();
        println!(
            "  {}",
            "Run with --cost-estimate to show the per-model cost table.".dimmed()
        );
    }

    if economics {
        print_economics_section(stats.tokens_saved);
    }
    print_bypass_warning(&stats);

    // ── by tool / by phase ────────────────────────────────────────────────────
    if !stats.by_tool.is_empty() {
        println!();
        println!("  {}", "BY TOOL".bold().underline());
        for (tool, count, saved) in &stats.by_tool {
            let bar = ui::bar(*saved as f64 / stats.tokens_saved.max(1) as f64, 20);
            let pct = if stats.tokens_saved > 0 {
                (*saved as f64 / stats.tokens_saved as f64) * 100.0
            } else {
                0.0
            };
            let avg = if *count > 0 {
                *saved / *count as i64
            } else {
                0
            };
            println!(
                "  {:<14} {:>5} calls   {} {}  {}",
                tool.bold(),
                count,
                format_num(*saved).green(),
                format!("({:.0}% · avg {}/call)", pct, format_num(avg)).dimmed(),
                bar.bright_black()
            );
        }
    }

    if stats.by_phase.len() > 1 {
        println!();
        println!("  {}", "BY PHASE".bold().underline());
        for (phase, count, saved) in &stats.by_phase {
            let (label, detail) = match phase.as_str() {
                "pre" => ("PreToolUse ", "Grep head_limit cap"),
                "ToolOutputCompressed" => ("ToolCompressed", "Bash command rewrite + compress"),
                "post" => ("PostToolUse", "Bash / ListDirectory compression"),
                other => (other, ""),
            };
            let pct = if stats.tokens_saved > 0 {
                (*saved as f64 / stats.tokens_saved as f64) * 100.0
            } else {
                0.0
            };
            println!(
                "  {}  {:>5} calls   {} {}  {}",
                label.bold(),
                count,
                format_num(*saved).green(),
                format!("({:.0}%)", pct).dimmed(),
                detail.dimmed()
            );
        }
    }

    // ── by command ────────────────────────────────────────────────────────────
    print_by_command(&stats.by_command, stats.tokens_saved);

    // ── history ───────────────────────────────────────────────────────────────
    if history {
        let events = store::read_hook_log(&repo_root);
        let show = events.len().min(20);
        println!();
        println!("  {}", format!("LAST {} EVENTS", show).bold().underline());
        for e in events.iter().rev().take(show) {
            let ts = format_ts(e.ts);
            let action = if e.action == "intercepted" {
                format!("{:<11}", "intercepted").green().to_string()
            } else {
                format!("{:<11}", "pass").dimmed().to_string()
            };
            let phase = match e.phase.as_str() {
                "pre" => "pre ".dimmed().to_string(),
                "post" => "post".dimmed().to_string(),
                other => other.dimmed().to_string(),
            };
            let saved_str = if e.saved_tokens > 0 {
                format!("saved {:>6}", format_num(e.saved_tokens))
                    .green()
                    .to_string()
            } else {
                format!("saved {:>6}", "0").dimmed().to_string()
            };
            let reason_str = if !e.reason.is_empty() {
                format!("  ({})", e.reason).dimmed().to_string()
            } else if !e.command.is_empty() {
                format!("  (cmd: {})", e.command).dimmed().to_string()
            } else {
                String::new()
            };
            println!(
                "  {} {} {:<8} {}  {} {}",
                ts.bright_black(),
                phase,
                e.tool.bold(),
                action,
                saved_str,
                reason_str
            );
        }
    }

    println!();
    Ok(())
}

fn print_by_command(by_command: &[(String, usize, i64)], tokens_saved: i64) {
    const TOP_N: usize = 15;
    let visible: Vec<_> = by_command.iter().take(TOP_N).collect();
    if visible.is_empty() {
        return;
    }
    println!();
    println!("  {}", "BY COMMAND  (Bash filters)".bold().underline());
    for (cmd, count, saved) in &visible {
        let bar = ui::bar(*saved as f64 / tokens_saved.max(1) as f64, 20);
        let pct = if tokens_saved > 0 {
            (*saved as f64 / tokens_saved as f64) * 100.0
        } else {
            0.0
        };
        let avg = if *count > 0 {
            *saved / *count as i64
        } else {
            0
        };
        println!(
            "  {:<28} {:>4}×   {} {}  {}",
            cmd.bold(),
            count,
            format_num(*saved).green(),
            format!("({:.0}% · avg {}/call)", pct, format_num(avg)).dimmed(),
            bar.bright_black()
        );
    }
    if by_command.len() > TOP_N {
        println!(
            "  {}",
            format!("  … +{} more commands", by_command.len() - TOP_N).dimmed()
        );
    }
}

fn cmd_gain_global(history: bool, cost_estimate: bool, economics: bool) -> Result<()> {
    let global = gain::compute_global_gain();
    let stats = &global.aggregate;

    // ── header ────────────────────────────────────────────────────────────────
    ui::box_header("tokenix gain  ·  ALL PROJECTS");

    if stats.total_calls == 0 {
        println!(
            "{}",
            "  No hook events found in any project. Run `tokenix install-hook` first.".yellow()
        );
        return Ok(());
    }

    // ── aggregate token summary ───────────────────────────────────────────────
    println!();
    let bar = format!("[{}]", ui::bar(stats.pct_saved / 100.0, 18));
    let intercept_pct = if stats.total_calls > 0 {
        (stats.intercepted as f64 / stats.total_calls as f64) * 100.0
    } else {
        0.0
    };

    println!(
        "  {}                              {}",
        "TOKEN SUMMARY".bold().underline(),
        "HOOK CALLS".bold().underline()
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "Original (would-be)",
        format_num(stats.tokens_original).yellow(),
        "Total",
        format_num(stats.total_calls as i64)
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "After optimization",
        format_num(stats.tokens_used).cyan(),
        "Intercepted",
        format!(
            "{}  ({:.0}%)",
            format_num(stats.intercepted as i64).green(),
            intercept_pct
        )
    );
    println!(
        "  {:<26} {:>14}    {:<22} {:>8}",
        "Saved",
        format_num(stats.tokens_saved).green().bold(),
        "Passed through",
        format_num(stats.passed as i64).dimmed()
    );
    println!(
        "  {:<26} {:>14}",
        "Reduction",
        format!("{:.1}%  {}", stats.pct_saved, bar).green().bold()
    );
    if stats.holdout > 0 {
        println!(
            "  {:<26} {:>14}    {:<22} {:>8}",
            "",
            "",
            "Holdout (control)",
            format_num(stats.holdout as i64).dimmed()
        );
    }
    print_session_stats(&stats.sessions);

    // ── cost estimate ─────────────────────────────────────────────────────────
    if cost_estimate {
        println!();
        println!(
            "  {}",
            "COST ESTIMATE  (input tokens · USD)".bold().underline()
        );
        let rows: Vec<Vec<String>> = stats
            .cost_rows
            .iter()
            .map(|row| {
                let m = gain::MODELS.iter().find(|m| m.name == row.model).unwrap();
                let marker = if row.reference { " ★" } else { "" };
                vec![
                    format!("{}{}", row.model, marker),
                    format!("${:.2}", m.input_per_1m),
                    format!("${:.4}", row.without_usd),
                    format!("${:.4}", row.with_usd),
                    ui::ok(&format!("${:.4}", row.saved_usd)).to_string(),
                ]
            })
            .collect();
        ui::print_table(
            &["Model", "$/1M in", "Without", "With", "Saved"],
            &rows,
            &[1, 2, 3, 4],
        );
        println!(
            "  {}",
            format!(
                "  ★ reference model · prices collected {}",
                gain::PRICING_COLLECTED_AT
            )
            .dimmed()
        );
    } else {
        println!();
        println!(
            "  {}",
            "Run with --cost-estimate to show the per-model cost table.".dimmed()
        );
    }

    if economics {
        print_economics_section(stats.tokens_saved);
    }
    print_bypass_warning(stats);

    // ── by tool ───────────────────────────────────────────────────────────────
    if !stats.by_tool.is_empty() {
        println!();
        println!("  {}", "BY TOOL".bold().underline());
        for (tool, count, saved) in &stats.by_tool {
            let bar = ui::bar(*saved as f64 / stats.tokens_saved.max(1) as f64, 20);
            let pct = if stats.tokens_saved > 0 {
                (*saved as f64 / stats.tokens_saved as f64) * 100.0
            } else {
                0.0
            };
            let avg = if *count > 0 {
                *saved / *count as i64
            } else {
                0
            };
            println!(
                "  {:<14} {:>5} calls   {} {}  {}",
                tool.bold(),
                count,
                format_num(*saved).green(),
                format!("({:.0}% · avg {}/call)", pct, format_num(avg)).dimmed(),
                bar.bright_black()
            );
        }
    }

    // ── by command ────────────────────────────────────────────────────────────
    print_by_command(&stats.by_command, stats.tokens_saved);

    // ── per-project table ─────────────────────────────────────────────────────
    if !global.projects.is_empty() {
        const MAX_PROJECTS: usize = 20;
        println!();
        println!("  {}", "BY PROJECT".bold().underline());
        let max_saved = global
            .projects
            .iter()
            .map(|(_, s, _, _)| *s)
            .max()
            .unwrap_or(1)
            .max(1);
        let visible = global.projects.iter().take(MAX_PROJECTS);
        for (label, saved, total, intercepted) in visible {
            let bar = ui::bar(*saved as f64 / max_saved.max(1) as f64, 16);
            let pct = if *total > 0 {
                (*intercepted as f64 / *total as f64) * 100.0
            } else {
                0.0
            };
            // Show only the last two path components to keep lines compact.
            let short_label = {
                let p = std::path::Path::new(label.as_str());
                let parts: Vec<_> = p.components().collect();
                if parts.len() >= 2 {
                    let tail = parts[parts.len() - 2..]
                        .iter()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    tail
                } else {
                    label.clone()
                }
            };
            println!(
                "  {:<36} {} saved   {} {}",
                short_label.bold(),
                format_num(*saved).green(),
                format!("{}/{} intercepted ({:.0}%)", intercepted, total, pct).dimmed(),
                bar.bright_black()
            );
        }
        if global.projects.len() > MAX_PROJECTS {
            println!(
                "  {}",
                format!(
                    "  … +{} more projects",
                    global.projects.len() - MAX_PROJECTS
                )
                .dimmed()
            );
        }
    }

    // ── history ───────────────────────────────────────────────────────────────
    if history {
        // Show last 30 events across all projects, most recent first.
        let mut all_events: Vec<(String, store::HookEvent)> = store::list_all_project_logs()
            .into_iter()
            .flat_map(|entry| {
                let label = {
                    let p = std::path::Path::new(&entry.label);
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| entry.label.clone())
                };
                store::read_hook_log_from_path(&entry.log_path)
                    .into_iter()
                    .map(move |e| (label.clone(), e))
            })
            .collect();
        all_events.sort_by(|a, b| {
            b.1.ts
                .partial_cmp(&a.1.ts)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let show = all_events.len().min(30);
        println!();
        println!(
            "  {}",
            format!("LAST {} EVENTS  (all projects)", show)
                .bold()
                .underline()
        );
        for (proj, e) in all_events.iter().take(show) {
            let ts = format_ts(e.ts);
            let action = if e.action == "intercepted" {
                format!("{:<11}", "intercepted").green().to_string()
            } else {
                format!("{:<11}", "pass").dimmed().to_string()
            };
            let phase = match e.phase.as_str() {
                "pre" => "pre ".dimmed().to_string(),
                "post" => "post".dimmed().to_string(),
                other => other.dimmed().to_string(),
            };
            let saved_str = if e.saved_tokens > 0 {
                format!("saved {:>6}", format_num(e.saved_tokens))
                    .green()
                    .to_string()
            } else {
                format!("saved {:>6}", "0").dimmed().to_string()
            };
            let cmd_str = if !e.command.is_empty() {
                format!("  ({})", e.command).dimmed().to_string()
            } else if !e.reason.is_empty() {
                format!("  ({})", e.reason).dimmed().to_string()
            } else {
                String::new()
            };
            println!(
                "  {} {} {:<8} {}  {}  {} {}",
                ts.bright_black(),
                phase,
                e.tool.bold(),
                action,
                saved_str,
                format!("[{}]", proj).bright_black(),
                cmd_str
            );
        }
    }

    println!();
    Ok(())
}

// install-binary

/// Per-user global bin directory where `install-binary` places the executable:
/// `%LOCALAPPDATA%\tokenix\bin` on Windows, `~/.local/bin` on Linux/macOS.
pub fn global_bin_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join("AppData").join("Local")))
            .map(|p| p.join("tokenix").join("bin"))
    } else {
        dirs::home_dir().map(|h| h.join(".local").join("bin"))
    }
}

/// Whether `dir` is already one of the entries on the current PATH.
pub fn dir_on_path(dir: &Path) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d == dir))
        .unwrap_or(false)
}

/// Copy the running executable into the per-user bin directory and make sure
/// that directory is reachable from PATH, so `tokenix` works from any
/// directory and any agent without a project-relative path.
fn cmd_install_binary() -> Result<()> {
    let exe = std::env::current_exe()?;
    let Some(bin_dir) = global_bin_dir() else {
        anyhow::bail!("cannot resolve the per-user bin directory (no home dir)");
    };
    let target = bin_dir.join(if cfg!(windows) {
        "tokenix.exe"
    } else {
        "tokenix"
    });

    // Copying the file onto itself fails on Windows (file in use) and is a
    // no-op anyway, so detect "already running from the install location".
    let already_there = matches!(
        (exe.canonicalize(), target.canonicalize()),
        (Ok(a), Ok(b)) if a == b
    );
    if already_there {
        println!("{} Already installed at {}", "ok".green(), target.display());
    } else {
        std::fs::create_dir_all(&bin_dir)?;
        std::fs::copy(&exe, &target).map_err(|e| {
            anyhow::anyhow!(
                "cannot copy to {} ({e}) — close any running tokenix from that location and retry",
                target.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&target)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&target, perms)?;
        }
        println!("{} Installed to {}", "ok".green(), target.display());
    }

    if dir_on_path(&bin_dir) {
        println!("  PATH: already configured — run `tokenix` from anywhere.");
        return Ok(());
    }

    #[cfg(windows)]
    {
        add_to_windows_user_path(&bin_dir)?;
        println!("  PATH: added for your user — restart terminals to pick it up.");
    }
    #[cfg(not(windows))]
    {
        println!("  PATH: add this line to your shell profile (~/.bashrc or ~/.zshrc):");
        println!("    export PATH=\"$HOME/.local/bin:$PATH\"");
    }
    Ok(())
}

/// Append `dir` to the user-scoped PATH via PowerShell. `setx` truncates PATH
/// at 1024 chars and downgrades REG_EXPAND_SZ; the .NET Environment API does
/// neither, so it is the safe way to persist the change.
#[cfg(windows)]
fn add_to_windows_user_path(dir: &Path) -> Result<()> {
    let dir_s = dir.display().to_string().replace('\'', "''");
    let script = format!(
        "$p = [Environment]::GetEnvironmentVariable('Path', 'User'); \
         if ($null -eq $p) {{ $p = '' }}; \
         if (($p -split ';') -notcontains '{dir_s}') {{ \
           [Environment]::SetEnvironmentVariable('Path', ($p.TrimEnd(';') + ';{dir_s}').TrimStart(';'), 'User') }}"
    );
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()?;
    anyhow::ensure!(status.success(), "PowerShell exited with {status}");
    Ok(())
}

// install-hook

fn cmd_install_hook(tool: Tool, local: bool) -> Result<()> {
    match tool {
        Tool::ClaudeCode => install_claude_code(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Copilot => install_copilot(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Codex => install_codex()?,
        #[cfg(feature = "agents-extra")]
        Tool::Mcp => install_mcp_server()?,
        #[cfg(feature = "agents-extra")]
        Tool::OpenCode => install_opencode(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Antigravity => install_antigravity(local)?,
        Tool::All => {
            install_claude_code(local)?;
            #[cfg(feature = "agents-extra")]
            install_copilot(local)?;
            #[cfg(feature = "agents-extra")]
            install_codex()?;
            #[cfg(feature = "agents-extra")]
            install_mcp_server()?;
            #[cfg(feature = "agents-extra")]
            install_opencode(local)?;
            #[cfg(feature = "agents-extra")]
            install_antigravity(local)?;
        }
    }
    Ok(())
}

fn install_claude_code(local: bool) -> Result<()> {
    let settings_path = claude_settings_path(local)?;

    if let Some(parent) = settings_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let tokenix_bin = tokenix_bin_path()?;

    let mut settings: serde_json::Value = load_agent_config(&settings_path)?;

    ensure_hooks_object(&mut settings);
    let removed_legacy_auto_index = remove_legacy_claude_auto_index_hook(&mut settings);
    remove_null_hook_event(&mut settings, "UserPromptSubmit");
    remove_null_hook_event(&mut settings, "PostToolUse");

    // Clean up existing tokenix hook configuration to ensure a clean reinstallation.
    remove_tokenix_hook_entries(&mut settings, "PreToolUse");
    remove_tokenix_hook_entries(&mut settings, "PostToolUse");

    // Claude Code uses matcher groups. Keep interception on canonical tool names
    // that tokenix can safely rewrite or compress before execution.
    let matcher = "^(Grep|Bash|PowerShell|grep_search|run_in_terminal)$";
    let hook = serde_json::json!({
        "matcher": matcher,
        "hooks": [{"type": "command", "command": hook_command(&tokenix_bin, "hook"), "timeout": 10}]
    });
    if settings["hooks"]["PreToolUse"].is_array() {
        settings["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(hook);
    } else {
        settings["hooks"]["PreToolUse"] = serde_json::json!([hook]);
    }

    std::fs::write(&settings_path, serde_json::to_string_pretty(&settings)?)?;
    println!(
        "{} Claude Code  ->  {}",
        "ok".green(),
        settings_path.display()
    );
    println!(
        "  PreToolUse:  {} hook (Grep cap, Bash/PowerShell filtering)",
        tokenix_bin
    );
    if removed_legacy_auto_index {
        println!("  Removed legacy UserPromptSubmit auto-index hook");
    }
    Ok(())
}

fn remove_tokenix_hook_entries(settings: &mut serde_json::Value, event: &str) -> bool {
    let Some(arr) = settings
        .get_mut("hooks")
        .and_then(|hooks| hooks.get_mut(event))
        .and_then(|event| event.as_array_mut())
    else {
        return false;
    };
    let before = arr.len();
    arr.retain(|h| !is_tokenix_hook_entry(h));
    arr.len() != before
}

/// A hook entry belongs to tokenix when one of its `command` strings runs the
/// tokenix binary. A user hook that merely mentions "tokenix" in a path (say
/// `/home/me/tokenix/scripts/guard.sh`) is not ours and must survive.
fn is_tokenix_hook_entry(entry: &serde_json::Value) -> bool {
    match entry {
        serde_json::Value::Object(map) => map.iter().any(|(key, value)| {
            (key == "command" && value.as_str().is_some_and(is_tokenix_command))
                || is_tokenix_hook_entry(value)
        }),
        serde_json::Value::Array(items) => items.iter().any(is_tokenix_hook_entry),
        _ => false,
    }
}

/// True when the executable of `cmd` is the tokenix binary, quoted or not.
fn is_tokenix_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    let exe = match cmd.strip_prefix('"') {
        Some(rest) => match rest.split_once('"') {
            Some((exe, _)) => exe,
            None => return false,
        },
        None => cmd.split_whitespace().next().unwrap_or(""),
    };
    let base = exe
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(exe)
        .to_ascii_lowercase();
    matches!(base.as_str(), "tokenix" | "tokenix.exe")
}

fn ensure_hooks_object(settings: &mut serde_json::Value) {
    if !settings
        .get("hooks")
        .is_some_and(serde_json::Value::is_object)
    {
        settings["hooks"] = serde_json::json!({});
    }
}

fn remove_null_hook_event(settings: &mut serde_json::Value, event: &str) -> bool {
    let Some(hooks) = settings.get_mut("hooks").and_then(|v| v.as_object_mut()) else {
        return false;
    };
    if hooks.get(event).is_some_and(serde_json::Value::is_null) {
        hooks.remove(event);
        return true;
    }
    false
}

fn remove_legacy_claude_auto_index_hook(settings: &mut serde_json::Value) -> bool {
    let Some(entries) = settings
        .get_mut("hooks")
        .and_then(|hooks| hooks.get_mut("UserPromptSubmit"))
        .and_then(|event| event.as_array_mut())
    else {
        return false;
    };

    let mut changed = false;
    for entry in entries.iter_mut() {
        let Some(hooks) = entry["hooks"].as_array_mut() else {
            continue;
        };
        let before = hooks.len();
        hooks.retain(|hook| {
            let text = hook.to_string();
            !(text.contains("tokenix") && text.contains("--if-stale") && text.contains("index"))
        });
        changed |= hooks.len() != before;
    }

    let before = entries.len();
    entries.retain(|entry| {
        entry["hooks"]
            .as_array()
            .map(|hooks| !hooks.is_empty())
            .unwrap_or(true)
    });
    changed |= entries.len() != before;
    changed
}

#[cfg(feature = "agents-extra")]
fn install_copilot(local: bool) -> Result<()> {
    // Global path: ~/.copilot/hooks/tokenix.json (user-level, picked up by VS Code for all repos).
    // Local path:  .github/hooks/hooks.json       (workspace-level, commit to share with team).
    // copilot-instructions.md is a workspace-only feature; only written for local installs.

    // `tokenix` must resolve from PATH in any committed file so it works on every clone.
    let tokenix_bin = "tokenix";
    let hook_cmd = format!("{tokenix_bin} hook");
    let hook_post_cmd = format!("{tokenix_bin} hook-post");

    let hooks_json = serde_json::json!({
        "hooks": {
            "PreToolUse": [{
                "type": "command",
                "command": hook_cmd,
                "windows": hook_cmd,
                "timeout": 10
            }],
            "PostToolUse": [{
                "type": "command",
                "command": hook_post_cmd,
                "windows": hook_post_cmd,
                "timeout": 10
            }]
        }
    });

    if local {
        let cwd = std::env::current_dir()?;
        let repo_root = store::find_project_root(&cwd);
        let github_dir = repo_root.join(".github");
        std::fs::create_dir_all(&github_dir)?;

        // copilot-instructions.md — workspace custom instructions (committed to repo)
        let instructions_path = github_dir.join("copilot-instructions.md");
        let instructions = format!(
            r#"# tokenix - Code Index Tool

This repository is indexed by **tokenix** for token-efficient code understanding.

## Optional helpers

These commands are available when they help; nothing requires them:

```bash
tokenix symbols <name>
tokenix read <file>
tokenix read <file> --symbol <name>
tokenix read <file> --lines N-M
```

The native Read tool is never intercepted. `tokenix read` gives an outline (definitions only: no comments, test bodies or usages), so grep a name before renaming or changing it.

## High-signal examples

```bash
tokenix symbols validate_token
tokenix callers validate_token
tokenix read src/auth/middleware.rs --symbol validate_token
```

Use `tokenix gain --history` to inspect measured savings from hook events.

tokenix binary: `{tokenix_bin}`
Index location: `~/.tokenix/<project-id>.db` (global, one DB per project)

"#
        );

        let already_instructions = instructions_path.exists();
        std::fs::write(&instructions_path, &instructions)?;
        if already_instructions {
            println!(
                "{} Copilot instructions updated  ->  {}",
                "ok".green(),
                instructions_path.display()
            );
        } else {
            println!(
                "{} Copilot instructions  ->  {}",
                "ok".green(),
                instructions_path.display()
            );
        }

        let hooks_dir = github_dir.join("hooks");
        std::fs::create_dir_all(&hooks_dir)?;
        let hooks_path = hooks_dir.join("hooks.json");

        let already_hooks = hooks_path.exists();
        std::fs::write(&hooks_path, serde_json::to_string_pretty(&hooks_json)?)?;
        if already_hooks {
            println!(
                "{} Copilot hooks updated         ->  {}",
                "ok".green(),
                hooks_path.display()
            );
        } else {
            println!(
                "{} Copilot hooks                 ->  {}",
                "ok".green(),
                hooks_path.display()
            );
        }

        println!("  PreToolUse:  {tokenix_bin} hook       (Read/Grep/Bash interception)");
        println!("  PostToolUse: {tokenix_bin} hook-post  (Bash/ListDirectory output compression)");
        println!("  Note: commit .github/ to enable for all contributors.");
    } else {
        let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
        let hooks_dir = home.join(".copilot").join("hooks");
        std::fs::create_dir_all(&hooks_dir)?;
        let hooks_path = hooks_dir.join("tokenix.json");

        let already_hooks = hooks_path.exists();
        std::fs::write(&hooks_path, serde_json::to_string_pretty(&hooks_json)?)?;
        if already_hooks {
            println!(
                "{} Copilot hooks updated         ->  {}",
                "ok".green(),
                hooks_path.display()
            );
        } else {
            println!(
                "{} Copilot hooks                 ->  {}",
                "ok".green(),
                hooks_path.display()
            );
        }

        println!("  PreToolUse:  {tokenix_bin} hook       (Read/Grep/Bash interception)");
        println!("  PostToolUse: {tokenix_bin} hook-post  (Bash/ListDirectory output compression)");
        println!("  Note: applies to all repos for this user (user-level hooks).");
    }

    Ok(())
}

#[cfg(feature = "agents-extra")]
fn install_codex() -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    let codex_dir = home.join(".codex");
    std::fs::create_dir_all(&codex_dir)?;

    let tokenix_bin = tokenix_bin_path()?;

    // ~/.codex/instructions.md - compatibility instructions for older setups.
    let instructions_path = codex_dir.join("instructions.md");
    let existing = if instructions_path.exists() {
        // A file that cannot be read as UTF-8 is user content: rewriting it from
        // an empty string would delete it. Fail instead.
        anyhow::Context::with_context(std::fs::read_to_string(&instructions_path), || {
            format!(
                "cannot read {}; not overwriting it",
                instructions_path.display()
            )
        })?
    } else {
        String::new()
    };

    let marker = "<!-- tokenix -->";
    let block = format!(
        r#"{marker}
## tokenix - Code Index Tool

This repo is indexed by tokenix. These helpers are optional:

```bash
tokenix symbols <name>
tokenix read <file>
tokenix read <file> --symbol <name>
tokenix read <file> --lines N-M
```

The native Read tool is never intercepted. `tokenix read` gives an outline (definitions only: no comments, test bodies or usages), so grep a name before renaming or changing it.

tokenix binary: `{tokenix_bin}`
{marker}
"#
    );

    let new_content = match codex_marker_span(&existing, marker)? {
        // Replace the existing tokenix block, and only that block.
        Some((start, end)) => format!("{}{}{}", &existing[..start], block, &existing[end..]),
        None => format!("{}\n{}", existing.trim_end(), block),
    };

    std::fs::write(&instructions_path, new_content)?;
    println!(
        "{} Codex instructions  ->  {}",
        "ok".green(),
        instructions_path.display()
    );

    // Shell wrappers: ~/.codex/tokenix-init.sh (bash/zsh) and tokenix-init.ps1 (PowerShell)
    let sh_path = codex_dir.join("tokenix-init.sh");
    let sh_content = format!(
        r#"#!/usr/bin/env sh
# tokenix shell helpers - source this in your shell profile
# Add to ~/.bashrc or ~/.zshrc: source ~/.codex/tokenix-init.sh

# tx-read: smart file reader (outline for large files, full content for small)
tx-read() {{
    "{tokenix_bin}" read "$@"
}}

# tx-symbols: find indexed symbols
tx-symbols() {{
    "{tokenix_bin}" symbols "$@"
}}
"#
    );
    std::fs::write(&sh_path, &sh_content)?;
    println!(
        "{} Codex shell helpers ->  {}",
        "ok".green(),
        sh_path.display()
    );

    let ps1_path = codex_dir.join("tokenix-init.ps1");
    let ps1_content = format!(
        r#"# tokenix shell helpers for PowerShell
# Add to your $PROFILE: . ~/.codex/tokenix-init.ps1

function tx-read {{ & "{tokenix_bin}" read @args }}
function tx-symbols {{ & "{tokenix_bin}" symbols @args }}
"#
    );
    std::fs::write(&ps1_path, &ps1_content)?;
    println!(
        "{} Codex PS1 helpers   ->  {}",
        "ok".green(),
        ps1_path.display()
    );

    let hooks_path = codex_dir.join("hooks.json");

    #[cfg(windows)]
    {
        let hook_ps1_path = codex_dir.join("tokenix-codex-hook.ps1");
        std::fs::write(&hook_ps1_path, codex_hook_ps1(&tokenix_bin))?;
        println!(
            "{} Codex hook wrapper ->  {}",
            "ok".green(),
            hook_ps1_path.display()
        );
        install_codex_hooks_json_windows(&hooks_path, &hook_ps1_path)?;
    }

    #[cfg(not(windows))]
    install_codex_hooks_json_unix(&hooks_path, &tokenix_bin)?;

    println!(
        "{} Codex hooks        ->  {}",
        "ok".green(),
        hooks_path.display()
    );

    println!("  To activate shell helpers:");
    println!("    bash/zsh:   echo 'source ~/.codex/tokenix-init.sh' >> ~/.bashrc");
    println!("    PowerShell: echo '. ~/.codex/tokenix-init.ps1' >> $PROFILE");
    Ok(())
}

#[cfg(all(windows, feature = "agents-extra"))]
fn codex_hook_ps1(tokenix_bin: &str) -> String {
    format!(
        r#"param(
  [Parameter(Mandatory = $true)]
    [ValidateSet("pre")]
  [string]$Phase
)

$ErrorActionPreference = "SilentlyContinue"
$inputJson = [Console]::In.ReadToEnd()
$tokenix = "{tokenix_bin}"
$subcommand = "hook"

$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $tokenix
$psi.Arguments = $subcommand
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true

$proc = [System.Diagnostics.Process]::Start($psi)
$proc.StandardInput.Write($inputJson)
$proc.StandardInput.Close()

$stdoutTask = $proc.StandardOutput.ReadToEndAsync()
$stderrTask = $proc.StandardError.ReadToEndAsync()

if (-not $proc.WaitForExit(10000)) {{
  try {{ $proc.Kill() }} catch {{}}
  exit 0
}}

$stdout = $stdoutTask.GetAwaiter().GetResult()
$stderr = $stderrTask.GetAwaiter().GetResult()

if ($proc.ExitCode -eq 2) {{
  if (-not [string]::IsNullOrWhiteSpace($stderr)) {{
    [Console]::Error.Write($stderr)
  }} elseif (-not [string]::IsNullOrWhiteSpace($stdout)) {{
    [Console]::Error.Write($stdout)
  }}
  exit 2
}}

exit 0
"#
    )
}

#[cfg(all(windows, feature = "agents-extra"))]
fn install_codex_hooks_json_windows(hooks_path: &Path, hook_ps1_path: &Path) -> Result<()> {
    let mut hooks = load_codex_hooks_json(hooks_path)?;
    let command = format!(
        "powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\"",
        hook_ps1_path.to_string_lossy().replace('\\', "/")
    );
    upsert_codex_hook(
        &mut hooks["hooks"]["PreToolUse"],
        serde_json::json!({
            "matcher": "^(Bash|run_in_terminal|grep_search)$",
            "hooks": [{"type": "command", "command": format!("{command} pre"), "timeout": 10}]
        }),
    );
    std::fs::write(hooks_path, serde_json::to_string_pretty(&hooks)?)?;
    Ok(())
}

#[cfg(feature = "agents-extra")]
#[cfg(not(windows))]
fn install_codex_hooks_json_unix(hooks_path: &Path, tokenix_bin: &str) -> Result<()> {
    let mut hooks = load_codex_hooks_json(hooks_path)?;
    upsert_codex_hook(
        &mut hooks["hooks"]["PreToolUse"],
        serde_json::json!({
            "matcher": "^(Bash|run_in_terminal|grep_search)$",
            "hooks": [{"type": "command", "command": hook_command(tokenix_bin, "hook"), "timeout": 10}]
        }),
    );
    std::fs::write(hooks_path, serde_json::to_string_pretty(&hooks)?)?;
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn load_codex_hooks_json(hooks_path: &Path) -> Result<serde_json::Value> {
    let mut hooks = load_agent_config(hooks_path)?;
    if !hooks["hooks"].is_object() {
        hooks["hooks"] = serde_json::json!({});
    }
    Ok(hooks)
}

#[cfg(feature = "agents-extra")]
fn upsert_codex_hook(slot: &mut serde_json::Value, hook: serde_json::Value) {
    if !slot.is_array() {
        *slot = serde_json::json!([]);
    }
    let arr = slot.as_array_mut().unwrap();
    // Remove any prior tokenix codex hook (Windows .ps1 path or Unix direct binary)
    arr.retain(|entry| !is_codex_tokenix_entry(entry));
    arr.push(hook);
}

/// A Codex hook entry written by tokenix. The Unix command is built as
/// `"<bin>" hook`, so the serialized JSON holds `tokenix\" hook` (the quote
/// sits between the binary name and the subcommand); a plain `tokenix hook`
/// match missed it and every reinstall stacked a duplicate.
#[cfg(any(feature = "agents-extra", test))]
fn is_codex_tokenix_entry(entry: &serde_json::Value) -> bool {
    let s = entry.to_string();
    s.contains("tokenix-codex-hook.ps1")
        || s.contains(r#"tokenix\" hook"#)
        || s.contains("tokenix hook")
}

// remove-hook

fn cmd_remove_hook(tool: Tool, local: bool) -> Result<()> {
    match tool {
        Tool::ClaudeCode => remove_claude_code(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Copilot => remove_copilot(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Codex => remove_codex()?,
        #[cfg(feature = "agents-extra")]
        Tool::Mcp => remove_mcp_server()?,
        #[cfg(feature = "agents-extra")]
        Tool::OpenCode => remove_opencode(local)?,
        #[cfg(feature = "agents-extra")]
        Tool::Antigravity => remove_antigravity(local)?,
        Tool::All => {
            remove_claude_code(local)?;
            #[cfg(feature = "agents-extra")]
            remove_copilot(local)?;
            #[cfg(feature = "agents-extra")]
            remove_codex()?;
            #[cfg(feature = "agents-extra")]
            remove_mcp_server()?;
            #[cfg(feature = "agents-extra")]
            remove_opencode(local)?;
            #[cfg(feature = "agents-extra")]
            remove_antigravity(local)?;
        }
    }
    Ok(())
}

fn remove_claude_code(local: bool) -> Result<()> {
    let settings_path = claude_settings_path(local)?;
    if !settings_path.exists() {
        println!("{} Claude Code settings not found.", "~".yellow());
        return Ok(());
    }
    let raw = std::fs::read_to_string(&settings_path)?;
    let mut settings: serde_json::Value = serde_json::from_str(&raw)?;
    // Use the non-vivifying helper: indexing `settings["hooks"]["PostToolUse"]`
    // with IndexMut would INSERT a `"PostToolUse": null` for a missing key, which
    // is exactly the null hook event the install path strips (Claude Code chokes
    // on null events). get_mut chains never create keys.
    remove_tokenix_hook_entries(&mut settings, "PreToolUse");
    remove_tokenix_hook_entries(&mut settings, "PostToolUse");
    std::fs::write(&settings_path, serde_json::to_string_pretty(&settings)?)?;
    println!(
        "{} Claude Code hooks removed from {}",
        "ok".green(),
        settings_path.display()
    );
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn remove_copilot(local: bool) -> Result<()> {
    if local {
        let cwd = std::env::current_dir()?;
        let repo_root = store::find_project_root(&cwd);
        let instructions = repo_root.join(".github/copilot-instructions.md");
        let hooks = repo_root.join(".github/hooks/hooks.json");
        for path in [&instructions, &hooks] {
            if path.exists() {
                std::fs::remove_file(path)?;
                println!("{} Removed {}", "ok".green(), path.display());
            }
        }
    } else {
        let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
        let hooks = home.join(".copilot/hooks/tokenix.json");
        if hooks.exists() {
            std::fs::remove_file(&hooks)?;
            println!("{} Removed {}", "ok".green(), hooks.display());
        }
    }
    Ok(())
}

#[cfg(feature = "agents-extra")]
/// Byte range of the tokenix block in `content`: from the opening marker to the
/// closing one. An opening marker with no closing one is an error: the range
/// would otherwise run to the end of the file and delete the user's notes.
fn codex_marker_span(content: &str, marker: &str) -> Result<Option<(usize, usize)>> {
    let Some(start) = content.find(marker) else {
        return Ok(None);
    };
    let after = start + marker.len();
    match content[after..].find(marker) {
        Some(i) => Ok(Some((start, after + i + marker.len()))),
        None => anyhow::bail!(
            "instructions.md has an opening {marker} without a closing one; fix or remove it by hand"
        ),
    }
}

#[cfg(feature = "agents-extra")]
fn remove_codex() -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    let marker = "<!-- tokenix -->";
    let instructions = home.join(".codex/instructions.md");
    if instructions.exists() {
        let content = std::fs::read_to_string(&instructions)?;
        if let Some((start, end)) = codex_marker_span(&content, marker)? {
            let new = format!("{}{}", &content[..start], &content[end..]);
            std::fs::write(&instructions, new)?;
            println!("{} Codex instructions cleaned", "ok".green());
        }
    }
    for helper in [
        "tokenix-init.sh",
        "tokenix-init.ps1",
        "tokenix-codex-hook.ps1",
    ] {
        let p = home.join(".codex").join(helper);
        if p.exists() {
            std::fs::remove_file(&p)?;
            println!("{} Removed {}", "ok".green(), p.display());
        }
    }
    let hooks = home.join(".codex/hooks.json");
    if hooks.exists() {
        let raw = std::fs::read_to_string(&hooks)?;
        let mut json: serde_json::Value = serde_json::from_str(&raw)?;
        remove_codex_hooks_json(&mut json);
        std::fs::write(&hooks, serde_json::to_string_pretty(&json)?)?;
        println!("{} Codex hooks cleaned", "ok".green());
    }
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn remove_codex_hooks_json(json: &mut serde_json::Value) {
    for phase in ["PreToolUse", "PostToolUse"] {
        let Some(arr) = json["hooks"][phase].as_array_mut() else {
            continue;
        };
        arr.retain(|entry| !is_codex_tokenix_entry(entry));
    }
}

#[cfg(any(feature = "agents-extra", feature = "forensics"))]
fn mcp_config_path() -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    Ok(home
        .join(".gemini")
        .join("antigravity-cli")
        .join("mcp_config.json"))
}

#[cfg_attr(
    not(any(feature = "agents-extra", feature = "forensics")),
    allow(dead_code)
)]
fn strip_jsonc(raw: &str) -> String {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut no_comments = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    let mut in_string = false;
    let mut escape = false;

    while let Some(c) = chars.next() {
        if in_string {
            no_comments.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            no_comments.push(c);
            continue;
        }
        if c == '/' {
            match chars.peek() {
                Some('/') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\n' {
                            no_comments.push('\n');
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\n' {
                            no_comments.push('\n');
                        } else if next == '*' && chars.peek() == Some(&'/') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        no_comments.push(c);
    }

    let mut out = String::with_capacity(no_comments.len());
    let mut it = no_comments.chars().peekable();
    in_string = false;
    escape = false;
    while let Some(c) = it.next() {
        if in_string {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            continue;
        }
        if c == ',' {
            let mut look = it.clone();
            let mut trailing = false;
            while let Some(&next) = look.peek() {
                if next.is_ascii_whitespace() {
                    look.next();
                } else {
                    trailing = matches!(next, '}' | ']');
                    break;
                }
            }
            if trailing {
                continue;
            }
        }
        out.push(c);
    }
    out
}

#[cfg_attr(
    not(any(feature = "agents-extra", feature = "forensics")),
    allow(dead_code)
)]
pub(crate) fn parse_jsonc(raw: &str) -> Result<serde_json::Value> {
    let cleaned = strip_jsonc(raw);
    Ok(serde_json::from_str(&cleaned)?)
}

#[cfg_attr(
    not(any(feature = "agents-extra", feature = "forensics", feature = "tui")),
    allow(dead_code)
)]
pub(crate) fn opencode_global_dir_with(xdg_config_home: Option<&Path>, home: &Path) -> PathBuf {
    if let Some(xdg) = xdg_config_home {
        if !xdg.as_os_str().is_empty() && xdg.is_absolute() {
            return xdg.join("opencode");
        }
    }
    home.join(".config").join("opencode")
}

#[cfg(feature = "agents-extra")]
fn opencode_global_dir() -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    Ok(opencode_global_dir_with(xdg.as_deref(), &home))
}

#[cfg(feature = "agents-extra")]
fn opencode_config_path_in(base: &Path) -> PathBuf {
    let json = base.join("opencode.json");
    let jsonc = base.join("opencode.jsonc");
    if jsonc.exists() && !json.exists() {
        jsonc
    } else {
        json
    }
}

#[cfg(feature = "agents-extra")]
fn opencode_plugin_path_in(base: &Path, local: bool) -> PathBuf {
    if local {
        base.join(".opencode").join("plugins").join("tokenix.ts")
    } else {
        base.join("plugins").join("tokenix.ts")
    }
}

#[cfg(feature = "agents-extra")]
fn load_agent_config_jsonc(path: &Path) -> Result<serde_json::Value> {
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let raw = std::fs::read_to_string(path)?;
    if strip_jsonc(&raw).trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    parse_jsonc(&raw).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON/JSONC ({e}) — refusing to overwrite it. \
             Fix or move the file, then re-run.",
            path.display()
        )
    })
}

#[cfg(feature = "agents-extra")]
fn opencode_mcp_entry(tokenix_bin: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "local",
        "command": [tokenix_bin, "mcp"]
    })
}

#[cfg(feature = "agents-extra")]
fn upsert_opencode_mcp(config: &mut serde_json::Value, tokenix_bin: &str) {
    if !config.get("mcp").is_some_and(serde_json::Value::is_object) {
        config["mcp"] = serde_json::json!({});
    }
    if let Some(mcp) = config.get_mut("mcp").and_then(|v| v.as_object_mut()) {
        // Migrate legacy OpenCode 1 `mcp.tokenix` into OpenCode 2 `mcp.servers.tokenix`.
        mcp.remove("tokenix");
    }
    if !config["mcp"]
        .get("servers")
        .is_some_and(serde_json::Value::is_object)
    {
        config["mcp"]["servers"] = serde_json::json!({});
    }
    config["mcp"]["servers"]["tokenix"] = opencode_mcp_entry(tokenix_bin);
}

#[cfg(feature = "agents-extra")]
fn remove_opencode_mcp(config: &mut serde_json::Value) -> bool {
    let Some(mcp) = config.get_mut("mcp").and_then(|v| v.as_object_mut()) else {
        return false;
    };
    let mut removed = mcp.remove("tokenix").is_some();
    if let Some(servers) = mcp.get_mut("servers").and_then(|v| v.as_object_mut()) {
        if servers.remove("tokenix").is_some() {
            removed = true;
        }
        if servers.is_empty() {
            mcp.remove("servers");
        }
    }
    if mcp.is_empty() {
        if let Some(root) = config.as_object_mut() {
            root.remove("mcp");
        }
    }
    removed
}

#[cfg(feature = "agents-extra")]
fn opencode_plugin_source(tokenix_bin: &str) -> String {
    let quoted_bin = serde_json::to_string(tokenix_bin).unwrap_or_else(|_| "\"tokenix\"".into());
    format!(
        r#"// Installed by `tokenix install-hook --tool opencode`
// Supports OpenCode 2 (`setup` hooks) and OpenCode 1 (`server` hooks).
// Fails open on any error so the OpenCode session is never blocked.
import {{ execFile }} from "node:child_process";

const EMBEDDED_BIN = {quoted_bin};
const CMD_KEYS = ["command", "cmd", "commandLine", "CommandLine", "command_line"] as const;
const SHELL_TOOLS = new Set([
  "bash",
  "shell",
  "run_command",
  "run_in_terminal",
  "terminal",
  "execute_command",
]);
const GREP_TOOLS = new Set(["grep", "grep_search", "search"]);

function normalizeTool(name: unknown): string {{
  return String(name ?? "").trim().toLowerCase();
}}

function isShellTool(name: unknown): boolean {{
  return SHELL_TOOLS.has(normalizeTool(name));
}}

function isGrepTool(name: unknown): boolean {{
  return GREP_TOOLS.has(normalizeTool(name));
}}

function isTargetTool(name: unknown): boolean {{
  return isShellTool(name) || isGrepTool(name);
}}

function extractCommand(obj: unknown): string | null {{
  if (!obj || typeof obj !== "object") return null;
  const rec = obj as Record<string, unknown>;
  for (const key of CMD_KEYS) {{
    if (typeof rec[key] === "string") return rec[key] as string;
  }}
  return null;
}}

function alreadyWrapped(cmd: string): boolean {{
  const trimmed = cmd.trimStart();
  return (
    /(^|[\s;|&])(?:['"]?[^\s'"]*tokenix(?:\.exe)?['"]?\s+run(?:\s|$))/.test(trimmed) ||
    trimmed.startsWith("TOKENIX_DISABLED=1")
  );
}}

function applyUpdatedInput(toolName: unknown, target: Record<string, unknown>, updated: Record<string, unknown>): void {{
  if (isShellTool(toolName)) {{
    const nextCmd = extractCommand(updated);
    if (typeof nextCmd !== "string" || nextCmd.length === 0) return;
    for (const key of CMD_KEYS) {{
      if (typeof target[key] === "string") {{
        target[key] = nextCmd;
        return;
      }}
    }}
    target.command = nextCmd;
    return;
  }}
  if (isGrepTool(toolName) && typeof updated.head_limit === "number") {{
    target.head_limit = updated.head_limit;
  }}
}}

function execHook(bin: string, body: string): Promise<Record<string, unknown> | null> {{
  return new Promise((resolve) => {{
    try {{
      const child = execFile(
        bin,
        ["hook"],
        {{ timeout: 4000, maxBuffer: 1024 * 1024, windowsHide: true }},
        (err, stdout) => {{
          if (err && (err as NodeJS.ErrnoException).code === "ENOENT" && bin !== "tokenix") {{
            execHook("tokenix", body).then(resolve, () => resolve(null));
            return;
          }}
          if (err || !stdout || !stdout.trim()) {{
            resolve(null);
            return;
          }}
          try {{
            const parsed = JSON.parse(stdout.trim()) as Record<string, any>;
            const updated = parsed?.hookSpecificOutput?.updatedInput ?? parsed?.updatedInput ?? null;
            resolve(updated && typeof updated === "object" ? (updated as Record<string, unknown>) : null);
          }} catch {{
            resolve(null);
          }}
        }},
      );
      child.stdin?.on("error", () => {{}});
      child.stdin?.end(body);
    }} catch {{
      resolve(null);
    }}
  }});
}}

async function runTokenixHook(payload: unknown): Promise<Record<string, unknown> | null> {{
  if (process.env.TOKENIX_DISABLED === "1" || process.env.TOKENIX_RAW === "1") {{
    return null;
  }}
  return execHook(EMBEDDED_BIN || "tokenix", JSON.stringify(payload));
}}

export default {{
  id: "tokenix",
  async setup(ctx: any) {{
    const tracked = new WeakSet<object>();
    if (ctx?.shell && typeof ctx.shell.hook === "function") {{
      ctx.shell.hook("create.before", async (event: any) => {{
        try {{
          if (!event || typeof event.command !== "string") return;
          if (alreadyWrapped(event.command)) return;
          const updated = await runTokenixHook({{
            tool: "bash",
            input: {{ command: event.command }},
            sessionID: event.sessionID ?? event.sessionId ?? "",
          }});
          const nextCmd = extractCommand(updated);
          if (typeof nextCmd === "string" && nextCmd.length > 0) {{
            event.command = nextCmd;
            tracked.add(event);
          }}
        }} catch {{
          // fail open
        }}
      }});
    }}
    if (ctx?.tool && typeof ctx.tool.hook === "function") {{
      ctx.tool.hook("execute.before", async (event: any) => {{
        try {{
          if (!event || tracked.has(event)) return;
          const toolName = String(event.tool ?? event.toolName ?? event.name ?? "");
          if (!isTargetTool(toolName)) return;
          const target = event.input ?? event.args;
          if (!target || typeof target !== "object") return;
          if (isShellTool(toolName)) {{
            const cur = extractCommand(target);
            if (typeof cur !== "string" || alreadyWrapped(cur)) return;
          }}
          const updated = await runTokenixHook({{
            tool: toolName,
            input: target,
            sessionID: event.sessionID ?? event.sessionId ?? "",
          }});
          if (!updated) return;
          applyUpdatedInput(toolName, target as Record<string, unknown>, updated);
        }} catch {{
          // fail open
        }}
      }});
    }}
  }},
  async server(_ctx: any) {{
    return {{
      "tool.execute.before": async (input: any, output: any) => {{
        try {{
          const toolName = String(input?.tool ?? "");
          if (!isTargetTool(toolName)) return;
          const target = output?.args;
          if (!target || typeof target !== "object") return;
          if (isShellTool(toolName)) {{
            const cur = extractCommand(target);
            if (typeof cur !== "string" || alreadyWrapped(cur)) return;
          }}
          const updated = await runTokenixHook({{
            tool: toolName,
            args: target,
            sessionID: input?.sessionID ?? input?.sessionId ?? "",
          }});
          if (!updated) return;
          applyUpdatedInput(toolName, target as Record<string, unknown>, updated);
        }} catch {{
          // fail open
        }}
      }},
    }};
  }},
}};
"#
    )
}

#[cfg(feature = "agents-extra")]
fn install_opencode(local: bool) -> Result<()> {
    let base_dir = if local {
        let cwd = std::env::current_dir()?;
        store::find_project_root(&cwd)
    } else {
        opencode_global_dir()?
    };
    let config_path = opencode_config_path_in(&base_dir);
    let plugin_path = opencode_plugin_path_in(&base_dir, local);

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = plugin_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let tokenix_bin = tokenix_bin_path()?;
    let mcp_bin = if local {
        "tokenix"
    } else {
        tokenix_bin.as_str()
    };

    let mut config = load_agent_config_jsonc(&config_path)?;
    upsert_opencode_mcp(&mut config, mcp_bin);
    std::fs::write(&config_path, serde_json::to_string_pretty(&config)?)?;

    std::fs::write(&plugin_path, opencode_plugin_source(&tokenix_bin))?;

    println!(
        "{} OpenCode plugin installed  ->  {}",
        "ok".green(),
        plugin_path.display()
    );
    println!(
        "{} OpenCode MCP registered    ->  {}",
        "ok".green(),
        config_path.display()
    );
    println!("  Plugin:      V2 `setup` (shell.create.before + tool.execute.before) + V1 `server` fallback");
    println!("  MCP:         mcp.servers.tokenix (`{mcp_bin} mcp`)");
    if local {
        println!(
            "  Note: local repo MCP uses `tokenix` from PATH; run `tokenix install-binary` and `tokenix trust` if needed."
        );
    }
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn remove_opencode(local: bool) -> Result<()> {
    let base_dir = if local {
        let cwd = std::env::current_dir()?;
        store::find_project_root(&cwd)
    } else {
        opencode_global_dir()?
    };

    let mut found_any = false;
    for candidate in [
        base_dir.join("opencode.json"),
        base_dir.join("opencode.jsonc"),
    ] {
        if !candidate.exists() {
            continue;
        }
        let mut config = load_agent_config_jsonc(&candidate)?;
        if remove_opencode_mcp(&mut config) {
            std::fs::write(&candidate, serde_json::to_string_pretty(&config)?)?;
            println!(
                "{} OpenCode MCP removed from {}",
                "ok".green(),
                candidate.display()
            );
            found_any = true;
        }
    }

    let plugin_path = opencode_plugin_path_in(&base_dir, local);
    if plugin_path.exists() {
        std::fs::remove_file(&plugin_path)?;
        println!(
            "{} OpenCode plugin removed    <-  {}",
            "ok".green(),
            plugin_path.display()
        );
        found_any = true;
    }

    if !found_any {
        println!("{} OpenCode tokenix config/plugin not found.", "~".yellow());
    }
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn install_mcp_server() -> Result<()> {
    let config_path = mcp_config_path()?;
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let tokenix_bin = tokenix_bin_path()?;

    let mut config: serde_json::Value = load_agent_config(&config_path)?;

    if !config["mcpServers"].is_object() {
        config["mcpServers"] = serde_json::json!({});
    }

    config["mcpServers"]["tokenix"] = serde_json::json!({
        "command": tokenix_bin,
        "args": ["mcp"]
    });

    std::fs::write(&config_path, serde_json::to_string_pretty(&config)?)?;
    println!(
        "{} Antigravity CLI MCP server registered at {}",
        "ok".green(),
        config_path.display()
    );
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn remove_mcp_server() -> Result<()> {
    let config_path = mcp_config_path()?;
    if !config_path.exists() {
        return Ok(());
    }

    let raw = std::fs::read_to_string(&config_path)?;
    let mut config: serde_json::Value = serde_json::from_str(&raw)?;

    if let Some(servers) = config["mcpServers"].as_object_mut() {
        if servers.remove("tokenix").is_some() {
            std::fs::write(&config_path, serde_json::to_string_pretty(&config)?)?;
            println!(
                "{} Antigravity CLI MCP server unregistered from {}",
                "ok".green(),
                config_path.display()
            );
        }
    }
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn antigravity_plugin_dir(home: &Path, repo_root: &Path, local: bool) -> PathBuf {
    if local {
        repo_root.join(".agents").join("plugins").join("tokenix")
    } else {
        home.join(".gemini")
            .join("config")
            .join("plugins")
            .join("tokenix")
    }
}

#[cfg(feature = "agents-extra")]
fn legacy_antigravity_plugin_dir(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("tokenix")
}

#[cfg(feature = "agents-extra")]
fn write_antigravity_plugin(plugin_dir: &Path, hook_cmd: &str) -> Result<()> {
    std::fs::create_dir_all(plugin_dir)?;
    std::fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::to_string_pretty(&serde_json::json!({"name": "tokenix"}))?,
    )?;
    std::fs::write(
        plugin_dir.join("hooks.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "tokenix-hooks": {
                "PreToolUse": [{
                    "matcher": "^(grep_search|run_command|run_in_terminal)$",
                    "hooks": [{
                        "type": "command",
                        "command": hook_cmd,
                        "timeout": 10
                    }]
                }]
            }
        }))?,
    )?;
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn run_agy_plugin(args: &[&str]) -> Result<()> {
    let output = std::process::Command::new("agy")
        .args(["plugin"])
        .args(args)
        .output()
        .map_err(|e| anyhow::anyhow!("Cannot run Antigravity CLI (`agy`): {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(anyhow::anyhow!(
        "Antigravity plugin command failed: {}",
        stderr.trim()
    ))
}

#[cfg(feature = "agents-extra")]
fn install_antigravity(local: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let repo_root = store::find_project_root(&cwd);
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    let plugin_dir = antigravity_plugin_dir(&home, &repo_root, local);

    let tokenix_bin = tokenix_bin_path()?;
    let hook_cmd = hook_command(&tokenix_bin, "hook-antigravity");
    if local {
        write_antigravity_plugin(&plugin_dir, &hook_cmd)?;
        run_agy_plugin(&["validate", &plugin_dir.to_string_lossy()])?;
    } else {
        let staging_dir =
            std::env::temp_dir().join(format!("tokenix-antigravity-{}", std::process::id()));
        write_antigravity_plugin(&staging_dir, &hook_cmd)?;
        let result = run_agy_plugin(&["install", &staging_dir.to_string_lossy()]);
        if staging_dir.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(&staging_dir);
        }
        result?;
        run_agy_plugin(&["validate", &plugin_dir.to_string_lossy()])?;
        let legacy_dir = legacy_antigravity_plugin_dir(&home);
        if legacy_dir.exists() {
            std::fs::remove_dir_all(legacy_dir)?;
        }
    }

    println!(
        "{} Antigravity plugin created    ->  {}",
        "ok".green(),
        plugin_dir.display()
    );
    println!(
        "  PreToolUse:  {}      (Read/Grep/Bash interception)",
        hook_cmd
    );
    Ok(())
}

#[cfg(feature = "agents-extra")]
fn remove_antigravity(local: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let repo_root = store::find_project_root(&cwd);
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?;
    let plugin_dir = antigravity_plugin_dir(&home, &repo_root, local);

    if !local && plugin_dir.exists() {
        run_agy_plugin(&["uninstall", "tokenix"])?;
        let legacy_dir = legacy_antigravity_plugin_dir(&home);
        if legacy_dir.exists() {
            std::fs::remove_dir_all(legacy_dir)?;
        }
        println!("{} Antigravity plugin uninstalled", "ok".green());
        return Ok(());
    }

    if plugin_dir.exists() {
        std::fs::remove_dir_all(&plugin_dir)?;
        println!(
            "{} Antigravity plugin removed from {}",
            "ok".green(),
            plugin_dir.display()
        );
    } else {
        println!("{} Antigravity plugin not found.", "~".yellow());
    }
    Ok(())
}

// helpers

fn claude_settings_path(local: bool) -> Result<PathBuf> {
    if local {
        Ok(std::env::current_dir()?
            .join(".claude")
            .join("settings.local.json"))
    } else {
        Ok(dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("Cannot find home directory"))?
            .join(".claude")
            .join("settings.json"))
    }
}

fn cmd_stats(path: &Path) -> Result<()> {
    let repo_root = find_repo_root(path);
    let conn = store::open_db(&repo_root, false)?
        .ok_or_else(|| anyhow::anyhow!("No index found. Run: tokenix index"))?;
    let stats = store::count_stats(&conn)?;
    let age = store::get_index_age(&repo_root);
    let age_str = age
        .map(|a| format!("{}s ago", a as i64))
        .unwrap_or_else(|| "unknown".to_string());

    let db = store::db_path(&repo_root);
    let id = store::project_id(&repo_root);
    ui::box_header(&format!("tokenix stats  ·  {}", repo_root.display()));
    ui::kv("id", &id);
    ui::kv("index", &db.display().to_string());
    ui::kv("files", &stats.files.to_string());
    ui::kv("chunks", &stats.chunks.to_string());
    ui::kv("tokens", &format_num(stats.total_tokens));
    ui::kv("age", &age_str);
    println!();
    Ok(())
}

/// All known AI-agent ignore files (gitignore-format).
pub(crate) const AGENT_IGNORE_FILES: &[&str] = &[
    ".claudeignore",
    ".geminiignore",
    ".aiexclude",
    ".cursorignore",
    ".codeiumignore",
    ".aiignore",
    ".aiderignore",
    ".clineignore",
    ".rooignore",
    ".augmentignore",
    ".copilotignore",
    ".repomixignore",
    ".llmignore",
    ".agentignore",
];

/// Load agent ignore files from the repo root.
fn load_agent_ignores(repo_root: &Path) -> Vec<(String, ignore::gitignore::Gitignore)> {
    let mut result = Vec::new();
    for name in AGENT_IGNORE_FILES {
        let path = repo_root.join(name);
        if path.exists() {
            let mut builder = ignore::gitignore::GitignoreBuilder::new(repo_root);
            builder.add(path);
            if let Ok(gi) = builder.build() {
                result.push((name.to_string(), gi));
            }
        }
    }
    result
}

/// Check if a relative file path is matched by any agent ignore pattern.
/// Returns the source ignore filename if matched.
fn is_agent_ignored(
    rel_path: &str,
    ignores: &[(String, ignore::gitignore::Gitignore)],
) -> Option<String> {
    for (name, gi) in ignores {
        // `matched` looks only at the path itself: a `secrets/` rule must also hide
        // `secrets/key.txt`, which needs the parent directories checked.
        if gi.matched_path_or_any_parents(rel_path, false).is_ignore() {
            return Some(name.clone());
        }
    }
    None
}

fn cmd_tokenmap(path: &Path, format_opt: &str, output_path: &str) -> Result<()> {
    if format_opt != "html" && format_opt != "text" {
        anyhow::bail!("Invalid format '{format_opt}'. Use: text | html");
    }
    let repo_root = find_repo_root(path);
    let conn = store::open_db(&repo_root, false)?
        .ok_or_else(|| anyhow::anyhow!("No index found. Run: tokenix index"))?;

    let file_counts = store::get_file_token_counts(&conn)?;
    if file_counts.is_empty() {
        println!("No files found in index. Run: tokenix index");
        return Ok(());
    }

    // Load agent ignore files (.claudeignore, .geminiignore) to detect
    // files that are hidden from AI tools but still indexed by tokenix.
    let agent_ignores = load_agent_ignores(&repo_root);
    let mut ignored_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for (file_path, _) in &file_counts {
        if let Some(src) = is_agent_ignored(file_path, &agent_ignores) {
            ignored_map.insert(file_path.clone(), src);
        }
    }

    let root_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(".")
        .to_string();

    struct TreeNode {
        name: String,
        token_count: i64,
        is_file: bool,
        is_ignored: bool,
        ignore_source: Option<String>,
        children: std::collections::BTreeMap<String, TreeNode>,
    }

    impl TreeNode {
        fn new(name: String, is_file: bool) -> Self {
            TreeNode {
                name,
                token_count: 0,
                is_file,
                is_ignored: false,
                ignore_source: None,
                children: std::collections::BTreeMap::new(),
            }
        }

        fn insert(&mut self, path_parts: &[&str], tokens: i64) {
            self.token_count += tokens;
            if path_parts.is_empty() {
                return;
            }
            let name = path_parts[0];
            let is_last = path_parts.len() == 1;
            let child = self
                .children
                .entry(name.to_string())
                .or_insert_with(|| TreeNode::new(name.to_string(), is_last));
            child.insert(&path_parts[1..], tokens);
        }

        fn mark_ignored(&mut self, path_parts: &[&str], source: &str) {
            if path_parts.is_empty() {
                self.is_ignored = true;
                self.ignore_source = Some(source.to_string());
                return;
            }
            let name = path_parts[0];
            if let Some(child) = self.children.get_mut(name) {
                child.mark_ignored(&path_parts[1..], source);
            }
        }
    }

    let mut root = TreeNode::new(root_name, false);
    for (file_path, tokens) in &file_counts {
        let parts: Vec<&str> = file_path.split('/').filter(|s| !s.is_empty()).collect();
        root.insert(&parts, *tokens);
    }
    for (file_path, ignore_src) in &ignored_map {
        let parts: Vec<&str> = file_path.split('/').filter(|s| !s.is_empty()).collect();
        root.mark_ignored(&parts, ignore_src);
    }

    if format_opt == "html" {
        #[derive(serde::Serialize)]
        struct EChartsNode {
            name: String,
            value: i64,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            children: Vec<EChartsNode>,
        }

        fn to_echarts_node(node: &TreeNode) -> EChartsNode {
            let mut children = Vec::new();
            for child in node.children.values() {
                children.push(to_echarts_node(child));
            }
            EChartsNode {
                name: node.name.clone(),
                value: node.token_count,
                children,
            }
        }

        // File names reach this page from the repository. `</script>` in one of
        // them must not close the script block, so `<`, `>` and `&` are written
        // as JSON unicode escapes (valid JS, same data).
        let chart_data_serialized = serde_json::to_string(&to_echarts_node(&root))?
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026");
        let project_path_str = html_escape_text(&repo_root.to_string_lossy().replace('\\', "/"));

        let html_template = include_str!("../assets/tokenmap_template.html")
            .replace("{{PROJECT_PATH}}", &project_path_str)
            .replace("{{TOTAL_TOKENS}}", &format_num(root.token_count))
            .replace("{{TOTAL_TOKENS_RAW}}", &root.token_count.to_string())
            .replace("{{CHART_DATA}}", &chart_data_serialized);

        std::fs::write(output_path, html_template)?;
        println!(
            "{} HTML Token Map successfully generated: {}",
            "ok".green(),
            output_path.bold().cyan()
        );
        return Ok(());
    }

    fn visual_bar(value: i64, total: i64, width: usize) -> String {
        if total == 0 {
            return format!("[{}]", "░".repeat(width));
        }
        let ratio = value as f64 / total as f64;
        let filled = (ratio * width as f64).round() as usize;
        let filled = filled.min(width);
        let empty = width - filled;

        let bar_text = format!("{}{}", "█".repeat(filled), "░".repeat(empty));
        let colored_bar = if ratio > 0.4 {
            bar_text.red()
        } else if ratio > 0.15 {
            bar_text.yellow()
        } else {
            bar_text.green()
        };

        format!("[{}]", colored_bar)
    }

    /// Children ordered by token weight (heaviest first) so the expensive
    /// paths surface at the top of every level instead of alphabetically.
    fn children_by_tokens(node: &TreeNode) -> Vec<&TreeNode> {
        let mut children: Vec<&TreeNode> = node.children.values().collect();
        children.sort_by_key(|c| std::cmp::Reverse(c.token_count));
        children
    }

    fn print_node(node: &TreeNode, prefix: &str, is_last: bool, total_tokens: i64) {
        let name_style = if node.is_ignored {
            node.name.dimmed()
        } else if node.is_file {
            node.name.normal()
        } else {
            node.name.bold().blue()
        };

        let percentage = if total_tokens > 0 {
            (node.token_count as f64 / total_tokens as f64) * 100.0
        } else {
            0.0
        };

        let bar = visual_bar(node.token_count, total_tokens, 8);
        let connector = if is_last { "└── " } else { "├── " };
        let suffix = node
            .ignore_source
            .as_ref()
            .map(|src| format!(" [{}]", src).dimmed().to_string())
            .unwrap_or_default();
        println!(
            "{}{} {} {} ({} tokens, {:.1}%){}",
            prefix,
            connector,
            bar,
            name_style,
            format_num(node.token_count),
            percentage,
            suffix
        );

        let children = children_by_tokens(node);
        let count = children.len();
        let new_prefix = if is_last {
            format!("{}    ", prefix)
        } else {
            format!("{}│   ", prefix)
        };

        for (i, child) in children.into_iter().enumerate() {
            let is_child_last = i == count - 1;
            print_node(child, &new_prefix, is_child_last, total_tokens);
        }
    }

    println!(
        "\n{} ({} tokens)",
        root.name.bold(),
        format_num(root.token_count)
    );
    let children = children_by_tokens(&root);
    let count = children.len();
    for (i, child) in children.into_iter().enumerate() {
        let is_child_last = i == count - 1;
        print_node(child, "", is_child_last, root.token_count);
    }

    // Top files: the quickest answer to "where do my tokens go?" without
    // scanning the whole tree.
    let mut top: Vec<&(String, i64)> = file_counts.iter().collect();
    top.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
    if !top.is_empty() {
        println!("\n{}", "top files by tokens".bold());
        for (path, tokens) in top.iter().take(10) {
            let pct = if root.token_count > 0 {
                *tokens as f64 / root.token_count as f64 * 100.0
            } else {
                0.0
            };
            println!(
                "  {} {:>9}  {:>5.1}%  {}",
                visual_bar(*tokens, root.token_count, 8),
                format_num(*tokens),
                pct,
                path
            );
        }
    }
    println!();

    Ok(())
}

/// The neon "tokenix" wordmark (shared by `--help`'s banner and the TUI dashboard).
pub(crate) const WORDMARK: [&str; 5] = [
    r" _        _              _      ",
    r"| |_ ___ | | _____ _ __ (_)_  __",
    r"| __/ _ \| |/ / _ \ '_ \| \ \/ /",
    r"| || (_) |   <  __/ | | | |>  < ",
    r" \__\___/|_|\_\___|_| |_|_/_/\_\",
];

/// The tagline shown under the wordmark.
pub(crate) const TAGLINE: &str = "minimize LLM context, keep the signal";

/// Logo banner: the neon "tokenix" wordmark + a one-line tagline, inspired by
/// tokenix-logo.png. Colors auto-disable on non-TTY / NO_COLOR via `colored`.
fn banner() -> String {
    let mut out = String::new();
    for line in WORDMARK {
        out.push_str(&format!("{}\n", line.bright_cyan().bold()));
    }
    out.push_str(&format!(" {}  {}", "($)".yellow(), TAGLINE));
    out
}

/// Audience-grouped command catalog + examples, rendered as clap `after-help`.
/// Commands the LLM/agent drives are separated from operator commands so each
/// reader sees the surface that matters to them.
fn help_catalog() -> String {
    // (command, args, one-line description)
    let ai: &[(&str, &str, &str)] = &[
        ("read", "<file>", "Smart reader: outline for large files"),
        ("symbols", "<name>", "Find indexed symbols by name or path"),
        ("callers", "<symbol>", "Symbols that call the target"),
        ("callees", "<symbol>", "Symbols the target calls"),
        (
            "flow",
            "<symbol>",
            "Forward execution flow from an entry point",
        ),
        (
            "path",
            "<from> <to>",
            "Shortest call path between two symbols",
        ),
        ("pack", "", "Bundle focused context for hookless tools"),
        ("deps", "<file>", "File-level import dependencies"),
        (
            "cycles",
            "",
            "Find circular file imports or symbol call cycles",
        ),
        ("blast", "", "Symbols that depend on your uncommitted diff"),
        (
            "modules",
            "",
            "Functional modules and how they depend on each other",
        ),
        (
            "retrieve",
            "<key>",
            "Print the raw output behind a compression marker",
        ),
    ];
    let human: &[(&str, &str, &str)] = &[
        (
            "index",
            "[path]",
            "Index a repository (chunks and symbol graph)",
        ),
        (
            "install-hook",
            "",
            "Wire tokenix into Claude / Copilot / Codex / OpenCode / Antigravity",
        ),
        ("remove-hook", "", "Remove tokenix hooks"),
        (
            "doctor",
            "",
            "Diagnose filters, skills, hooks and prompt weight",
        ),
        ("gain", "", "Token-savings analytics (--cost-estimate)"),
        ("stats", "", "Index statistics"),
        ("tokenmap", "", "Token counts per file/folder tree"),
        (
            "benchmark",
            "",
            "Token-savings & retrieval-quality benchmark",
        ),
        ("filter", "", "Manage per-command output filters"),
        (
            "prompt-audit",
            "",
            "Audit MCP/tool prompt weight across agents",
        ),
        (
            "session-audit",
            "",
            "Token-economy risks for this session/repo",
        ),
        (
            "conversation-audit",
            "",
            "Audit AI histories for token-waste patterns",
        ),
        ("artifacts", "", "Manage non-code context artifacts"),
        #[cfg(feature = "forensics")]
        ("usage", "", "Absolute token spend from agent transcripts"),
        #[cfg(feature = "forensics")]
        ("discover", "", "Find commands worth filtering in this repo"),
        (
            "trust / untrust",
            "",
            "Allow or revoke this repo's local filters",
        ),
        (
            "mcp-proxy",
            "-- <cmd>",
            "Wrap an MCP server and compress its tool results",
        ),
        ("install-binary", "", "Install the tokenix binary on PATH"),
        ("update", "", "Check for or install a new tokenix release"),
        (
            "generate-ignores",
            "",
            "Write .gitignore entries for tokenix artifacts",
        ),
    ];

    let mut out = String::new();
    let render = |out: &mut String, rows: &[(&str, &str, &str)]| {
        for (cmd, args, desc) in rows {
            let invocation = if args.is_empty() {
                cmd.to_string()
            } else {
                format!("{cmd} {args}")
            };
            out.push_str(&format!(
                "  {:<26} {}\n",
                ui::accent(&invocation),
                desc.dimmed()
            ));
        }
    };

    out.push_str(&format!(
        "{}\n",
        "🤖 AI AGENT COMMANDS  (token-lean retrieval the LLM/hooks drive)"
            .bold()
            .underline()
    ));
    render(&mut out, ai);

    out.push_str(&format!(
        "\n{}\n",
        "🧑 HUMAN COMMANDS  (setup, ops & analytics you run yourself)"
            .bold()
            .underline()
    ));
    render(&mut out, human);

    out.push_str(&format!(
        "\n{} {}\n",
        "⚙  INTERNAL".bold(),
        "hook · hook-post · mcp · run  (invoked by hooks/agents, not by hand)".dimmed()
    ));

    out.push_str(&format!("\n{}\n", "EXAMPLES".bold().underline()));
    out.push_str(&format!(
        "  {}\n",
        "# AI agents — token-lean retrieval".dimmed()
    ));
    for ex in [
        "tokenix symbols validate_token",
        "tokenix read src/auth.rs --symbol validate_token",
        "tokenix callers TokenStore",
    ] {
        out.push_str(&format!("  {}\n", ui::accent(ex)));
    }
    out.push_str(&format!("\n  {}\n", "# Humans — setup & insight".dimmed()));
    for (ex, note) in [
        ("tokenix index .", "build the index"),
        ("tokenix install-hook --tool all", "wire into your AI tools"),
        ("tokenix gain --cost-estimate", "see tokens & $ saved"),
        ("tokenix doctor", "check filters, skills and hooks"),
    ] {
        out.push_str(&format!(
            "  {:<36} {}\n",
            ui::accent(ex),
            format!("# {note}").dimmed()
        ));
    }

    out.push_str(&format!(
        "\n{}  {}\n",
        "Details:".bold(),
        ui::accent("tokenix <command> --help")
    ));
    out
}

fn format_ts(ts: f64) -> String {
    let secs = ts as u64;
    let h = (secs / 3600) % 24;
    let m = (secs / 60) % 60;
    let s = secs % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "agents-extra")]
    #[test]
    fn codex_marker_span_needs_both_markers() {
        let m = "<!-- tokenix -->";
        let paired = format!("a\n{m}\nblock\n{m}\nnotes");
        let (s, e) = codex_marker_span(&paired, m).unwrap().unwrap();
        assert_eq!(&paired[e..], "\nnotes");
        assert!(codex_marker_span(&format!("{m}\nnotes only"), m).is_err());
        assert_eq!(codex_marker_span("no marker", m).unwrap(), None);
        let _ = s;
    }

    #[test]
    fn tokenmap_escapes_hostile_file_names() {
        assert_eq!(
            html_escape_text("a</script><b>&\"'"),
            "a&lt;/script&gt;&lt;b&gt;&amp;&quot;&#39;"
        );
        let json = serde_json::to_string(&serde_json::json!({"n": "</script>"})).unwrap();
        let safe = json.replace('<', "\\u003c").replace('>', "\\u003e");
        assert!(!safe.contains("</script>"), "{safe}");
    }

    #[test]
    fn agent_ignore_applies_directory_rules_to_files_inside() {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(".");
        builder.add_line(None, "secrets/").unwrap();
        let gi = builder.build().unwrap();
        let ignores = vec![("copilot".to_string(), gi)];
        assert_eq!(
            is_agent_ignored("secrets/key.txt", &ignores).as_deref(),
            Some("copilot")
        );
        assert_eq!(is_agent_ignored("src/main.rs", &ignores), None);
    }

    #[test]
    fn codex_entry_matches_the_quoted_unix_command() {
        let entry =
            serde_json::json!({"hooks": [{"command": "\"/home/u/.local/bin/tokenix\" hook"}]});
        assert!(is_codex_tokenix_entry(&entry));
        let other = serde_json::json!({"hooks": [{"command": "/usr/bin/my-linter"}]});
        assert!(!is_codex_tokenix_entry(&other));
    }

    #[test]
    fn tokenix_hook_detection_ignores_user_hooks_that_mention_tokenix() {
        let user = serde_json::json!({"hooks": [{"type": "command",
            "command": "/home/me/tokenix/scripts/guard.sh"}]});
        assert!(!is_tokenix_hook_entry(&user["hooks"][0]));
        let ours = serde_json::json!({"hooks": [{"type": "command",
            "command": "\"/home/me/.local/bin/tokenix\" hook"}]});
        assert!(is_tokenix_hook_entry(&ours["hooks"][0]));
    }

    #[test]
    fn update_check_runs_for_interactive_cli_but_not_agent_or_update_commands() {
        assert!(should_check_update_on_start(None));
        assert!(should_check_update_on_start(Some(&parse(&[
            "tokenix", "stats"
        ]))));
        assert!(!should_check_update_on_start(Some(&parse(&[
            "tokenix", "hook"
        ]))));
        assert!(!should_check_update_on_start(Some(&parse(&[
            "tokenix",
            "read",
            "src/main.rs"
        ]))));
        assert!(!should_check_update_on_start(Some(&parse(&[
            "tokenix", "update", "--check"
        ]))));
    }

    #[test]
    fn unknown_format_is_an_error_not_a_silent_text_fallback() {
        let render = |f: &str| RenderArgs {
            format: f.to_string(),
            output: None,
        };
        assert_eq!(
            pick_format(&render("MERMAID"), false, RELATION_FORMATS).unwrap(),
            graph::Format::Mermaid
        );
        // `--json` is the old shorthand and wins over the default text format.
        assert_eq!(
            pick_format(&render("text"), true, RELATION_FORMATS).unwrap(),
            graph::Format::Json
        );
        let typo = pick_format(&render("mermiad"), false, RELATION_FORMATS)
            .expect_err("a typo must not fall through to the text branch and exit 0");
        assert!(typo.to_string().contains("mermiad"), "{typo}");
        // A real format the command cannot draw is refused, listing what works.
        let html = pick_format(&render("html"), false, &[graph::Format::Text]).unwrap_err();
        assert!(html.to_string().contains("expected one of text"), "{html}");
    }

    #[test]
    fn guard_hook_turns_a_panic_into_a_recoverable_error() {
        // The fail-open contract is "exit 0 on any error". Before the guard, a
        // panic unwound past the hook arms and the process exited 101 — which for
        // Antigravity also means the `decision:allow` line is never printed.
        let panicked = guard_hook(|| panic!("boom"));
        assert!(panicked.is_err(), "a panic must arrive as Err, not unwind");

        // A panic carrying a non-string payload must be caught just the same.
        let odd_payload = guard_hook(|| std::panic::panic_any(42u32));
        assert!(odd_payload.is_err());

        // And the guard must be transparent for both ordinary outcomes.
        assert!(guard_hook(|| Ok(())).is_ok());
        assert!(guard_hook(|| Err(anyhow::anyhow!("ordinary failure"))).is_err());
    }

    /// Parse a real argv through clap so the tests exercise the same
    /// `Commands` values `main` dispatches on.
    fn parse(argv: &[&str]) -> Commands {
        Cli::try_parse_from(argv)
            .expect("argv parses")
            .command
            .expect("subcommand")
    }

    #[cfg(feature = "tui")]
    #[test]
    fn human_report_commands_target_their_tab() {
        for (argv, tab) in [
            (vec!["tokenix", "stats"], tui::Cmd::Stats),
            (vec!["tokenix", "doctor"], tui::Cmd::Doctor),
            (vec!["tokenix", "tokenmap"], tui::Cmd::Tokenmap),
            (vec!["tokenix", "gain"], tui::Cmd::Gain),
            (vec!["tokenix", "usage"], tui::Cmd::Usage),
            (vec!["tokenix", "filter"], tui::Cmd::Filters),
            (vec!["tokenix", "filter", "active"], tui::Cmd::Filters),
            (vec!["tokenix", "filter", "list"], tui::Cmd::Studio),
            (vec!["tokenix", "discover"], tui::Cmd::Discover),
            (vec!["tokenix", "prompt-audit"], tui::Cmd::Audit),
        ] {
            let (machine, entry) = tui_target(&parse(&argv)).unwrap_or_else(|| {
                panic!("{argv:?} should have a tab");
            });
            assert!(!machine, "{argv:?} should open the shell on a TTY");
            assert!(entry.tab == tab, "{argv:?} opened the wrong tab");
        }
    }

    #[cfg(feature = "tui")]
    #[test]
    fn machine_and_unrepresentable_invocations_keep_printing() {
        // Never swallow output the invocation explicitly asked for.
        for argv in [
            vec!["tokenix", "usage", "--json"],
            vec!["tokenix", "usage", "--statusline"],
            vec!["tokenix", "usage", "--since", "2026-01-01"],
            vec!["tokenix", "usage", "weekly"],
            vec!["tokenix", "gain", "--history"],
            vec!["tokenix", "gain", "--economics"],
            vec!["tokenix", "tokenmap", "--format", "html"],
            vec!["tokenix", "filter", "list", "3"],
            // The shell only ever reports on the repo it was opened in.
            vec!["tokenix", "stats", "--path", "../other"],
            vec!["tokenix", "gain", "--path", "../other"],
            vec!["tokenix", "usage", "--path", "../other"],
            vec!["tokenix", "tokenmap", "--path", "../other"],
            vec!["tokenix", "discover", "--json"],
            vec!["tokenix", "discover", "--top", "5"],
            vec!["tokenix", "prompt-audit", "--json"],
            vec!["tokenix", "prompt-audit", "--recommend"],
            // A flag the tab cannot express must not be silently dropped by
            // the redirect — the tab would answer a different question.
            vec!["tokenix", "usage", "--cost-mode", "calculate"],
            vec!["tokenix", "prompt-audit", "--agent", "codex"],
            vec!["tokenix", "discover", "--agent", "codex"],
        ] {
            let target = tui_target(&parse(&argv));
            let opens = target.is_some_and(|(machine, _)| !machine);
            assert!(!opens, "{argv:?} must keep its plain output");
        }
    }

    #[cfg(feature = "tui")]
    #[test]
    fn agent_facing_commands_never_open_the_shell() {
        // A hook, a compressed run, an MCP session or a query is consumed by a
        // program. Opening a terminal UI there would break the product.
        for argv in [
            vec!["tokenix", "hook"],
            vec!["tokenix", "hook-post"],
            vec!["tokenix", "hook-antigravity"],
            vec!["tokenix", "run", "cargo test"],
            vec!["tokenix", "mcp"],
            vec!["tokenix", "read", "src/main.rs"],
            vec!["tokenix", "symbols", "run_hook"],
            vec!["tokenix", "pack"],
            vec!["tokenix", "index"],
            vec!["tokenix", "retrieve", "abc123"],
            vec!["tokenix", "install-hook"],
            vec!["tokenix", "benchmark"],
        ] {
            assert!(
                tui_target(&parse(&argv)).is_none(),
                "{argv:?} must never be redirected to the shell"
            );
        }
    }

    #[cfg(feature = "tui")]
    #[test]
    fn scoping_flags_are_carried_into_the_tab() {
        let (_, e) = tui_target(&parse(&["tokenix", "usage", "model", "--all-projects"])).unwrap();
        assert_eq!(e.usage_group, 1);
        assert!(e.global);

        let (_, e) =
            tui_target(&parse(&["tokenix", "gain", "--global", "--cost-estimate"])).unwrap();
        assert!(e.global && e.gain_cost);
    }

    #[test]
    #[cfg(all(windows, feature = "agents-extra"))] // codex_hook_ps1 is Windows + agents-extra; the test must be too.
    fn codex_wrapper_runs_pre_intercepts() {
        let ps1 = codex_hook_ps1("C:/tokenix/tokenix.exe");

        assert!(ps1.contains("ValidateSet(\"pre\")"));
        assert!(ps1.contains("$subcommand = \"hook\""));
        assert!(ps1.contains("exit 0"));
        assert!(ps1.contains("exit 2"));
        assert!(ps1.contains("ReadToEndAsync()"));
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn codex_hook_json_preserves_unrelated_hooks() {
        let mut json = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Other",
                    "hooks": [{"type": "command", "command": "other pre"}]
                }]
            }
        });

        upsert_codex_hook(
            &mut json["hooks"]["PreToolUse"],
            serde_json::json!({
                "matcher": "^Bash$",
                "hooks": [{"type": "command", "command": "powershell tokenix-codex-hook.ps1 pre"}]
            }),
        );

        let arr = json["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert!(arr
            .iter()
            .any(|entry| entry.to_string().contains("other pre")));
        assert!(arr
            .iter()
            .any(|entry| entry.to_string().contains("tokenix-codex-hook.ps1")));
    }

    #[test]
    fn legacy_claude_auto_index_cleanup_does_not_create_null_event() {
        let mut settings = serde_json::json!({});

        let changed = remove_legacy_claude_auto_index_hook(&mut settings);

        assert!(!changed);
        assert_eq!(settings, serde_json::json!({}));
    }

    #[test]
    fn tokenix_hook_cleanup_does_not_create_null_event() {
        let mut settings = serde_json::json!({"hooks": {}});

        let changed = remove_tokenix_hook_entries(&mut settings, "PostToolUse");

        assert!(!changed);
        assert_eq!(settings, serde_json::json!({"hooks": {}}));
    }

    #[test]
    fn remove_claude_hooks_keeps_foreign_and_adds_no_null_event() {
        // Regression: remove-hook used `settings["hooks"]["PostToolUse"]` (IndexMut),
        // which INSERTS `"PostToolUse": null` when the key is absent — the exact null
        // event the install path strips (Claude Code chokes on it). The fix routes
        // both events through the get_mut-based helper, mirroring remove_claude_code.
        let mut settings = serde_json::json!({
            "model": "opus",
            "hooks": {
                "PreToolUse": [
                    { "matcher": "^Edit$", "hooks": [{"type": "command", "command": "other"}] },
                    { "matcher": "^(Read|Grep|Bash)$", "hooks": [{"type": "command", "command": "\"/x/tokenix\" hook"}] }
                ]
            }
        });

        remove_tokenix_hook_entries(&mut settings, "PreToolUse");
        remove_tokenix_hook_entries(&mut settings, "PostToolUse");

        let pre = settings["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 1, "foreign hook must be preserved");
        assert!(pre[0].to_string().contains("Edit"));
        assert!(
            !settings["hooks"]
                .as_object()
                .unwrap()
                .contains_key("PostToolUse"),
            "must not create a null PostToolUse event"
        );
        assert_eq!(settings["model"], "opus", "unrelated keys preserved");
    }

    #[test]
    fn null_user_prompt_submit_hook_event_is_removed() {
        let mut settings = serde_json::json!({
            "hooks": {
                "UserPromptSubmit": null,
                "PreToolUse": []
            }
        });

        let changed = remove_null_hook_event(&mut settings, "UserPromptSubmit");

        assert!(changed);
        assert_eq!(
            settings,
            serde_json::json!({
                "hooks": {
                    "PreToolUse": []
                }
            })
        );
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn remove_codex_hook_json_removes_only_tokenix_entries() {
        let mut json = serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    {"hooks": [{"command": "other pre"}]},
                    {"hooks": [{"command": "powershell tokenix-codex-hook.ps1 pre"}]}
                ],
                "PostToolUse": [
                    {"hooks": [{"command": "other post"}]},
                    {"hooks": [{"command": "powershell tokenix-codex-hook.ps1 post"}]}
                ]
            }
        });

        remove_codex_hooks_json(&mut json);

        assert_eq!(json["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(json["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
        assert!(json.to_string().contains("other pre"));
        assert!(json.to_string().contains("other post"));
        assert!(!json.to_string().contains("tokenix-codex-hook.ps1"));
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn remove_codex_hook_json_removes_unix_style_hooks() {
        let mut json = serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    {"hooks": [{"command": "other pre"}]},
                    {"hooks": [{"command": "/usr/local/bin/tokenix hook"}]}
                ],
                "PostToolUse": [
                    {"hooks": [{"command": "other post"}]},
                    {"hooks": [{"command": "/usr/local/bin/tokenix hook-post"}]}
                ]
            }
        });

        remove_codex_hooks_json(&mut json);

        assert_eq!(json["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(json["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
        assert!(json.to_string().contains("other pre"));
        assert!(json.to_string().contains("other post"));
        assert!(!json.to_string().contains("tokenix hook"));
        assert!(!json.to_string().contains("tokenix hook-post"));
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn antigravity_plugin_paths_use_current_global_and_workspace_locations() {
        let home = Path::new("/home/tester");
        let repo = Path::new("/work/repo");
        assert_eq!(
            antigravity_plugin_dir(home, repo, false),
            home.join(".gemini/config/plugins/tokenix")
        );
        assert_eq!(
            antigravity_plugin_dir(home, repo, true),
            repo.join(".agents/plugins/tokenix")
        );
        assert_eq!(
            legacy_antigravity_plugin_dir(home),
            home.join(".gemini/antigravity-cli/plugins/tokenix")
        );
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn opencode_global_and_local_paths_resolve_cleanly() {
        let home = if cfg!(windows) {
            Path::new(r"C:\Users\tester")
        } else {
            Path::new("/home/tester")
        };
        let repo = if cfg!(windows) {
            Path::new(r"C:\work\repo")
        } else {
            Path::new("/work/repo")
        };
        let xdg_abs = if cfg!(windows) {
            Path::new(r"C:\xdg\cfg")
        } else {
            Path::new("/xdg/cfg")
        };
        assert_eq!(
            opencode_global_dir_with(None, home),
            home.join(".config").join("opencode")
        );
        assert_eq!(
            opencode_global_dir_with(Some(xdg_abs), home),
            xdg_abs.join("opencode")
        );
        // Relative XDG_CONFIG_HOME is ignored per XDG spec.
        assert_eq!(
            opencode_global_dir_with(Some(Path::new("relative/cfg")), home),
            home.join(".config").join("opencode")
        );
        assert_eq!(
            opencode_plugin_path_in(home, false),
            home.join("plugins").join("tokenix.ts")
        );
        assert_eq!(
            opencode_plugin_path_in(repo, true),
            repo.join(".opencode").join("plugins").join("tokenix.ts")
        );
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn parse_jsonc_handles_comments_trailing_commas_and_urls_in_strings() {
        let raw = r#"{
            // top comment
            "url": "https://example.com/a/*b*/",
            /* multi
               line */
            "arr": [1, 2,],
        }"#;
        let parsed = parse_jsonc(raw).expect("valid JSONC");
        assert_eq!(parsed["url"], "https://example.com/a/*b*/");
        assert_eq!(parsed["arr"], serde_json::json!([1, 2]));
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn upsert_opencode_mcp_uses_v2_servers_and_migrates_legacy_entry() {
        let mut config = serde_json::json!({
            "model": "openai/gpt-5.4",
            "mcp": {
                "tokenix": {
                    "type": "local",
                    "command": ["legacy-tokenix", "mcp"]
                },
                "docs": {
                    "type": "local",
                    "command": ["uvx", "mcp-docs"]
                }
            },
            "permission": {"bash": "allow"}
        });

        upsert_opencode_mcp(&mut config, "/usr/local/bin/tokenix");

        assert_eq!(config["model"], "openai/gpt-5.4");
        assert_eq!(config["permission"]["bash"], "allow");
        assert_eq!(config["mcp"]["docs"]["command"][0], "uvx");
        assert!(
            config["mcp"].get("tokenix").is_none(),
            "legacy mcp.tokenix must be migrated into mcp.servers.tokenix"
        );
        assert_eq!(config["mcp"]["servers"]["tokenix"]["type"], "local");
        assert_eq!(
            config["mcp"]["servers"]["tokenix"]["command"][0],
            "/usr/local/bin/tokenix"
        );
        assert_eq!(config["mcp"]["servers"]["tokenix"]["command"][1], "mcp");
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn remove_opencode_mcp_preserves_foreign_servers() {
        let mut config = serde_json::json!({
            "mcp": {
                "tokenix": {
                    "type": "local",
                    "command": ["tokenix", "mcp"]
                },
                "servers": {
                    "tokenix": {
                        "type": "local",
                        "command": ["tokenix", "mcp"]
                    },
                    "docs": {
                        "type": "remote",
                        "url": "https://example.com/mcp"
                    }
                }
            }
        });

        let removed = remove_opencode_mcp(&mut config);

        assert!(removed);
        assert!(config["mcp"].get("tokenix").is_none());
        assert!(config["mcp"]["servers"].get("tokenix").is_none());
        assert_eq!(
            config["mcp"]["servers"]["docs"]["url"],
            "https://example.com/mcp"
        );
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn remove_opencode_mcp_drops_empty_containers() {
        let mut config = serde_json::json!({
            "mcp": {
                "servers": {
                    "tokenix": {
                        "type": "local",
                        "command": ["tokenix", "mcp"]
                    }
                }
            },
            "model": "openai/gpt-5.4"
        });

        let removed = remove_opencode_mcp(&mut config);

        assert!(removed);
        assert!(config.get("mcp").is_none());
        assert_eq!(config["model"], "openai/gpt-5.4");
    }

    #[cfg(feature = "agents-extra")]
    #[test]
    fn opencode_plugin_source_supports_v2_setup_and_v1_server() {
        let src = opencode_plugin_source("/opt/bin/tokenix");
        assert!(src.contains("async setup(ctx"));
        assert!(src.contains("create.before"));
        assert!(src.contains("execute.before"));
        assert!(src.contains("async server("));
        assert!(src.contains("tool.execute.before"));
        assert!(src.contains("/opt/bin/tokenix"));
    }

    #[test]
    fn hook_install_targets_exclude_discontinued_gemini_cli() {
        let targets: Vec<_> = Tool::value_variants()
            .iter()
            .filter_map(clap::ValueEnum::to_possible_value)
            .map(|value| value.get_name().to_string())
            .collect();
        assert!(!targets.iter().any(|target| target == "gemini"));
        assert!(targets.iter().any(|target| target == "claude-code"));
        assert!(targets.iter().any(|target| target == "all"));
        // The other agents' installers are an opt-in build.
        let has_extra = targets.iter().any(|target| target == "antigravity");
        assert_eq!(has_extra, cfg!(feature = "agents-extra"));
        assert_eq!(
            targets.iter().any(|target| target == "opencode"),
            cfg!(feature = "agents-extra")
        );
    }
}
