"""Shared pieces for the task repositories.

Every task starts from the same small "shop" codebase with enough modules that
reading all of it is expensive. That is the situation tokenix is for; a
three-file repository would measure nothing.
"""

from __future__ import annotations

import random
import textwrap
from pathlib import Path

PACKAGES = ("catalog", "pricing", "shipping", "inventory", "orders")
VERBS = ("normalize", "collect", "weigh", "rank", "merge", "trim", "score", "bucket", "fold", "clip")
NOUNS = ("batch", "ledger", "window", "series", "quota", "margin", "parcel", "slot", "tally", "bundle")


def write(repo: Path, rel: str, text: str) -> None:
    path = repo / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(textwrap.dedent(text).lstrip("\n"))


def replace(repo: Path, rel: str, old: str, new: str) -> None:
    path = repo / rel
    text = path.read_text()
    if old not in text:
        raise ValueError(f"{rel}: text to replace not found")
    path.write_text(text.replace(old, new))


def _function(rng: random.Random, name: str) -> str:
    factor, modulus, offset = rng.randint(2, 9), rng.randint(11, 97), rng.randint(0, 5)
    return (
        f"def {name}(values, factor={factor}):\n"
        f'    """Fold `values` into one number, weighting each by `factor`."""\n'
        f"    total = {offset}\n"
        f"    for index, value in enumerate(values):\n"
        f"        total += (value * factor + index) % {modulus}\n"
        f"    return total\n"
    )


def shop(repo: Path, seed: int, modules_per_package: int = 8) -> None:
    """Write the base codebase: packages of small pure functions, with tests."""
    rng = random.Random(seed)
    write(repo, "README.md", "# shop\n\nOrder handling for a small store. Run the tests with `python -m pytest`.\n")
    write(repo, "shop/__init__.py", "")
    write(repo, "tests/__init__.py", "")
    for package in PACKAGES:
        write(repo, f"shop/{package}/__init__.py", "")
        for n in range(modules_per_package):
            names = [f"{rng.choice(VERBS)}_{rng.choice(NOUNS)}_{n}{k}" for k in range(5)]
            source = "\n\n".join(_function(rng, name) for name in names)
            module = f"{package}_{n:02d}"
            (repo / "shop" / package / f"{module}.py").write_text(f'"""Helpers for {package}, part {n}."""\n\n\n{source}')
            scope: dict = {}
            exec(source, scope)  # the tests assert what the code really returns
            sample = [rng.randint(1, 40) for _ in range(6)]
            tests = "\n\n".join(
                f"def test_{name}():\n    assert {module}.{name}({sample}) == {scope[name](sample)}\n" for name in names
            )
            (repo / "tests" / f"test_{module}.py").write_text(f"from shop.{package} import {module}\n\n\n{tests}")
