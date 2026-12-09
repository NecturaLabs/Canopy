#!/usr/bin/env python3
"""Generate clean fixtures, run the release core benchmark, and check documented budgets."""
from __future__ import annotations

import argparse
import os
import platform
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOC = ROOT / "docs/architecture.md"
SIZES = (5_000, 50_000)
CARGO_TEST = (
    "cargo", "test", "--locked", "--release", "-p", "canopy-core", "--test", "performance",
)
Timing = tuple[float, float, float]  # first, median, p95 in milliseconds
OPERATIONS = (
    "snapshot-page", "snapshot-all", "history-page", "history-all",
    "graph-page", "graph-all", "commit-details", "file-diff",
)


def budgets(path: Path) -> dict[tuple[int, str], float]:
    """Read the ceiling columns from the table in the Performance section."""
    _, section = path.read_text(encoding="utf-8").split("<!-- core-benchmark-budgets -->", 1)
    table, _ = section.split("<!-- /core-benchmark-budgets -->", 1)
    limits = {}
    for line in table.splitlines():
        match = re.fullmatch(r"\| `([a-z-]+)` \| ([\d.]+) \| ([\d.]+) \|", line)
        if match is None:
            continue
        name, *ceilings = match.groups()
        for size, ceiling in zip(SIZES, ceilings, strict=True):
            key = size, name
            value = float(ceiling)
            if key in limits or not 0 < value < float("inf"):
                raise ValueError(f"invalid or duplicate budget for {size} {name}")
            limits[key] = value
    if limits.keys() != {(size, name) for size in SIZES for name in OPERATIONS}:
        raise ValueError("the architecture budget table must name every operation once")
    return limits


def measurements(output: str) -> dict[str, Timing]:
    """Convert nanoseconds to milliseconds and require exactly one complete result per case."""
    results = {}
    for line in output.splitlines():
        if not line.startswith("CANOPY_PERF "):
            continue
        _, name, first, median, p95 = line.split()
        if name in results:
            raise ValueError(f"duplicate measurement for {name}")
        raw = tuple(map(int, (first, median, p95)))
        if min(raw) < 0 or raw[1] > raw[2]:
            raise ValueError(f"invalid measurement for {name}")
        results[name] = (raw[0] / 1_000_000, raw[1] / 1_000_000, raw[2] / 1_000_000)
    if results.keys() != set(OPERATIONS):
        raise ValueError("benchmark did not report every core operation exactly once")
    return results


def git_env(home: Path) -> dict[str, str]:
    env = {name: value for name, value in os.environ.items()
           if not name.upper().startswith("GIT_") and name.upper() != "EMAIL"}
    env.update(
        HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(home / "gitconfig"),
        GIT_TERMINAL_PROMPT="0", LC_ALL="C", TZ="UTC",
    )
    # Preserve rustup/cargo's original install and cache locations after isolating Git's home.
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    return env


def results_for(size: int, samples: int, scratch: Path, env: dict[str, str]) -> dict[str, Timing]:
    path = scratch / f"big-{size}"
    print(f"Building {size:,} mainline commits...", flush=True)
    subprocess.run(
        ["bash", str(ROOT / "tools/mkfixture.sh"), str(path), "big"],
        cwd=ROOT, env=dict(env, BIG_COMMITS=str(size)), check=True,
    )
    total = size + 3 * (size // 50)
    print(f"Measuring {total:,} total commits...", flush=True)
    run = subprocess.run(
        [*CARGO_TEST, "--", "--ignored", "--exact", "core_performance", "--nocapture"],
        cwd=ROOT, env=dict(env, CANOPY_PERF_REPO=str(path), CANOPY_PERF_COMMITS=str(total),
                           CANOPY_PERF_SAMPLES=str(samples)),
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    if run.returncode:
        print(run.stdout, file=sys.stderr)
        run.check_returncode()
    return measurements(run.stdout)


def cpu_name() -> str:
    try:
        cpuinfo = Path("/proc/cpuinfo").read_text(encoding="utf-8")
        for line in cpuinfo.splitlines():
            key, _, value = line.partition(":")
            if key.strip() == "model name":
                return value.strip()
    except OSError:
        pass
    return platform.processor() or platform.machine()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--size", type=int, choices=SIZES, action="append", help="default: both sizes")
    parser.add_argument("--samples", type=int, default=21, help="odd warm sample count (default: 21)")
    parser.add_argument("--report-only", action="store_true", help="measure without checking budgets")
    args = parser.parse_args()
    if not 3 <= args.samples <= 999 or args.samples % 2 == 0:
        parser.error("--samples must be an odd number from 3 through 999")
    limits = {} if args.report_only else budgets(DOC)
    print(f"CPU: {cpu_name()}; OS: {platform.platform()}; profile: release; "
          f"warm samples: {args.samples}", flush=True)
    failed = False
    with tempfile.TemporaryDirectory(prefix="canopy-bench-") as tmp:
        scratch = Path(tmp)
        home = scratch / "home"
        home.mkdir()
        env = git_env(home)
        print(f"Fixture directory: {scratch}; use TMPDIR to choose the filesystem", flush=True)
        for tool in ("git", "rustc"):
            subprocess.run([tool, "--version"], cwd=ROOT, env=env, check=True)
        subprocess.run([*CARGO_TEST, "--no-run"], cwd=ROOT, env=env, check=True)
        for size in sorted(set(args.size or SIZES)):
            results = results_for(size, args.samples, scratch, env)
            print(f"\n{size:,} mainline commits (milliseconds)")
            print(f"{'Operation':<18} {'First':>10} {'Median':>10} {'p95':>10} {'Budget':>10}  Result")
            for name in OPERATIONS:
                first, median, p95 = results[name]
                limit = limits.get((size, name))
                ceiling = "—" if limit is None else f"{limit:.3f}"
                over = limit is not None and p95 > limit
                failed |= over
                result = "OVER BUDGET" if over else "OK" if limit is not None else "reported"
                print(f"{name:<18} {first:10.3f} {median:10.3f} {p95:10.3f} {ceiling:>10}  {result}")
    return int(failed)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Core benchmark failed: {error}")
