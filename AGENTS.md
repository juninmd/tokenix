# AGENTS.md — tokenix

Rust CLI that gives AI coding agents compact repository context: a local SQLite index
(chunks + tree-sitter symbol graph), deterministic output filters, and hooks for Claude
Code, Copilot, Codex, Antigravity and OpenCode. No embeddings, no text search, and no model
unless the user configures a reader (`~/.tokenix/reader.toml`, off by default).

- User docs: `README.md` (short, for a first visit), `docs/REFERENCE.md` (every command, flag,
  variable and tab) and one guide per agent in `docs/agents/`.
- The short output format of each tool: `docs/SHORT_FORMATS.md`.
- Internals and the reasons behind them: `docs/ARCHITECTURE.md`. Read its section for the
  part you are changing before you change it.

## Commands

```bash
cargo test --all-features                 # unit, golden and end-to-end tests
cargo test --all-features --test safety_e2e          # one end-to-end file
cargo test --bin tokenix filters::tests::            # filters only
cargo fmt --check                         # CI runs this first
cargo clippy --all-targets --locked -- -D warnings                  # lean build
cargo clippy --all-targets --all-features --locked -- -D warnings   # full build
./scripts/verify.sh                       # every CI gate locally, in CI order
./scripts/readme-prints.sh                # redraws the README dashboard images
python3 scripts/readme-hero.py            # redraws the README header
```

Cargo features: the default build is the agent core (hook, MCP, index, graph, filters).
`tui`, `forensics`, `authoring` and `agents-extra` are opt-in and `full` is what releases
ship. Every combination stays warning-free, so gate new code with `#[cfg(feature = "...")]`,
tests included. Anything the hook needs stays in the core.

MSRV is 1.90, set by tree-sitter: `cargo +1.90.0 check --locked --all-targets`. Update
dependencies with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update`.

## Where things are

| Area | Files in `src/` |
|---|---|
| Index and symbol graph | `chunker` · `indexer` · `store` · `graph` · `freshness` · `modules` · `blast` · `cycles` · `pack` |
| Hook and output | `hook` · `compress` · `filters` (+ `filters/short`, `filters/blocks`, `filters/trust`, `filters/regex_lint`) · `shape` · `reader` · `recall` · `loopguard` · `redact` |
| MCP | `mcp` (six tools) · `mcp_proxy` (wraps another server) |
| CLI and dashboard | `main` (clap, installers) · `cmd_filter` · `doctor` · `harness` (each agent's instruction files, skills and hooks) · `tui` (+ `tui/explorer`, `tui/theme`, `tui/widgets`, `tui/palette`) · `ui` |
| Reports from transcripts (`forensics`) | `usage` · `discover` · `envfacts` · `mcp_audit` · `conversation_audit` · `transcripts` |
| Bundled filters | `assets/filters/*.toml` |
| End-to-end tests | `tests/*_e2e.rs`, on the sandbox in `tests/common` |

## Rules a change must not break

1. **The hook never breaks a session.** Any error, a stale index or a panic exits `0`.
   `2` blocks the tool and shows stderr to the agent. Never exit `1`.
2. **`Read` is never intercepted, and Grep is never answered from the index.** Grep only
   gets a `head_limit`. A retrieval command needs an A/B run against plain grep first.
3. **A failure is never masked.** A filter keeps failure lines, the real exit code is
   returned, and a non-zero exit suppresses `on_empty` and `match_output`.
4. **A filtered result is never larger than the raw one**, and line endings are preserved
   (`compress::restore_eol`): an agent quotes these bytes into exact-match edits.
5. **Whatever is clipped can be recovered** with `tokenix retrieve`. Dedup uses exact hashes.
6. **Files are indexed whole or skipped whole.** Never store a truncated preview.
7. **Nothing on disk holds a raw credential.** New masking goes in
   `redact::redact_credentials` and nowhere else. `recall` blobs are the one exception.
8. **Repo-controlled input waits for `tokenix trust`.** `filters::repo_input_hashes` is the
   list. Programs resolve only through `resolve_in_path`, never the current directory.
9. **`gain` reports tokens, not money**, and counts the runs that saved nothing.
   No model name or price is hardcoded anywhere, tests and `bench/` included.
10. **Machine-wide paths come from `store::global_dir()`**, never a hand-built `~/.tokenix`.
11. **`filter_entry` uses only `IGNORED_DIRS`.** `should_index()` is for files; on a
    directory it returns false and stops the walk.
12. **The hook log is NDJSON** and `gain.rs` reads it: change both together.

## How output is reduced (definitive)

These rules apply to every filter and to every change in `compress`, `filters` and `shape`.

1. **Ask the tool first.** Use the tool's own short format before writing a filter rule:
   `git status --short --branch`, `ruff check --output-format concise`. Declare it as a
   `short` entry and add it to `docs/SHORT_FORMATS.md`. It must carry the same information,
   and it never replaces a format that the caller or the project's configuration chose.
2. **No line limits.** A filter never cuts by count: no head, tail, maximum of lines, rows,
   blocks or characters. Such a key fails to parse. Position says nothing about importance.
3. **A filter removes only known noise**, by naming it: banners, progress, blank lines,
   passing tests, repeated text. A bundled filter never lists what to keep, because such a
   list hides every line its author did not foresee. Errors, warnings, findings, places, totals and versions stay.
4. **Success is declared only over recognized output.** A message such as "all tests passed"
   needs output that proves it. Unknown output is shown, not summarized.
5. **What is still large is reduced by content, not by position** (`shape`): repeated lines
   are folded with every place kept, and the rare line is always shown. File contents,
   diffs and searches are never rearranged into something the agent cannot quote.
6. **A model is optional and off by default.** It only reads reports above the configured
   size, its answer is checked against the output, and any failure falls back to the rules.

## Tests

- End-to-end tests use `tests/common::Sandbox` (own git repo and `TOKENIX_HOME`), so no test
  touches your real `~/.tokenix`. No network and no model anywhere in the suite.
- Assert what a user relies on: the exact symbol location, the exit code, the budget held.

## Common tasks

**Add a filter.** Look for the tool's short format first (`docs/SHORT_FORMATS.md`). Then
create `assets/filters/<slug>.toml` with at least two
`[[tests.<name>]]` golden cases, one of them a failure. A tool that prints nothing on
success sets both `on_empty` and `passthrough_when_emptied`. The `regex` crate has no
look-around. Then run `cargo test --bin tokenix filters::tests::`.

**Add a language.** `Lang` + `detect_lang` + `is_<lang>_symbol()` + dispatch in `chunker.rs`,
the reference arm in `graph.rs`, and fixture tests. Identifier node kinds differ per grammar
(`find_first_identifier`).

**Try the hook by hand.** Both exit 0. The first prints nothing, and the second prints the
command rewritten to `tokenix run`:

```bash
echo '{"tool_name":"Read","tool_input":{"file_path":"src/main.rs"}}' | tokenix hook; echo $?
echo '{"tool_name":"Bash","tool_input":{"command":"cargo test"}}' | tokenix hook; echo $?
```

**Change a feature.** Update `docs/REFERENCE.md` in the same change, and `README.md` when it
mentions the feature, plus the guide in `docs/agents/`
when an installer or an agent's payload changes, and `docs/ARCHITECTURE.md` when a design
decision does.

## Commits and releases

- Conventional Commits. `cargo fmt` before every push.
- A push to `main` can publish. `release.yml` reads the commits since the last tag, body
  lines included: a line starting with `feat:` cuts a minor version, `fix:` or `perf:` a
  patch, `!` or `BREAKING CHANGE:` a major. It then builds, attests, releases and publishes to
  crates.io. `docs:`, `test:`, `ci:` and `chore:` alone publish nothing.
- Windows tests run on tags and by hand, not on PRs. PowerShell, `cmd` quoting and `C:\`
  paths only execute there, so say in the PR when a change touches them.

<!-- base-actions-main-policy -->
## GitHub Actions — padrão obrigatório (@main)

- Referencie as actions internas sempre pelo branch, nunca por SHA:
  - `uses: juninmd/base-actions/<action>@main`
  - `uses: juninmd/base-actions/.github/workflows/<arquivo>.yml@main`
- Não fixe `@<sha>` em `juninmd/base-actions`: a atualização é centralizada no
  `main` e passa a valer no próximo run.
- PRs cujos checks não iniciam por billing/spending limit são mesclados pelo bot central
  `juninmd/base-actions/.github/workflows/auto-merge-billing-blocked.yml`.
  Para impedir o merge automático de um PR, aplique a label `do-not-merge`.
