#!/usr/bin/env python3
"""Check the stress report's refresh verdict on synthetic log files (no stress run)."""

import datetime
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


REPORT = Path(__file__).with_name("stress_report.py")
START = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)


def event(second, message, repo=None):
    row = {"timestamp": (START + datetime.timedelta(seconds=second)).isoformat(),
           "message": message, "level": "DEBUG", "ms": 1}
    if repo is not None:
        row["span"] = {"name": "repo", "path": repo if repo.startswith("/") else f"/isolated/cache/{repo}"}
    return row


class RefreshVerdict(unittest.TestCase):
    def report(self, snapshots, actions, end=60, options=(), *, truncated=False, corrupt=False,
               cache="/isolated/cache", action_ms=1):
        rows = [event(0, "canopy started"), event(end, "frame stats")]
        if truncated:
            rows.append(event(end, "log size limit reached"))
        rows.extend(event(second, "snapshot", repo) for second, repo in snapshots)
        rows.sort(key=lambda row: row["timestamp"])
        with tempfile.TemporaryDirectory() as tmp:
            log, churn, report, meta = (Path(tmp) / name for name in
                                        ("log.jsonl", "churn.log", "report.json", "meta.txt"))
            meta.write_text(f"cache_dir={cache}\n", encoding="utf-8")
            log.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
            if corrupt:
                with log.open("a", encoding="utf-8") as stream:
                    stream.write("{unreadable log record}\n")
            churn.write_text("".join(
                f"{int(START.timestamp() + second) * 1000} {repo} {action} {rc} {action_ms} test\n"
                for second, repo, action, rc in actions
            ), encoding="utf-8")
            result = subprocess.run([sys.executable, REPORT, "--log", log, "--churn", churn,
                                     "--json", report, "--meta", meta, *options],
                                    capture_output=True, text=True, timeout=10, check=False)
            if result.returncode not in (0, 1):
                self.fail(result.stderr)
            verdict = {row["name"]: (row["status"], row["value"])
                       for row in json.loads(report.read_text(encoding="utf-8"))["verdict"]}
        return result.returncode, verdict

    def test_all_observed_refreshes_are_missed(self):
        code, rows = self.report([(1, "org/one")], [(5, "org/one", "commit", 0)])
        self.assertEqual(rows.get("no missed refresh"), ("FAIL", "1"))
        self.assertEqual(rows["refresh lag p95"][0], "n/a")
        self.assertEqual(code, 1)

    def test_one_refresh_does_not_hide_another_miss(self):
        code, rows = self.report(
            [(1, "org/one"), (2, "org/two"), (6, "org/one")],
            [(5, "org/one", "branch", 0), (7, "org/two", "tag", 0)],
        )
        self.assertEqual(rows["refresh lag p95"], ("PASS", "1.00 s"))
        self.assertEqual(rows.get("no missed refresh"), ("FAIL", "1"))
        self.assertEqual(code, 1)

    def test_incomplete_tail_and_unmatched_repository_are_not_misses(self):
        code, rows = self.report(
            [(1, "org/one")],
            [(5, "org/unknown", "commit", 0), (42, "org/one", "commit", 0)],
        )
        self.assertEqual(rows.get("no missed refresh", ("n/a",))[0], "n/a")
        self.assertEqual(code, 0)

    def test_narrow_window_only_judges_observable_changes_in_the_window(self):
        code, rows = self.report(
            [(8, "org/one"), (20, "org/one")],
            [(5, "org/one", "commit", 0), (19, "org/one", "commit", 0),
             (28, "org/one", "commit", 0)],
            options=("--from", "10", "--until", "25"),
        )
        self.assertEqual(rows["refresh lag p95"], ("PASS", "1.00 s"))
        self.assertEqual(rows["no missed refresh"], ("PASS", "0"))
        self.assertEqual(code, 0)

    def test_first_load_cannot_be_mistaken_for_a_refresh(self):
        code, rows = self.report([(6, "org/one")], [(5, "org/one", "commit", 0)])
        self.assertEqual(rows["refresh lag p95"][0], "n/a")
        self.assertEqual(rows["no missed refresh"][0], "n/a")
        self.assertEqual(code, 0)

    def test_an_unrelated_cache_is_not_a_match(self):
        code, rows = self.report(
            [(1, "/another/cache/org/one")], [(5, "org/one", "commit", 0)],
        )
        self.assertEqual(rows["refresh lag p95"][0], "n/a")
        self.assertEqual(rows["no missed refresh"][0], "n/a")
        self.assertEqual(code, 0)

    def test_a_load_before_the_selected_window_establishes_a_miss(self):
        code, rows = self.report(
            [(1, "org/one")], [(12, "org/one", "commit", 0)],
            options=("--from", "10", "--until", "50"),
        )
        self.assertEqual(rows["no missed refresh"], ("FAIL", "1"))
        self.assertEqual(code, 1)

    def test_missing_cache_metadata_cannot_establish_a_miss(self):
        code, rows = self.report(
            [(1, "org/one")], [(5, "org/one", "commit", 0)], cache="",
        )
        self.assertEqual(rows["no missed refresh"][0], "n/a")
        self.assertEqual(code, 0)

    def test_corrupt_log_cannot_establish_a_miss(self):
        code, rows = self.report(
            [(1, "org/one")], [(5, "org/one", "commit", 0)], corrupt=True,
        )
        self.assertEqual(rows["no missed refresh"][0], "n/a")
        self.assertEqual(code, 0)

    def test_truncated_log_cannot_establish_a_miss(self):
        code, rows = self.report(
            [(1, "org/one")], [(5, "org/one", "commit", 0)], end=30, truncated=True,
        )
        self.assertEqual(rows["no missed refresh"][0], "n/a")
        self.assertEqual(rows["log not truncated"][0], "FAIL")
        self.assertEqual(code, 1)

    def test_late_log_cap_does_not_erase_a_fully_observed_miss(self):
        code, rows = self.report(
            [(1, "org/one")], [(5, "org/one", "commit", 0)],
            truncated=True, options=("--until", "45"),
        )
        self.assertEqual(rows["no missed refresh"], ("FAIL", "1"))
        self.assertEqual(code, 1)

    def test_snapshot_during_the_command_makes_lag_and_miss_uncertain(self):
        for extra in ([], [(25, "org/one")]):
            with self.subTest(later_snapshot=bool(extra)):
                code, rows = self.report(
                    [(1, "org/one"), (4, "org/one"), *extra],
                    [(5, "org/one", "commit", 0)], action_ms=2000,
                )
                self.assertEqual(rows["refresh lag p95"][0], "n/a")
                self.assertEqual(rows["no missed refresh"][0], "n/a")
                self.assertEqual(code, 0)

    def test_exact_window_boundary_is_measured(self):
        code, rows = self.report(
            [(1, "org/one"), (35, "org/one")],
            [(5, "org/one", "checkout", 0), (7, "org/one", "tag", 1),
             (8, "org/one", "write", 0)],
        )
        self.assertEqual(rows["refresh lag p95"], ("FAIL", "30.00 s"))
        self.assertEqual(rows["no missed refresh"], ("PASS", "0"))
        self.assertEqual(code, 1)


if __name__ == "__main__":
    unittest.main()
