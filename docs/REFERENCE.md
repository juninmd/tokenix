# Reference

Everything the [README](../README.md) leaves out. `tokenix <command> --help` has every
flag of a command.

- [Commands](#commands) · [Environment variables](#environment-variables) · [Flags by command](#flags-by-command)
- [Dashboard](#dashboard)
- [Output filters](#output-filters) · [Optional reader](#optional-a-cheaper-model-for-long-reports)
- [Project settings](#project-settings) · [Languages](#languages)
- [Reading the numbers](#reading-the-numbers)

## Commands

### Commands agents use

| Command | Description |
|---|---|
| `tokenix read FILE` | Smart reader: outline for large files, full text for small ones (`--symbol`, `--lines`, `--mode full\|outline\|signatures\|diff\|density:X`) |
| `tokenix symbols QUERY` | Find indexed symbols by name or path (`--kind` filters by symbol type) |
| `tokenix callers SYMBOL` | Symbols that call or reference a symbol; `--depth N` follows transitive callers breadth-first (`--format text\|json\|mermaid\|dot\|html`) |
| `tokenix callees SYMBOL` | Symbols a symbol calls or references |
| `tokenix deps FILE` | File-level import dependencies (`--reverse`, `--transitive`, `--format text\|json\|mermaid\|dot`) |
| `tokenix cycles` | Circular file imports or symbol call/reference cycles (`--kind imports\|calls\|all`, `--limit`, `--check`, `--format text\|json\|mermaid\|dot`) |
| `tokenix flow SYMBOL` | Forward call-flow trace (`--depth`, `--format text\|json\|mermaid\|dot\|html`) |
| `tokenix modules` | Functional modules found by community detection over the symbol graph (`--top`, `--format text\|json\|mermaid\|dot`) |
| `tokenix blast` | Blast radius of the current diff: changed symbols and everything that calls them (`--since REF`, `--depth`, `--json`) |
| `tokenix path FROM TO` | Shortest call path between two symbols (`--max-depth N`) |
| `tokenix pack` | Budgeted repo pack for tools without hooks (`--mode/--profile`, `--changed`, `--token-map`) |
| `tokenix retrieve KEY` | Recover stashed raw output behind a `[tokenix: ...]` marker, full or sliced (`--lines A-B`, `--head N`, `--tail N`, `--grep PAT`) |

### Commands you run

| Command | Description |
|---|---|
| `tokenix` (no args) | Open the [dashboard](#dashboard); piped or non-TTY falls back to help |
| `tokenix index [PATH]` | Index the repo at PATH (default `.`) |
| `tokenix install-hook` / `remove-hook` | Install or remove agent hooks and instructions (default `--tool all`) |
| `tokenix install-binary` | Copy the running executable to a per-user bin dir and put it on PATH |
| `tokenix update` | Check for, install, or toggle automatic updates from GitHub releases (`--check`, `--auto`, `--enable-auto`, `--disable-auto`) |
| `tokenix doctor` | Diagnose the install (filter inventory, filter config, recording state) and each agent's setup: tokens that instruction files and the skill listing add to every request, skills and plugins no recent session used, text loaded twice, files over the agent's limits, broken or duplicated hooks. Each finding comes with its fix; nothing is changed. `--json` for scripts. `TOKENIX_CONTEXT_WINDOW` sets the window the listing budgets are computed from. `--fix` sets aside (`.toml.bak`) your copies of bundled filters whose rules cannot compile, so the bundled version applies again |
| `tokenix gain` | Tokens removed, split by source (command filters vs Grep cap), holdout control counts, and session shape. |
| `tokenix discover` | Replay current filters over past agent output: recoverable savings plus uncovered commands (`--agent`, `--top`, `--json`) |
| `tokenix facts [PATH]` | Environment facts this repo's sessions keep rediscovering by failing at them (`pytest` not on PATH, `python -m pytest` works). Needs the failure in 3 sessions; retires when the bare tool works again. Report only: `--md` prints lines to paste into `AGENTS.md` / `CLAUDE.md` (`--min-sessions`, `--since-days`, `--agent`, `--all-projects`, `--json`) |
| `tokenix trust` / `untrust` | Approve (SHA-256 pinned) or revoke this repo's executable inputs (`--status`) |
| `tokenix usage` | Absolute token spend from agent transcripts (`daily\|weekly\|monthly\|session\|model\|project\|blocks`, `--all-projects`, `--statusline`, `--json`). Cost is only what the agent logged: tokenix ships no price table. `—` means none was logged, `≥` that some records had none |
| `tokenix stats` | Index statistics (files, chunks, tokens, age) |
| `tokenix tokenmap` | Directory tree weighted by token count, heaviest paths first (`--format html`) |
| `tokenix benchmark` | Reproducible token-reduction benchmark, vanilla vs tokenix (`--json`) |
| `tokenix filter list\|active\|generate\|record\|verify\|explain` | Browse, generate, record, golden-test, and explain (filter resolution + optional sample preview) output filters |
| `tokenix prompt-audit` | Audit MCP/tool token weight across agents (`--agent`, `--recommend`, `--profile-impact`, `--json`) |
| `tokenix session-audit` | Health check: index, hook events, MCP/tool weight, cache hygiene |
| `tokenix conversation-audit` | Scan local conversation histories for token-waste patterns (`--generate` prints ready-to-run filter commands) |
| `tokenix artifacts list\|show` | Context artifacts from `.tokenix/artifacts.json` |
| `tokenix generate-ignores` | Write `.gitignore` entries for tokenix artifacts |

When you open `tokenix` in a terminal, it checks GitHub releases in the background
on a 24-hour cache and automatically installs a newer release by default.
The current command keeps running; the new version is used on the next launch.
Downloads use the release's SHA-256 checksums; a GitHub token, when set, is sent
only to the releases API, never to asset downloads.
Checks are skipped in CI, piped commands, hooks, and agent-facing commands. Set
`TOKENIX_AUTO_UPDATE=notify` to receive update hints without installing, or run
`tokenix update --disable-auto` to turn off automatic installation.

### Internal (called by hooks, not by hand)

| Command | Description |
|---|---|
| `tokenix hook` | `PreToolUse` handler: caps unbounded Grep output and filters noisy commands (never touches `Read`) |
| `tokenix hook-post` | `PostToolUse` handler: compresses tool output (agents whose install wires it, see the [agent guides](agents/)) |
| `tokenix run "CMD"` | Run a command and compress its output (`--shell`, `--path/-p`, `--raw`) |
| `tokenix mcp` | MCP server with six structure tools: `tokenix_symbols`, `tokenix_graph` (callers · callees · flow), `tokenix_blast`, `tokenix_modules`, `tokenix_deps`, `tokenix_tokenmap`. They return locations and diagrams, never code, and never search contents |
| `tokenix mcp-proxy -- CMD` | Wrap another stdio MCP server and compress only its `tools/call` text results |

**Global:** `--no-tui` (or `TOKENIX_NO_TUI=1`)
prints plain text instead of opening the dashboard.

### Environment variables

| Variable | Effect |
|---|---|
| `TOKENIX_HOME` | Absolute path that replaces `~/.tokenix` (indexes, hook log, trust store, recall stash). Relative values are ignored. Useful for CI and throwaway runs |
| `TOKENIX_DISABLED=1` | Bypass the hook for one command |
| `TOKENIX_RAW=1` | Same as `tokenix run --raw` |
| `TOKENIX_HOLDOUT` | Sampling rate (`0.0`–`1.0` or `true`) that logs a pass-through control group (`action="holdout"`) so you can measure real turn/cost deltas |
| `TOKENIX_MAX_OUTPUT_TOKENS` | Size above which an output that does not repeat is outlined (default 8000, `0` disables) |
| `TOKENIX_SHORT=0` | Do not ask tools for their short output format |
| `TOKENIX_READER=0` | Ignore `~/.tokenix/reader.toml` for this run |
| `TOKENIX_BRANCH_AWARE=true` | One SQLite DB per git branch |
| `TOKENIX_GREP_HEAD_LIMIT` | `head_limit` injected into unbounded Grep (default 100, `0` disables) |
| `TOKENIX_AUTO_REFRESH=0` | Turn off the inline refresh before index commands |
| `TOKENIX_AUTO_REFRESH_MAX` | Dirty-file count above which the inline refresh is skipped (default 25) |
| `TOKENIX_DEDUP=0` · `TOKENIX_DEDUP_MIN_TOKENS` · `TOKENIX_DEDUP_TTL` | Cross-call dedup of identical output (defaults: on, 200 tokens, 3600 s; scoped to the project) |
| `TOKENIX_READ_DEDUP=0` · `TOKENIX_READ_DEDUP_TTL` · `TOKENIX_READ_DEDUP_MIN_TOKENS` | Re-read suppression (defaults: on, 900 s, 1500 tokens; scoped to the agent session) |
| `TOKENIX_TEE=0` | Do not tee failed-command output to `~/.tokenix/tee/` |
| `TOKENIX_LOOP_GUARD=0` · `TOKENIX_LOOP_THRESHOLD` · `TOKENIX_LOOP_TTL` | Failure-loop note on `tokenix run` (defaults: on, 3 identical failures, 1800 s; scoped to the project and the command) |
| `TOKENIX_AUTO_UPDATE=1\|0\|notify` | Control auto-update behavior (`1`/`install` auto-updates in background; `0` disables checks) |
| `TOKENIX_NO_UPDATE=1` | Disable all update checks and auto-updates |

### Flags by command

**`tokenix index`:** `--force/-f`, `--cpu-profile <low|default|max>`,
`--jobs N`, `--if-stale`, `--path/-p`, `--no-low-priority` (indexing runs at below-normal priority by
default).

**`tokenix symbols`:** `--limit/-l` (20), `--kind/-k`, `--json`, `--path/-p`

**`tokenix deps`:** `--reverse`, `--transitive`, `--json`, `--path/-p`

**`tokenix cycles`:** `--kind <imports|calls|all>` (default `imports`),
`--limit/-l` (20 cycles per graph), `--check` (exit 1 when a cycle exists, for
CI), `--json`, `--path/-p`. A cycle is a strongly connected component of at
least two files/symbols; self-loops and external imports are ignored. Each
result shows its members and one concrete closed walk.

**Graph output:** `callers`, `callees`, `flow`, `deps`, `cycles`, `blast`
and `modules` share `--format` and `--output/-o` (write to a file). `text` is the
default, `--json` is the old shorthand for `--format json`, and a format a command
cannot draw is an error listing the ones it can. `mermaid` prints a fenced block
ready for Markdown; `dot` is Graphviz; `html` is a standalone page for call
graphs. `modules --format mermaid` draws the modules with the number of calls
between them, `cycles --format mermaid` draws the cyclic edges, and
`blast --format mermaid` draws the hop layers of a diff.

**`tokenix callers`:** `--depth/-d` (1 = direct callers), `--limit/-l` (20)

**`tokenix flow`:** `--depth/-d` (3), `--limit/-l` (50)

**`tokenix blast`:** `--since REF` (default `HEAD`, e.g. `origin/main`),
`--depth/-d` (2), `--limit/-l` (50), `--path/-p`

**`tokenix modules`:** `--top` (12), `--path/-p`

**`tokenix pack`:** `--mode/--profile <plan|debug|audit|security|review>`,
`--budget N` (8000), `--format <markdown|xml|json>`, `--changed`, `--since REF`,
`--token-map`, `--output/-o`

**`tokenix install-hook` / `remove-hook`:**
`--tool <claude-code|copilot|codex|mcp|opencode|antigravity|all>` (default `all`),
`--local`. With `all`, a target that fails is named on stderr (`fail <agent>: <reason>`), the
others are still set up, and the exit code is not zero.

**`tokenix conversation-audit`:** `--agent`, `--min-chars N` (5000), `--limit N`
(30), `--json`, `--generate`

**`tokenix prompt-audit`:** `--agent`, `--json`, `--recommend`, `--profile-impact`

**`tokenix benchmark`:** `--json`, `--refresh-index`

## Dashboard

Run bare `tokenix` (a build with the `tui` feature, which the release binaries have) for a terminal dashboard with thirteen tabs and no flags,
listed in a sidebar under four sections: **1 Overview**, **2 Code**, **3 Savings**, **4 Health**
(a terminal under 100 columns shows them in a bar on top).
`Ctrl+P` (or `:`) opens the command palette: type part of a name to open a tab or run an action.
`1`–`4` jump to a section, `←`/`→` walk the tabs, `↑`/`↓` move, `?` lists the keys
of the current tab, `y` copies a report tab's text to the clipboard, `q` quits.

`T` switches the theme and remembers it: `midnight`, `ember`, `daylight` (light), or
`terminal`, which keeps your terminal's own colors. `TOKENIX_THEME=<name>` picks one for a
single run, and `NO_COLOR` is respected.

On a terminal, a report command opens its own tab: `tokenix doctor` lands on
Doctor, `tokenix gain` on Gain. Piping, `--json`, `--statusline`,
`--format`, `--output` and `--no-tui` (or `TOKENIX_NO_TUI=1`) keep plain text
output. Agent-facing commands (`hook`, `run`, `mcp`, `read`, `pack`) never
open a UI.

| Tab | What it shows |
|---|---|
| **Stats** | Version, a “next steps” list (not indexed, stale index, agents without a hook, `tokenix` off PATH), per-agent hook status, index summary, one-key actions: index repo · install hooks · install binary on PATH |
| **Symbols** | Browse the symbol graph: symbols ranked by PageRank, `/` filters by name or path, `t` cycles the kind. The right side shows callers, callees and the source; `Tab` + `Enter` jump into a relation, `⌫` walks back, `c` copies `path:line`, `y` copies the source, `m` / `d` copy the impact graph as Mermaid / DOT, `h` opens it as an HTML page |
| **Modules** | Functional modules discovered from the symbol graph (`tokenix modules`) |
| **Blast** | Symbols that depend on your uncommitted diff (`tokenix blast`). `s` picks the base (HEAD · HEAD~1 · origin/main), `d` the caller hops |
| **Pack** | The budgeted repo map (`tokenix pack`), ready to paste: `b` budget · `p` profile · `c` changed files only · `y` copy |
| **Gain** | Tokens removed with a reduction bar, split by source and by command. `a` all projects · `r` refresh |
| **Usage** | Absolute token spend from agent transcripts, with the cost when the agent logs one. `s` cycles daily · model · 5-hour blocks · project · session |
| **Filters** | All 558 bundled filters by tool, with a live input → output preview and a per-filter token gauge |
| **Studio** | Record → preview → generate filters. Ranks the biggest unfiltered token sinks first (`⚠`), marks filtered commands (`✓`) and recordings (`●`) |
| **Tokenmap** | The repository as a tree weighted by token count, heaviest paths first |
| **Discover** | Replays the current filters over past agent output: savings you could have had, plus commands no filter covers |
| **Audit** | MCP/tool weight of each agent's effective system prompt, plus always-on instruction files and skills |
| **Doctor** | Bundled-filter inventory, user/local filter config issues, what each agent loads into every request (instruction files, skills, hooks) and how to cut it, active recording session |

## Output filters

558 bundled filters, 1,218 golden cases. **No filter limits lines.** Output is reduced
in three steps, and each one only sees what the previous step left:

1. **Ask the tool for its short format.** `git status` runs as
   `git status --short --branch`, `ruff check` as `ruff check --output-format concise`.
   The full list is in [Short output formats](SHORT_FORMATS.md).
2. **Remove known noise**, by name: banners, progress, passing tests, repetition.
3. **Treat what is still large by its content.** Repeated lines become one line with a
   count and every place it happened, and rare lines are always shown. Search hits
   print each path once. File contents and diffs are left alone. Above 8,000 tokens,
   text that does not repeat becomes an outline with line numbers.

Whatever was left out comes back with `tokenix retrieve`. A filter looks like this:

```toml
[filters.ruff]
match_command = '^ruff\b'
strip_lines_matching = ['^\s*$']
on_empty = "ruff: ok"

[[filters.ruff.short]]
after = "ruff check"
add = ["--output-format", "concise"]
unless = ["--output-format"]

[[tests.ruff]]
name = "findings stay"
input = """..."""
expected = """..."""
```

Older filter files that limit lines (`max_lines`, `head_lines`, `tail_lines` and similar)
no longer load: tokenix says which key to delete, `tokenix doctor` names the file, and the
command falls back to the bundled filter until then.

Filters resolve in this order: `<repo>/.tokenix/filters` (only after `tokenix
trust`) → `~/.tokenix/filters` → bundled. Every bundled filter ships **at least two
embedded golden cases**, and CI also enforces the rules below.

- **Failures are never masked.** A non-zero exit suppresses success messages, and a
  filter that could empty a failure payload must keep the failure markers.
- **Progress spinners collapse cleanly.** Bare `\r` terminal redraws keep only the
  final frame while CRLF (`\r\n`) line endings are left intact.
- **Never worse.** A filtered result never costs more bytes than the raw output.
- **Every regex compiles.** An invalid pattern would silently disable its rule;
  CI fails on one in a bundled filter, and `tokenix doctor` lists them in yours (`--fix` sets aside a broken copy of a bundled one).
- **stderr is opt-in per filter** (`filter_stderr = true`). The cargo filters set it,
  because rustc writes every diagnostic there. `block_strip` then keeps each
  warning's message and location and drops its snippet; errors keep theirs.
- **Line endings are preserved.** CRLF comes back as CRLF, so text the agent quotes
  into an exact-match edit still matches the bytes on disk.
- **Compression happens at write time,** before output enters the conversation, so
  an already-cached prompt prefix is never rewritten.

### Optional: a cheaper model for long reports

Rules cannot shorten a long text that never repeats. If you want, tokenix can hand it to
a model you choose and give the agent the answer. It is **off** until you create
`~/.tokenix/reader.toml`:

```toml
command = ["my-model-cli", "--some-flag"]  # reads the request on stdin, answers on stdout
min_tokens = 2000                          # smaller outputs never go to it
timeout_secs = 60
```

- It only sees reports still above `min_tokens` after the rules. File contents, diffs
  and searches never go to it.
- Every number, path and line in the answer must exist in the output. If one does not,
  or the command fails or takes too long, the answer is dropped and the rules apply.
- The full output stays available with `tokenix retrieve`.
- **The output leaves your machine** if that command calls a hosted model.
- A repository cannot turn it on: only the file in your own home is read.

### Write your own

Look for the tool's own short format first ([list](SHORT_FORMATS.md)), and filter what is
left. Start from real output:

```bash
tokenix discover                     # which commands in your history cost the most
tokenix filter record "npm test"     # capture real output (redacted, git-ignored)
tokenix filter generate npm          # draft a filter with an AI CLI you have installed
tokenix filter verify                # run its golden tests through the real pipeline
tokenix filter explain "npm test" --preview  # why it matches, and the sample savings
```

Your filters go in `~/.tokenix/filters/`. Filters committed to a repo in
`.tokenix/filters/` apply only after `tokenix trust`, and an edit revokes it.

## Project settings

Put a `.tokenix.toml` in the repository root. Unknown keys are reported, not ignored.

```toml
[index]
exclude = ["fixtures", "vendor"]   # extra directories to skip
extensions = ["proto"]             # extra extensions to index
data_files = false                 # index .json/.yaml/.yml too
max_file_bytes = 1500000           # files above this are skipped whole
```

## Languages

| Support | Languages |
|---|---|
| **Symbol-aware chunking + call graph** (tree-sitter) | Rust, Python, JavaScript, TypeScript, Go, C, C++ |
| **Symbol-aware chunking** (line-based) | Visual Basic, SQL |
| **Indexed as text** (line chunks) | Shell (`.sh`, `.bash`), Markdown, TOML, plain text; JSON/YAML with `data_files = true` |

Anything else (Java, C#, Ruby, PHP, Kotlin, Swift, PowerShell, HTML, CSS …) is
**not indexed by default**. Opt in per project and those files are indexed as text:

```toml
[index]
extensions = ["java", "cs", "rb", "php", "kt", "swift", "ps1", "inc"]

[languages]
inc = "cpp"    # parse an extension with a supported grammar: rust, python, typescript,
               # javascript, go, cpp/c, vb, sql (anything else is chunked as text)
```

Files above `max_file_bytes` (1.5 MB) and binary files are skipped whole, never
truncated.

## Reading the numbers

- **They count tokens, not money.** Published work measured the provider's bill for
  compressors that run as hooks and found token and cost reduction close to unrelated
  ([arXiv:2607.12161](https://arxiv.org/abs/2607.12161), 2,848 paired runs): one arm removed
  38.4% of tool-output tokens and billed 6.8% more. Prompt-cache traffic dominates a real
  bill. tokenix has not been measured against a bill yet, so it claims no saving in money.
  [The evidence review](research/2026-08-token-economy.md) has the details.
- **The 35.4% of the golden corpus is pessimistic on purpose.** Half of it is failures,
  which a filter has to let through.
- **`tokenix benchmark` uses small samples**: this repository and `benchmark/samples`. Its
  baseline assumes the agent would have read the whole file.
- **`tokenix gain` counts the runs that saved nothing**, so it shows what happened on your
  machine. `TOKENIX_HOLDOUT` keeps a control group that passes through untouched.
