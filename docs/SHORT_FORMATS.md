# Short output formats

The rule: **ask the tool for its own short output first, filter second.** The tool
knows what it found, so it can drop the decoration without guessing. A form is on
this list only when the short output carries the same information: every finding, its
place, the totals and the exit code.

## What tokenix adds

| Command | Added flags |
|---|---|
| `ab` | `-q` |
| `actionlint` | `-oneline` |
| `ansible-lint` | `--format pep8` |
| `apt autoremove` | `-q -o Dpkg::Use-Pty=0` |
| `apt dist-upgrade` | `-q -o Dpkg::Use-Pty=0` |
| `apt full-upgrade` | `-q -o Dpkg::Use-Pty=0` |
| `apt install` | `-q -o Dpkg::Use-Pty=0` |
| `apt purge` | `-q -o Dpkg::Use-Pty=0` |
| `apt remove` | `-q -o Dpkg::Use-Pty=0` |
| `apt update` | `-q` |
| `apt upgrade` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get autoremove` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get dist-upgrade` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get install` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get purge` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get remove` | `-q -o Dpkg::Use-Pty=0` |
| `apt-get update` | `-q` |
| `apt-get upgrade` | `-q -o Dpkg::Use-Pty=0` |
| `aws s3 cp` | `--no-progress` |
| `aws s3 mv` | `--no-progress` |
| `aws s3 sync` | `--no-progress` |
| `bazel build` | `--noshow_progress` |
| `bazel test` | `--noshow_progress` |
| `bombardier` | `-p intro,result` |
| `brakeman` | `-q` |
| `cargo tree` | `--prefix depth` |
| `checkov` | `--compact --quiet` |
| `choco install` | `--no-progress` |
| `choco upgrade` | `--no-progress` |
| `clang-tidy` | `--quiet` |
| `composer create-project` | `--no-progress` |
| `composer install` | `--no-progress` |
| `composer remove` | `--no-progress` |
| `composer require` | `--no-progress` |
| `composer update` | `--no-progress` |
| `conda create` | `-q` |
| `conda install` | `-q` |
| `conda remove` | `-q` |
| `conda update` | `-q` |
| `cspell` | `--no-progress` |
| `curl` | `-sS` |
| `deno lint` | `--compact` |
| `deptrac analyse` | `--no-progress` |
| `deptrac analyze` | `--no-progress` |
| `dig` | `+nocmd +noquestion` |
| `docker compose create` | `--quiet-pull` |
| `docker compose run` | `--quiet-pull` |
| `docker compose up` | `--quiet-pull` |
| `dotnet build` | `--nologo` |
| `dotnet test` | `--nologo` |
| `doxygen` | `-q` |
| `feroxbuster` | `--quiet` |
| `ffmpeg` | `-hide_banner` |
| `ffprobe` | `-hide_banner` |
| `flake8` | `--no-show-source` |
| `g++` | `-fno-diagnostics-show-caret` |
| `gcc` | `-fno-diagnostics-show-caret` |
| `gdb` | `-q` |
| `git blame` | `--date=short` |
| `git log` | `--format=%h%x20%as%x20%an%d%n%B` |
| `git show` | `--format=%h%x20%as%x20%an%d%n%B` |
| `git status` | `--short --branch` |
| `gitleaks` | `--no-banner` |
| `gobuster dir` | `-q --no-progress` |
| `gobuster dns` | `-q --no-progress` |
| `gobuster vhost` | `-q --no-progress` |
| `golangci-lint run` | `--output.text.print-issued-lines=false` |
| `gosec` | `-quiet` |
| `gradle` | `--console=plain` |
| `gradlew` | `--console=plain` |
| `htmlhint` | `--format unix` |
| `journalctl` | `--no-hostname` |
| `jq` | `-c` |
| `k6 run` | `--quiet` |
| `kics scan` | `--no-progress` |
| `knip` | `--no-progress` |
| `liquibase` | `--show-banner=false` |
| `locust` | `--only-summary` |
| `luacheck` | `-q` |
| `lychee` | `--no-progress` |
| `mamba create` | `-q` |
| `mamba install` | `-q` |
| `mamba remove` | `-q` |
| `mamba update` | `-q` |
| `markuplint` | `-f Simple` |
| `meson test` | `-q` |
| `mvn` | `-B -ntp` |
| `mypy` | `--no-pretty` |
| `ng build` | `--progress=false` |
| `ninja` | `--quiet` |
| `npm ci` | `--no-fund` |
| `npm dedupe` | `--no-fund` |
| `npm i` | `--no-fund` |
| `npm install` | `--no-fund` |
| `npm list` | `--no-unicode` |
| `npm ls` | `--no-unicode` |
| `npm uninstall` | `--no-fund` |
| `npm update` | `--no-fund` |
| `papermill` | `--no-progress-bar` |
| `php-cs-fixer check` | `--show-progress=none` |
| `php-cs-fixer fix` | `--show-progress=none` |
| `phpstan analyse` | `--no-progress` |
| `phpstan analyze` | `--no-progress` |
| `phpunit` | `--no-progress` |
| `pip install` | `--progress-bar off --disable-pip-version-check` |
| `pip list` | `--format=freeze` |
| `pip-audit` | `--progress-spinner off` |
| `pip3 install` | `--progress-bar off --disable-pip-version-check` |
| `pip3 list` | `--format=freeze` |
| `pipdeptree` | `--encoding ascii` |
| `pmd check` | `--no-progress` |
| `prowler aws` | `--no-banner` |
| `prowler azure` | `--no-banner` |
| `prowler gcp` | `--no-banner` |
| `prowler kubernetes` | `--no-banner` |
| `psalm` | `--no-progress` |
| `pulumi destroy` | `--suppress-progress` |
| `pulumi preview` | `--suppress-progress` |
| `pulumi refresh` | `--suppress-progress` |
| `pulumi up` | `--suppress-progress` |
| `pyrefly check` | `--output-format min-text` |
| `pytest` | `--tb=short -rN` |
| `pytest` | `-q --no-header` |
| `redocly lint` | `--format stylish` |
| `rubocop` | `--format simple` |
| `ruff check` | `--output-format concise` |
| `sam deploy` | `--no-progressbar` |
| `sam package` | `--no-progressbar` |
| `scons` | `-Q` |
| `semgrep` | `--emacs` |
| `semgrep scan` | `--emacs` |
| `shellcheck` | `-f gcc` |
| `tflint` | `--format compact` |
| `tfsec` | `--concise-output` |
| `tofu plan` | `-concise` |
| `tree` | `--charset ascii` |
| `trivy filesystem` | `--no-progress` |
| `trivy fs` | `--no-progress` |
| `trivy image` | `--no-progress` |
| `trivy repo` | `--no-progress` |
| `trivy repository` | `--no-progress` |
| `tsc` | `--pretty false` |
| `twine upload` | `--disable-progress-bar` |
| `ty check` | `--output-format concise` |
| `typos` | `--format brief` |
| `uv add` | `--no-progress` |
| `uv lock` | `--no-progress` |
| `uv pip install` | `--no-progress` |
| `uv sync` | `--no-progress` |
| `wget` | `-nv` |
| `wpscan` | `--no-banner` |
| `yt-dlp` | `--no-progress` |

Each row comes from a `short` entry in `assets/filters/*.toml`. A test keeps this
table equal to those files.

Both forms were run and compared, except where running them needs an account, a server
or another system. These come from the documentation or the source of the tool: `aws s3`,
`choco`, `composer remove` and `create-project`, `conda`, `mamba`, `docker compose`,
`feroxbuster`, `liquibase`, `papermill`, `pmd`, `prowler`, `pulumi`, `sam`, `tofu`,
`trivy`, `twine`, `wpscan` and `yt-dlp`.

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
| pest, `node --test`, `artisan test` | Same, and the compact reporters hide the names of skipped tests or the totals |
| oxlint, yamllint | Already short when the output is not a terminal |
| bandit, cfn-lint, spectral, tidy, chktex, luacheck `--formatter plain`, black `-q` | The short form loses the total, the severity or the place |
| clang | Its flag for no excerpt also hides the total, so the filter removes the excerpt |
| write-good | `--parse` changes the exit code |
| sphinx-build `-q`, nuclei `-silent` | A clean run and a run that did nothing look the same |
| dialyzer | `short` drops the types from the message |
| OpenTofu `apply` and `destroy` | `-concise` also hides what was created |
| docker run, podman run | A refused flag means running the command again, and a container may not allow that |
| testssl | `--quiet` accepts its terms of use for the user |
| textlint, stylelint, secretlint, solhint, erb_lint, haml-lint, reek, rector, kube-score, 7z, fio, autocannon, aria2c, ant, pylint, isort | Measured, and the gain is zero or a few tokens |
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
