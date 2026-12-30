#!/usr/bin/env python3
"""Agent benchmark: the same agent, the same tasks, with and without tokenix.

Each run gets a fresh copy of a task repository. The agent works on it, then
tests it never saw decide whether the task was solved. Token counts and cost
come from the usage the agent CLI reports, not from an estimate.

    bench/run.py verify                 # tasks are sound; no API calls
    bench/run.py run --reps 3           # spend money, write results
    bench/run.py report results.jsonl   # paired comparison

Standard library only. Needs python3, pytest, git and the `claude` CLI.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TASKS = HERE / "tasks"
ARMS = ("baseline", "tokenix")
# What the agent may not touch, whatever the task: the judge's own files.
HIDDEN_DIR = "_hidden"


# ── tasks ────────────────────────────────────────────────────────────────────


class Task:
    """A task module in bench/tasks. See bench/README.md for the contract."""

    def __init__(self, path: Path):
        spec = importlib.util.spec_from_file_location(f"bench_task_{path.stem}", path)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        self.id = path.stem
        self.kind = mod.KIND
        self.prompt = mod.PROMPT.strip()
        self.scope = tuple(mod.SCOPE)
        self.build = mod.build
        self.hidden = mod.hidden
        self.solve = mod.solve


def load_tasks(only: list[str] | None) -> list[Task]:
    sys.path.insert(0, str(TASKS))  # tasks share bench/tasks/_lib.py
    tasks = [Task(p) for p in sorted(TASKS.glob("*.py")) if not p.name.startswith("_")]
    if only:
        known = {t.id for t in tasks}
        missing = [name for name in only if name not in known]
        if missing:
            sys.exit(f"unknown task: {', '.join(missing)}")
        tasks = [t for t in tasks if t.id in only]
    return tasks


def git(repo: Path, *args: str) -> str:
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
    identity = ["-c", "user.name=bench", "-c", "user.email=bench@example.invalid"]
    out = subprocess.run(["git", *identity, *args], cwd=repo, env=env, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)}: {out.stderr.strip()}")
    return out.stdout


def make_repo(task: Task, root: Path) -> Path:
    repo = root / "repo"
    repo.mkdir(parents=True)
    task.build(repo)
    git(repo, "init", "-q", "-b", "main")
    # Byproducts of running Python are not the agent's work.
    (repo / ".git" / "info" / "exclude").write_text("__pycache__/\n.pytest_cache/\n*.pyc\n" + HIDDEN_DIR + "/\n")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "start")
    return repo


def changed_files(repo: Path) -> list[str]:
    git(repo, "add", "-A")
    return [line for line in git(repo, "diff", "--cached", "--name-only", "HEAD").splitlines() if line]


def judge(task: Task, repo: Path) -> dict:
    """Run the hidden tests on whatever the agent left behind."""
    changed = changed_files(repo)
    out_of_scope = [f for f in changed if not f.startswith(task.scope)]
    hidden = repo / HIDDEN_DIR
    shutil.rmtree(hidden, ignore_errors=True)
    hidden.mkdir()
    task.hidden(hidden)
    env = {**os.environ, "PYTHONPATH": str(repo), "PYTHONDONTWRITEBYTECODE": "1"}
    cmd = [sys.executable, "-m", "pytest", "-q", "-x", "-p", "no:cacheprovider", HIDDEN_DIR]
    try:
        test = subprocess.run(cmd, cwd=repo, env=env, capture_output=True, text=True, timeout=300)
        tests_pass, tail = test.returncode == 0, (test.stdout + test.stderr)[-600:]
    except subprocess.TimeoutExpired:
        tests_pass, tail = False, "hidden tests timed out"
    return {
        "solved": tests_pass and not out_of_scope,
        "tests_pass": tests_pass,
        "out_of_scope": out_of_scope,
        "changed": changed,
        "test_tail": "" if tests_pass else tail,
    }


# ── verify ───────────────────────────────────────────────────────────────────


def cmd_verify(args) -> int:
    """A task is sound when it starts unsolved and its reference solution solves it."""
    bad = 0
    for task in load_tasks(args.task):
        with tempfile.TemporaryDirectory(prefix="tokenix-bench-") as tmp:
            repo = make_repo(task, Path(tmp))
            before = judge(task, repo)
            shutil.rmtree(repo / HIDDEN_DIR, ignore_errors=True)
            task.solve(repo)
            after = judge(task, repo)
        problems = []
        if before["tests_pass"]:
            problems.append("already passes before any work")
        if not after["solved"]:
            problems.append(f"reference solution fails: {after['out_of_scope'] or after['test_tail']}")
        bad += bool(problems)
        print(f"{'FAIL' if problems else 'ok  '}  {task.id:<28} {task.kind:<10} {'; '.join(problems)}")
    return 1 if bad else 0


# ── run ──────────────────────────────────────────────────────────────────────


def tokenix_settings(tokenix: Path) -> dict:
    """What `tokenix install-hook --tool claude-code --local` writes."""
    return {
        "hooks": {
            "PreToolUse": [
                {
                    "matcher": "^(Grep|Bash|PowerShell|grep_search|run_in_terminal)$",
                    "hooks": [{"type": "command", "command": f'"{tokenix}" hook', "timeout": 10}],
                }
            ]
        }
    }


def prepare_arm(arm: str, repo: Path, root: Path, tokenix: Path | None) -> dict:
    env = dict(os.environ)
    # Both arms get their own tokenix home, so nothing on this machine leaks in.
    env["TOKENIX_HOME"] = str(root / "tokenix-home")
    env["TOKENIX_NO_TUI"] = "1"
    if arm == "tokenix":
        subprocess.run([str(tokenix), "index", "."], cwd=repo, env=env, capture_output=True, check=True)
        # Passed with --settings, not left in the repository: in a headless run
        # the agent does not load hooks from a project it was never told to
        # trust, and the hook would silently never fire.
        (root / "settings.json").write_text(json.dumps(tokenix_settings(tokenix), indent=2))
        exclude = repo / ".git" / "info" / "exclude"
        exclude.write_text(exclude.read_text() + ".tokenix/\n")
    else:
        (root / "settings.json").write_text("{}")
    return env


def hook_intercepts(*dirs: Path) -> int:
    """How often the tokenix hook changed a tool call, read from its own log.

    Zero in the tokenix arm means the arm measured nothing: the agent never ran
    a command tokenix acts on, or the hook was not wired.
    """
    count = 0
    for base in dirs:
        for path in base.rglob("*") if base.is_dir() else ():
            if path.is_file() and path.stat().st_size < 5_000_000 and path.suffix in (".jsonl", ".log", ".json"):
                count += path.read_text(errors="ignore").count('"intercepted"')
    return count


def warm_up(args) -> None:
    """One throwaway call, so the first measured run does not pay to cache the
    agent's own system prompt while later runs read it from the cache."""
    with tempfile.TemporaryDirectory(prefix="tokenix-bench-") as tmp:
        cmd = [args.claude, "-p", "Reply with the single word ok.", "--model", args.model, "--output-format", "json",
               "--setting-sources", "project", "--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence"]
        subprocess.run(cmd, cwd=tmp, capture_output=True, text=True, timeout=180, stdin=subprocess.DEVNULL)


def run_agent(task: Task, repo: Path, env: dict, args) -> dict:
    cmd = [
        args.claude, "-p", task.prompt,
        "--model", args.model,
        "--output-format", "stream-json", "--verbose",
        # Nothing from the person running the benchmark; the arm's settings
        # file is the only difference between the two arms.
        "--setting-sources", "project",
        "--settings", str(repo.parent / "settings.json"),
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--permission-mode", "bypassPermissions",
        "--no-session-persistence",
        "--max-budget-usd", str(args.max_run_usd),
    ]
    started = time.time()
    try:
        out = subprocess.run(cmd, cwd=repo, env=env, capture_output=True, text=True, timeout=args.timeout, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return {"agent_error": "timeout", "seconds": round(time.time() - started, 1)}
    seconds = round(time.time() - started, 1)
    result, tool_calls, tool_chars = None, 0, 0
    for line in out.stdout.splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if event.get("type") == "result":
            result = event
        elif event.get("type") == "user":
            content = event.get("message", {}).get("content")
            for block in content if isinstance(content, list) else ():
                if isinstance(block, dict) and block.get("type") == "tool_result":
                    body = block.get("content")
                    tool_calls += 1
                    tool_chars += len(body if isinstance(body, str) else json.dumps(body))
    if result is None:
        return {"agent_error": f"no result (exit {out.returncode}): {out.stderr[-300:]}", "seconds": seconds}
    usage = result.get("usage", {})
    fresh = usage.get("input_tokens", 0)
    written = usage.get("cache_creation_input_tokens", 0)
    read = usage.get("cache_read_input_tokens", 0)
    record = {
        "seconds": seconds,
        "turns": result.get("num_turns"),
        "input_tokens": fresh + written + read,
        "input_fresh": fresh,
        "cache_write": written,
        "cache_read": read,
        "output_tokens": usage.get("output_tokens", 0),
        # What tools sent back into the context. This is the part tokenix acts
        # on; total input is mostly the agent's fixed prompt, once per turn.
        "tool_calls": tool_calls,
        "tool_result_chars": tool_chars,
        "cost_usd": result.get("total_cost_usd", 0.0),
        "models": sorted(result.get("modelUsage", {})),
        "stop": result.get("terminal_reason") or result.get("subtype"),
    }
    if result.get("is_error"):
        record["agent_error"] = str(result.get("result", "error"))[:300]
    return record


def cmd_run(args) -> int:
    tokenix = Path(args.tokenix).resolve() if args.tokenix else None
    arms = [a for a in ARMS if a in args.arm]
    if "tokenix" in arms and not (tokenix and tokenix.is_file()):
        sys.exit("--tokenix must point at a built binary, e.g. target/release/tokenix")
    tasks = load_tasks(args.task)
    out_path = Path(args.out)
    version = ""
    if tokenix:
        version = subprocess.run([str(tokenix), "--version"], capture_output=True, text=True).stdout.strip()

    # Interleave arms and shuffle, so drift over the session (rate limits,
    # model updates, a warm cache) does not land on one arm.
    plan = [(t, arm, rep) for rep in range(args.reps) for t in tasks for arm in arms]
    random.Random(args.seed).shuffle(plan)
    print(f"{len(plan)} runs: {len(tasks)} tasks x {len(arms)} arms x {args.reps} reps, model {args.model}")
    if args.dry_run:
        for task, arm, rep in plan:
            print(f"  {task.id}  {arm}  rep {rep}")
        return 0

    warm_up(args)
    spent = 0.0
    with out_path.open("a") as out:
        for n, (task, arm, rep) in enumerate(plan, 1):
            if spent >= args.max_total_usd:
                print(f"stopped: spent ${spent:.2f}, the ceiling is ${args.max_total_usd:.2f}")
                return 2
            with tempfile.TemporaryDirectory(prefix="tokenix-bench-") as tmp:
                root = Path(tmp)
                repo = make_repo(task, root)
                env = prepare_arm(arm, repo, root, tokenix)
                record = run_agent(task, repo, env, args)
                record["hook_intercepts"] = hook_intercepts(root / "tokenix-home", repo / ".tokenix")
                record.update(judge(task, repo))
            record.update(task=task.id, kind=task.kind, arm=arm, rep=rep, model=args.model, tokenix=version, ts=int(time.time()))
            spent += record.get("cost_usd") or 0.0
            out.write(json.dumps(record) + "\n")
            out.flush()
            mark = "ERR " if record.get("agent_error") else ("pass" if record["solved"] else "fail")
            print(f"[{n}/{len(plan)}] {mark} {task.id:<28} {arm:<9} turns={record.get('turns') or 0:>3} tool_chars={record.get('tool_result_chars', 0):>7} in={record.get('input_tokens', 0):>8} out={record.get('output_tokens', 0):>6} hooks={record['hook_intercepts']:>2} ${record.get('cost_usd', 0):.4f}  total ${spent:.2f}")
    return 0


# ── report ───────────────────────────────────────────────────────────────────


def bootstrap(diffs: list[float], seed: int = 7, rounds: int = 5000) -> tuple[float, float]:
    """95% interval for the mean of paired differences, resampling tasks."""
    if len(diffs) < 2:
        return (float("nan"), float("nan"))
    rng = random.Random(seed)
    means = sorted(statistics.fmean(rng.choices(diffs, k=len(diffs))) for _ in range(rounds))
    return means[int(rounds * 0.025)], means[int(rounds * 0.975)]


def cmd_report(args) -> int:
    rows = [json.loads(line) for path in args.results for line in Path(path).read_text().splitlines() if line.strip()]
    # A run the infrastructure broke says nothing about either arm. Drop the
    # same (task, rep) from both, so the comparison stays paired.
    broken = {(r["task"], r["rep"]) for r in rows if r.get("agent_error")}
    kept = [r for r in rows if (r["task"], r["rep"]) not in broken]
    if broken:
        print(f"dropped {len(broken)} (task, rep) pairs with an agent error, in both arms\n")

    def arm_rows(arm):
        return [r for r in kept if r["arm"] == arm]

    print(f"{'arm':<10}{'runs':>6}{'solved':>9}{'turns':>7}{'tool chars':>12}{'input':>12}{'output':>10}{'cost':>10}{'cost/solved':>14}{'hook hits':>11}")
    for arm in ARMS:
        rs = arm_rows(arm)
        if not rs:
            continue
        solved = sum(r["solved"] for r in rs)
        cost = sum(r["cost_usd"] for r in rs)
        per = f"${cost / solved:.4f}" if solved else "n/a"
        hits = statistics.fmean(r.get("hook_intercepts", 0) for r in rs)
        turns = statistics.fmean(r.get("turns") or 0 for r in rs)
        print(f"{arm:<10}{len(rs):>6}{solved / len(rs):>8.0%} {turns:>6.1f}{statistics.fmean(r.get('tool_result_chars', 0) for r in rs):>12,.0f}{statistics.fmean(r['input_tokens'] for r in rs):>12,.0f}{statistics.fmean(r['output_tokens'] for r in rs):>10,.0f}{'$%.4f' % (cost / len(rs)):>10}{per:>14}{hits:>11.1f}")

    def per_task(arm, key):
        by = {}
        for r in arm_rows(arm):
            by.setdefault(r["task"], []).append(float(r.get(key) or 0))
        return {task: statistics.fmean(values) for task, values in by.items()}

    if not (arm_rows("baseline") and arm_rows("tokenix")):
        return 0
    print("\npaired by task, tokenix minus baseline (95% bootstrap interval over tasks)")
    for key, label, unit in (("solved", "solve rate", "pp"), ("tool_result_chars", "tool output", "%"), ("turns", "turns", "%"), ("input_tokens", "input tokens", "%"), ("cost_usd", "cost", "%")):
        base, tok = per_task("baseline", key), per_task("tokenix", key)
        tasks = sorted(set(base) & set(tok))
        if unit == "pp":
            diffs = [(tok[t] - base[t]) * 100 for t in tasks]
        else:
            diffs = [(tok[t] - base[t]) / base[t] * 100 for t in tasks if base[t]]
        low, high = bootstrap(diffs)
        mean = statistics.fmean(diffs) if diffs else float("nan")
        print(f"  {label:<13}{mean:>+8.1f}{unit:<3} [{low:+.1f}, {high:+.1f}]  n={len(diffs)} tasks")

    print(f"\n{'task':<28}{'solved b/t':>12}{'tool out b':>11}{'tool out t':>11}{'change':>9}")
    base_s, tok_s = per_task("baseline", "solved"), per_task("tokenix", "solved")
    base_i, tok_i = per_task("baseline", "tool_result_chars"), per_task("tokenix", "tool_result_chars")
    for task in sorted(set(base_i) & set(tok_i)):
        change = (tok_i[task] - base_i[task]) / base_i[task] if base_i[task] else float("nan")
        print(f"{task:<28}{base_s[task]:>6.0%}/{tok_s[task]:<5.0%}{base_i[task]:>11,.0f}{tok_i[task]:>11,.0f}{change:>+9.1%}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)

    verify = sub.add_parser("verify", help="check every task without calling a model")
    verify.add_argument("--task", action="append")
    verify.set_defaults(fn=cmd_verify)

    run = sub.add_parser("run", help="run the agent on every task, in each arm")
    run.add_argument("--task", action="append", help="only this task (repeatable)")
    run.add_argument("--arm", action="append", choices=ARMS, help="only this arm (repeatable)")
    run.add_argument("--reps", type=int, default=3)
    run.add_argument("--model", required=True, help="model passed to the agent CLI")
    run.add_argument("--tokenix", help="path to the tokenix binary under test")
    run.add_argument("--claude", default="claude", help="the agent CLI")
    run.add_argument("--out", default="bench-results.jsonl")
    run.add_argument("--max-total-usd", type=float, default=5.0, help="stop starting runs past this spend")
    run.add_argument("--max-run-usd", type=float, default=0.5, help="ceiling for one run")
    run.add_argument("--timeout", type=int, default=900, help="seconds for one run")
    run.add_argument("--seed", type=int, default=1)
    run.add_argument("--dry-run", action="store_true", help="print the plan and stop")
    run.set_defaults(fn=cmd_run)

    report = sub.add_parser("report", help="compare the arms in one or more result files")
    report.add_argument("results", nargs="+")
    report.set_defaults(fn=cmd_report)

    args = parser.parse_args()
    if args.cmd == "run" and not args.arm:
        args.arm = list(ARMS)
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
