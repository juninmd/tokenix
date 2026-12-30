<p align="center">
  <img src=".github/prints/hero.png" alt="tokenix: minimize LLM context, keep the signal" width="100%" />
</p>

<p align="center">
  <strong>Your coding agent reads far more terminal output than it needs.<br />
  tokenix hands it the part that matters, and keeps the rest one command away.</strong>
</p>

<p align="center">
  <a href="https://github.com/juninmd/tokenix/releases"><img src="https://img.shields.io/github/v/release/juninmd/tokenix?style=flat-square&color=5fd0e8&label=release" alt="Latest release" /></a>
  <a href="https://crates.io/crates/tokenix"><img src="https://img.shields.io/crates/v/tokenix?style=flat-square&color=5fd0e8&label=crates.io" alt="crates.io" /></a>
  <a href="https://github.com/juninmd/tokenix/actions/workflows/rust.yml"><img src="https://img.shields.io/github/actions/workflow/status/juninmd/tokenix/rust.yml?branch=main&style=flat-square&label=CI" alt="CI" /></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/juninmd/tokenix"><img src="https://img.shields.io/ossf-scorecard/github.com/juninmd/tokenix?style=flat-square&label=scorecard" alt="OpenSSF Scorecard" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-5fd0e8?style=flat-square" alt="MIT license" /></a>
</p>

<p align="center">
  <img src=".github/prints/stats.png" alt="The tokenix dashboard: next steps, one-key actions, connected agents and the index" width="100%" />
</p>

<table>
  <tr>
    <td width="50%"><img src=".github/prints/gain.png" alt="Gain tab: tokens removed, by command" /><br /><sub><b>Gain</b> · what each command saved, and what it did not</sub></td>
    <td width="50%"><img src=".github/prints/filters.png" alt="Filters tab: a failing cargo test before and after its filter" /><br /><sub><b>Filters</b> · the output before and after, live</sub></td>
  </tr>
  <tr>
    <td><img src=".github/prints/symbols.png" alt="Symbols tab: a function, its callers and its source" /><br /><sub><b>Symbols</b> · who calls what, down to the source</sub></td>
    <td><img src=".github/prints/blast.png" alt="Blast tab: symbols affected by a diff" /><br /><sub><b>Blast</b> · what your diff can break</sub></td>
  </tr>
</table>

<p align="center">
  <a href="#quick-start"><b>Quick start</b></a> ·
  <a href="#how-it-works"><b>How it works</b></a> ·
  <a href="#connect-your-agent"><b>Agents</b></a> ·
  <a href="#ask-about-the-code"><b>Code questions</b></a> ·
  <a href="#numbers"><b>Numbers</b></a> ·
  <a href="docs/REFERENCE.md"><b>Reference</b></a>
</p>

## What it does

tokenix is one Rust binary that sits between your agent and your terminal. When the agent
runs a command, tokenix asks the tool for its short format and removes the known noise. The
errors, warnings, totals and the real exit code stay.

The same failing `cargo test`, 41 tests, **412 tokens → 120**:

```console
$ cargo test
test applies_tax ... FAILED
failures:
---- applies_tax stdout ----
panic in applies_tax src/lib.rs:41:28:
assertion `left == right` failed
  left: 105
 right: 110
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
failures:
    applies_tax
test result: FAILED. 40 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
[tokenix: 1076 bytes not shown: tokenix retrieve 339793cdf9d55978]
error: test failed, to rerun pass `--lib`
```

- **Nothing is lost.** The last lines say how much was left out and how to get it back.
- **No line limits.** A filter removes noise by name. It never cuts by position or count.
- **File reads are never touched.** The agent gets the file it asked for.
- **It never breaks a session.** On any error, the original command runs as is.
- **No model, no service, no background process.** Everything runs on your machine.

## Quick start

**1. Install**

```bash
# Linux x86_64. Other platforms: swap the file name, see the table below
curl -fsSL https://github.com/juninmd/tokenix/releases/latest/download/tokenix-linux-x86_64 -o tokenix
chmod +x tokenix && ./tokenix install-binary      # shows the PATH line to add, if you need one
```

```powershell
# Windows
irm https://github.com/juninmd/tokenix/releases/latest/download/tokenix-windows-x86_64.exe -OutFile tokenix.exe
.\tokenix.exe install-binary
```

**2. Connect your agent and index the project**

```bash
tokenix install-hook --tool claude-code   # or codex, copilot, opencode, antigravity, all
cd your-project && tokenix index .
```

**3. Work as usual.** Your prompts and habits stay the same. Then look at the result:

```bash
tokenix          # the dashboard above
tokenix gain     # tokens removed, command by command
tokenix doctor   # is everything connected, and what weighs on every request
```

<details>
<summary><b>All platforms, crates.io, building from source and checking a download</b></summary>

<br />

| Platform | File in the [latest release](https://github.com/juninmd/tokenix/releases/latest) |
|---|---|
| Linux x86_64 | `tokenix-linux-x86_64` |
| Linux arm64 | `tokenix-linux-aarch64` |
| macOS, Apple Silicon | `tokenix-macos-aarch64` |
| Windows x86_64 | `tokenix-windows-x86_64.exe` |

On an Intel Mac, install with Cargo:

```bash
cargo install tokenix --locked --features full    # everything the release binaries have
cargo install tokenix --locked                    # only what an agent needs
```

The second one has the hook, the MCP server, the index, the code questions, the filters and
the Claude Code installer. These features add the rest:

| Feature | Adds |
|---|---|
| `tui` | The dashboard. Includes `forensics` and `authoring` |
| `forensics` | `usage`, `discover`, `facts`, `conversation-audit`, `prompt-audit`, `session-audit`, `benchmark` |
| `authoring` | `filter generate` and `filter record` |
| `agents-extra` | The installers for Copilot, Codex, OpenCode, Antigravity and `mcp` |

Building needs Rust 1.90 or newer. Keep `--locked`: it uses the dependency versions that
were tested. Every release has `sha256sums.txt` and SLSA provenance, and
[SECURITY.md](SECURITY.md) shows how to check them.

**Agents installing tokenix:** use the release binary and the `latest` URL, never a fixed
version, then run `tokenix doctor`.

</details>

## How it works

```mermaid
flowchart LR
  A[Agent runs<br/>a command] --> B[Tool's own<br/>short format]
  B --> C[Known noise<br/>removed by name]
  C --> D[What is still large<br/>folded by content]
  D --> E[Agent]
  D -. original kept .-> F[(tokenix retrieve)]
```

1. **Ask the tool first.** `git status` runs as `git status --short --branch` and
   `ruff check` as `ruff check --output-format concise`. [152 commands in 90 tools](docs/SHORT_FORMATS.md)
   have a short format mapped. If your version of the tool refuses the option, the original
   command runs.
2. **Remove known noise.** 558 filters take out banners, progress and passing tests. Each one
   has at least two tests with real cases, and a failure is never reported as success.
3. **Fold what is still large.** A line that repeats becomes one line with a count and every
   place it happened. Rare lines always show. File contents and diffs are not rearranged.
   Above 8,000 tokens, what does not repeat becomes an outline with line numbers.

| The agent wants to… | tokenix |
|---|---|
| Read a file | Does nothing |
| Search with grep | Only adds a limit when the search has none |
| Run a command it knows | Runs it shorter, with the same exit code |
| Run anything else | Does nothing |

Need the full output? `tokenix retrieve <key>` returns the exact bytes, whole or in part
(`--lines 10-40`, `--grep error`). `TOKENIX_DISABLED=1 <command>` skips tokenix once.

Two things are up to you, both off or empty by default:
[your own filters](docs/REFERENCE.md#write-your-own), written in TOML, and
[a cheaper model](docs/REFERENCE.md#optional-a-cheaper-model-for-long-reports) of your choice
to read reports that are still long.

## Connect your agent

| Agent | Command | Guide |
|---|---|---|
| Claude Code | `tokenix install-hook --tool claude-code` | [Guide](docs/agents/claude-code.md) |
| OpenAI Codex CLI | `tokenix install-hook --tool codex` | [Guide](docs/agents/codex.md) |
| GitHub Copilot | `tokenix install-hook --tool copilot` | [Guide](docs/agents/copilot.md) |
| OpenCode | `tokenix install-hook --tool opencode` | [Guide](docs/agents/opencode.md) |
| Antigravity | `tokenix install-hook --tool antigravity` | [Guide](docs/agents/antigravity.md) |
| Any MCP client | `tokenix mcp` | [Guide](docs/agents/mcp.md) |

Each guide says what is installed, what is intercepted and how to undo it.
`tokenix remove-hook --tool <agent>` takes it out.

## Ask about the code

The index knows where each symbol is defined and who calls it. You and the agent ask the same
way:

```console
$ tokenix callers apply_tax
## Callers of `apply_tax`
- src/billing.rs:1 [function] invoice_total -> src/billing.rs:5 [function] apply_tax via `apply_tax` (references)
```

| Question | Command |
|---|---|
| Where is it, and what does it look like? | `tokenix symbols apply_tax` · `tokenix read src/billing.rs --symbol apply_tax` |
| Who calls it, and what does it call? | `tokenix callers apply_tax` · `tokenix callees apply_tax` |
| How does one function reach another? | `tokenix path main apply_tax` |
| What can my change break? | `tokenix blast` · `tokenix blast --since origin/main` |
| How is the project organized? | `tokenix modules` · `tokenix deps FILE` · `tokenix cycles` |
| What do I paste into a tool without hooks? | `tokenix pack --budget 8000` |

Most answers can be drawn too, with `--format mermaid`. Files you edit are indexed again before
each answer. Rust, Python, JavaScript, TypeScript, Go, C and C++ have the full call graph;
[other languages](docs/REFERENCE.md#languages) have less.

The index does not search text and does not replace the agent's own grep.

## Numbers

| Measured on this version | Before | After | Removed |
|---|---|---|---|
| 36 real commands, run once each | 156,489 tokens | 47,221 tokens | **69.8%** |
| All 1,218 filter tests, half of them failures that must stay | 50,136 tokens | 32,377 tokens | **35.4%** |

These are tokens taken out of command output, **not a discount on your bill**. Most of a bill is
context that the agent sends again on every request, and we have not measured that yet.
[How to read these numbers](docs/REFERENCE.md#reading-the-numbers) has the caveats, and
`tokenix gain` shows yours. To repeat the second row:
`cargo test filters_deliver_aggregate_token_savings -- --nocapture`.

## Security

- **Your code stays on your machine.** tokenix uses the network only to update itself from this
  repository's releases (`TOKENIX_NO_UPDATE=1` turns it off). `filter generate` and the optional
  model run a command that you chose, which may use the network.
- **A cloned repository cannot change what your agent sees.** Its filters and MCP settings wait
  for `tokenix trust`, and any edit revokes it.
- **Credentials are masked** in logs, recordings and saved failures. The copy that
  `tokenix retrieve` returns is exact, so only file permissions protect it.
- **Secret files are not indexed**: `.env`, `.pem`, keystores and similar.

[SECURITY.md](SECURITY.md) has the full policy. To look for credentials that leaked into agent
transcripts, use [egrix](https://github.com/juninmd/egrix).

## Troubleshooting

| What happens | What to do |
|---|---|
| `No index found` | Run `tokenix index .` in the project root |
| Part of the output is missing | Run the `tokenix retrieve <key>` shown at the end of it |
| A script reads the output of a command | Use `tokenix run --raw "<command>"` or `TOKENIX_RAW=1` |
| A filter of the repository is ignored | `tokenix trust --status`, then `tokenix trust` |
| A new symbol does not show up | Run `tokenix index`: with more than 25 changed files, it is not automatic |
| The first index slows the machine | `tokenix index --cpu-profile low` |
| You want to remove everything | `tokenix remove-hook --tool all`, then delete `~/.tokenix` |

## More

- [Reference](docs/REFERENCE.md): every command, flag, variable, dashboard tab and setting
- [Short output formats](docs/SHORT_FORMATS.md): what each tool is asked for
- [Architecture](docs/ARCHITECTURE.md): how it works inside, and why
- [Contributing](CONTRIBUTING.md): `./scripts/verify.sh` runs every CI check locally

MIT licensed. See [LICENSE](LICENSE). The images above are drawn by the real dashboard:
`./scripts/readme-prints.sh` redraws them.
