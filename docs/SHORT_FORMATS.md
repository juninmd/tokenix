# Short output formats

The rule: **ask the tool for its own short output first, filter second.** The tool
knows what it found, so it can drop the decoration without guessing. A form is on
this list only when the short output carries the same information: every finding, its
place, the totals and the exit code.

## What tokenix adds

| Command | Added flags |
|---|---|
| `actionlint` | `-oneline` |
| `ansible-lint` | `--format pep8` |
| `apt-get install` | `-q` |
| `apt-get update` | `-q` |
| `apt-get upgrade` | `-q` |
| `bazel build` | `--noshow_progress` |
| `bazel test` | `--noshow_progress` |
| `cargo tree` | `--prefix depth` |
| `checkov` | `--compact --quiet` |
| `clang-tidy` | `--quiet` |
| `composer install` | `--no-progress` |
| `composer require` | `--no-progress` |
| `composer update` | `--no-progress` |
| `cspell` | `--no-progress` |
| `curl` | `-sS` |
| `deno lint` | `--compact` |
| `dotnet build` | `--nologo` |
| `dotnet test` | `--nologo` |
| `g++` | `-fno-diagnostics-show-caret` |
| `gcc` | `-fno-diagnostics-show-caret` |
| `git log` | `--format=%h%x20%as%x20%an%d%n%B` |
| `git show` | `--format=%h%x20%as%x20%an%d%n%B` |
| `git status` | `--short --branch` |
| `gitleaks` | `--no-banner` |
| `golangci-lint run` | `--output.text.print-issued-lines=false` |
| `gradle` | `--console=plain` |
| `gradlew` | `--console=plain` |
| `journalctl` | `--no-hostname` |
| `kics scan` | `--no-progress` |
| `knip` | `--no-progress` |
| `lychee` | `--no-progress` |
| `mvn` | `-B -ntp` |
| `ng build` | `--progress=false` |
| `ninja` | `--quiet` |
| `npm ci` | `--no-fund` |
| `npm i` | `--no-fund` |
| `npm install` | `--no-fund` |
| `phpstan analyse` | `--no-progress` |
| `phpstan analyze` | `--no-progress` |
| `pip install` | `--progress-bar off --disable-pip-version-check` |
| `pip list` | `--format=freeze` |
| `pip-audit` | `--progress-spinner off` |
| `pip3 install` | `--progress-bar off --disable-pip-version-check` |
| `pip3 list` | `--format=freeze` |
| `psalm` | `--no-progress` |
| `pytest` | `--tb=short -rN` |
| `pytest` | `-q --no-header` |
| `rubocop` | `--format simple` |
| `ruff check` | `--output-format concise` |
| `shellcheck` | `-f gcc` |
| `tflint` | `--format compact` |
| `typos` | `--format brief` |
| `uv add` | `--no-progress` |
| `uv lock` | `--no-progress` |
| `uv pip install` | `--no-progress` |
| `uv sync` | `--no-progress` |
| `wget` | `-nv` |

Each row comes from a `short` entry in `assets/filters/*.toml`. A test keeps this
table equal to those files.

## When nothing is added

- The caller already chose a format or a verbosity (the `unless` list of the entry).
- The output goes to a pipe or a file, because something else reads it.
- The command uses shell syntax tokenix does not parse with certainty.
- `TOKENIX_SHORT=0` is set.

If the installed version of the tool refuses the flag, tokenix runs the original command.

## Tools left alone on purpose

| Tools | Why |
|---|---|
| vitest, jest, mocha, playwright | The project's configuration may choose the reporter, and a flag would replace it |
| oxlint, yamllint, tsc, flake8 | Already short when the output is not a terminal |
| eslint | No built-in short format in current versions; the filter gives each finding its path |
| kubectl, terraform, docker, gh and other `-o json` tools | The default table is the short form, and JSON the caller asked for is never changed |

## Adding one

```toml
[[filters.ruff.short]]
after = "ruff check"
add = ["--output-format", "concise"]
unless = ["--output-format"]
```

1. Run both forms on a project with real findings. Compare findings, places, totals
   and the exit code. If one is missing in the short form, do not add it.
2. List in `unless` every flag with which the caller chooses an output.
3. Add the row above. `cargo test --bin tokenix filters::` checks the rest.
