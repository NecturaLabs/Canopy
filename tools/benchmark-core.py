#!/usr/bin/env python3
"""Measure release core reads and optional headless frames; check their p95 budgets."""
from __future__ import annotations

import argparse
import math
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
FRAME_TEST = ("cargo", "test", "--locked", "--release", "-p", "canopy-app", "--bin", "canopy")
FRAME_CASES = ("history", "history-diff", "changes-unified", "changes-split", "resolver")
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


def measurements(
    output: str, operations: tuple[str, ...] = OPERATIONS,
) -> dict[str, Timing]:
    """Convert nanoseconds to milliseconds and require exactly one complete result per case."""
    results = {}
    for line in output.splitlines():
        # Serial libtest writes its test-start indicator before the first uncaptured line.
        line = re.sub(r"^test \S+ \.\.\. (?=CANOPY_PERF )", "", line)
        if not line.startswith("CANOPY_PERF "):
            continue
        _, name, first, median, p95 = line.split()
        if name in results:
            raise ValueError(f"duplicate measurement for {name}")
        raw = tuple(map(int, (first, median, p95)))
        if min(raw) < 0 or raw[1] > raw[2]:
            raise ValueError(f"invalid measurement for {name}")
        results[name] = (raw[0] / 1_000_000, raw[1] / 1_000_000, raw[2] / 1_000_000)
    if results.keys() != set(operations):
        missing = sorted(set(operations) - results.keys())
        unexpected = sorted(results.keys() - set(operations))
        raise ValueError(f"incomplete benchmark output: missing {missing}, unexpected {unexpected}")
    return results


def report(
    operations: tuple[str, ...], results: dict[str, Timing], limits: dict[str, float],
) -> bool:
    """Print all timings, returning whether any p95 exceeded its limit."""
    print(f"{'Operation':<18} {'First':>10} {'Median':>10} {'p95':>10} {'Budget':>10}  Result")
    failed = False
    for name in operations:
        first, median, p95 = results[name]
        limit = limits.get(name)
        ceiling = "—" if limit is None else f"{limit:.3f}"
        over = limit is not None and p95 > limit
        failed |= over
        result = "OVER BUDGET" if over else "OK" if limit is not None else "reported"
        print(f"{name:<18} {first:10.3f} {median:10.3f} {p95:10.3f} {ceiling:>10}  {result}")
    return failed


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
    return timed_test(
        CARGO_TEST, "core_performance",
        dict(env, CANOPY_PERF_REPO=str(path), CANOPY_PERF_COMMITS=str(total),
             CANOPY_PERF_SAMPLES=str(samples)),
        OPERATIONS,
    )


def timed_test(
    cargo: tuple[str, ...], test: str, env: dict[str, str], operations: tuple[str, ...],
) -> dict[str, Timing]:
    run = subprocess.run(
        [*cargo, "--", "--ignored", "--exact", test, "--nocapture"],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    if run.returncode:
        print(run.stdout, file=sys.stderr)
        run.check_returncode()
    return measurements(run.stdout, operations)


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
    parser.add_argument("--frames", action="store_true", help="also time the synthetic headless UI")
    parser.add_argument("--frame-p95-limit-ms", type=float, metavar="MS",
                        help="p95 ceiling for each headless case (required unless report-only)")
    parser.add_argument("--selftest", action="store_true", help="test reporting without compiling")
    args = parser.parse_args()
    if args.selftest:
        return selftest()
    frame_limit = args.frame_p95_limit_ms
    if frame_limit is not None and (
        not args.frames or args.report_only or not math.isfinite(frame_limit) or frame_limit <= 0
    ):
        parser.error("--frame-p95-limit-ms requires --frames and a positive finite value, without --report-only")
    if args.frames and frame_limit is None and not args.report_only:
        parser.error("--frames requires --frame-p95-limit-ms or --report-only")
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
            failed |= report(
                OPERATIONS, results, {name: limits[size, name] for name in OPERATIONS if limits},
            )
        if args.frames:
            print("\nHeadless CPU frames, 1440 × 900, 50,000 synthetic commits (121 warm scroll frames per case)")
            frames = timed_test(FRAME_TEST, "tab::perf::frame_cost", env, FRAME_CASES)
            ceilings = {} if frame_limit is None else dict.fromkeys(FRAME_CASES, frame_limit)
            failed |= report(FRAME_CASES, frames, ceilings)
    return int(failed)


def selftest() -> int:
    from contextlib import redirect_stdout
    from io import StringIO

    timing_lines = [f"CANOPY_PERF {name} 5000000 1000000 2000000" for name in FRAME_CASES]
    timing_lines[0] = "test tab::perf::frame_cost ... " + timing_lines[0]
    timing_lines[-1] = "CANOPY_PERF resolver 9000000 3000000 4000000"
    results = measurements("\n".join(timing_lines), FRAME_CASES)
    assert results["resolver"] == (9.0, 3.0, 4.0)
    core_lines = [f"CANOPY_PERF {name} 5000000 1000000 2000000" for name in OPERATIONS]
    core_lines[0] = "test core_performance ... " + core_lines[0]
    assert measurements("\n".join(core_lines))["snapshot-page"] == (5.0, 1.0, 2.0)
    buffer = StringIO()
    with redirect_stdout(buffer):
        assert not report(FRAME_CASES, results, {})
        assert not report(FRAME_CASES, results, dict.fromkeys(FRAME_CASES, 4.0))
        assert report(FRAME_CASES, results, dict.fromkeys(FRAME_CASES, 2.0))
    over = [line.split()[0] for line in buffer.getvalue().splitlines() if "OVER BUDGET" in line]
    assert over == ["resolver"]
    for invalid in (
        timing_lines[:-1],
        timing_lines + timing_lines[:1],
        ["log: " + timing_lines[0], *timing_lines[1:]],
    ):
        try:
            measurements("\n".join(invalid), FRAME_CASES)
        except ValueError:
            pass
        else:
            raise AssertionError("missing, duplicate or embedded timing accepted")
    print("benchmark reporting self-test passed")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Benchmark failed: {error}")
