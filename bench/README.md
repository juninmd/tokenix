# Agent benchmark

Does tokenix make an agent cheaper **without making it worse**? This harness
answers with the only evidence that counts: the same agent solving the same
tasks, with and without tokenix, judged by tests the agent never saw.

It lives outside the binary on purpose. Nothing here ships to users.

## Run it

```sh
python3 bench/run.py verify                      # tasks are sound; no model calls
cargo build --release --features full
python3 bench/run.py run --tokenix target/release/tokenix --model MODEL --reps 3
python3 bench/run.py report bench-results.jsonl
```

Needs `python3`, `pytest`, `git` and the `claude` CLI, signed in or with
`ANTHROPIC_API_KEY` set. `--model` takes any model
the CLI accepts and has no default.

`run` stops starting new runs once `--max-total-usd` (default 5) is spent, and
caps each run at `--max-run-usd` (default 0.50). `--dry-run` prints the plan.

## What one run is

1. A task builds its repository in a fresh temporary directory and commits it.
2. The arm is prepared:
   - `baseline`: nothing.
   - `tokenix`: `tokenix index .`, and the `PreToolUse` hook that
     `install-hook --tool claude-code` writes, passed with `--settings`.
3. The agent gets the task prompt, headless, with no settings, MCP servers or
   skills from the machine it runs on. Both arms get their own `TOKENIX_HOME`.
4. The hidden tests are copied in and run. A run is **solved** when they pass
   and every changed file is inside the task's scope.

Runs are shuffled across arms, so a rate limit or a warm cache does not land on
one side. One throwaway call warms the prompt cache before the first run.

## What is measured

| Field | Meaning |
| --- | --- |
| `solved` | hidden tests pass and nothing outside the scope changed |
| `tool_result_chars` | what tools sent back into the context: the part tokenix acts on |
| `turns` | model round trips |
| `input_tokens`, `output_tokens`, `cost_usd` | as reported by the agent CLI |
| `hook_intercepts` | how often the tokenix hook changed a call, from its own log |

Read `tool_result_chars` and `turns` before `input_tokens`. Total input is
mostly the agent's fixed prompt, sent once per turn, so one extra turn outweighs
most savings in tool output. A tokenix arm with `hook_intercepts` at zero
measured nothing.

`report` compares the arms paired by task and gives a 95% bootstrap interval
over tasks. A run the infrastructure broke is dropped from both arms.

## Tasks

A task is one file in `bench/tasks/`:

| Name | Meaning |
| --- | --- |
| `KIND` | `bugfix`, `feature`, `refactor`, `diagnose` or `question` |
| `PROMPT` | what the agent is told |
| `SCOPE` | path prefixes the agent may change |
| `build(repo)` | write the starting repository |
| `hidden(dest)` | write the tests that judge the result |
| `solve(repo)` | apply a reference solution |

`verify` checks that each task fails before any work and passes after `solve`.
Every task builds on the same generated codebase (`_lib.shop`), so the
repository is too large to read whole.

The pilot has five tasks, one per kind.

## Rules that keep it honest

- Add or change tasks **before** looking at results, never after. No task leaves
  the set because of how an arm did on it.
- Same model, same prompt, same flags in both arms.
- Report the solve rate next to every saving. A cheaper arm that solves less is
  not cheaper.
- Results depend on the model and the CLI version. Record both; do not compare
  runs across them.

## Limits of the pilot

- Five small synthetic tasks, which even a small model solves every time. That ceiling hides
  any effect on quality, and tool output is a small share of each run. Real
  repositories and harder tasks are the next step.
- A paired interval over five tasks is wide. Treat anything it shows as a
  direction to check, not a result.
- Only Claude Code, only the default hook.
