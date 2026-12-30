# tokenix with OpenAI Codex CLI

> `tokenix install-hook --tool codex` is part of the `agents-extra` build feature. Release binaries include it; with `cargo install` add `--features agents-extra` (or `--features full`).

Codex gets three things: instructions that point it at tokenix, two shell helpers,
and a `PreToolUse` hook for terminal commands and `grep_search`.

## Install

```bash
tokenix index .                     # once per repository
tokenix install-hook --tool codex   # always user-level, under ~/.codex/
```

Codex runs a new or changed hook only after you trust it: open `/hooks` in Codex and approve it.

Then load the helpers in your shell profile:

```bash
echo 'source ~/.codex/tokenix-init.sh' >> ~/.bashrc     # bash / zsh
```

```powershell
Add-Content $PROFILE '. ~/.codex/tokenix-init.ps1'      # PowerShell
```

## What gets written

| File | Purpose |
|---|---|
| `~/.codex/instructions.md` | A block between `<!-- tokenix -->` markers asking Codex to prefer `tokenix symbols` / `tokenix read`. Your own text outside the markers is kept |
| `~/.codex/tokenix-init.sh` · `tokenix-init.ps1` | `tx-read <file>` and `tx-symbols <name>`, thin wrappers over `tokenix read` / `tokenix symbols` |
| `~/.codex/hooks.json` | `PreToolUse` hook, matcher `^(Bash\|run_in_terminal\|grep_search)$` |
| `~/.codex/tokenix-codex-hook.ps1` | **Windows only.** A wrapper the hook calls through `powershell -NoProfile -ExecutionPolicy Bypass`, which forwards the payload to `tokenix hook` and the rewritten command back. It sets `TOKENIX_HOOK_SHELL=powershell`, because Codex runs its `Bash` tool under PowerShell there |

On Linux and macOS the hook calls `"<abs path>/tokenix" hook` directly.

## What it does

| Codex calls | tokenix answers |
|---|---|
| A shell command that matches a filter | Rewritten to `tokenix run '<cmd>'` (`updatedInput`), same exit code |
| `git status` | Rewritten to `git status --short --branch` |
| `grep_search` | Same path as Claude's `Grep`: passes through, with a `head_limit` cap on unbounded content output |
| Anything else, or no/stale index | Passes through |

Codex's matcher does not include file reads. For big files, the instructions and
`tx-read` steer Codex towards outlines instead.

## Check that it works

```bash
echo '{"tool_name":"Bash","tool_input":{"command":"git status"}}' | tokenix hook
# → {"hookSpecificOutput":{..."updatedInput":{..."command":"git status --short --branch"...}}}

tx-read src/big_file.rs      # outline of a large file
tokenix gain                 # after a session
tokenix                      # dashboard → Stats tab shows Codex status
```

## Remove

```bash
tokenix remove-hook --tool codex
```

This strips the instructions block, deletes the helper files and removes only the
`tokenix` entries from `hooks.json`. Delete the `source` line from your shell
profile yourself.

[← Back to the README](../../README.md#connect-your-agent)
