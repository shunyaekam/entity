from __future__ import annotations

import datetime
import importlib.machinery
import importlib.util
import json
import os
import tempfile
import time
import unittest
from pathlib import Path

EVAL_PATH = Path(__file__).resolve().parent / "entity-eval"
LOADER = importlib.machinery.SourceFileLoader("entity_eval", str(EVAL_PATH))
SPEC = importlib.util.spec_from_loader("entity_eval", LOADER)
assert SPEC is not None and SPEC.loader is not None
ee = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ee)


class TestTier1ParityAndNoise(unittest.TestCase):
    def test_count_clean_alnum_strips_cos_and_ufffc(self) -> None:
        self.assertEqual(ee.count_clean_alnum("\\ [cos=0.74] \ufffc"), 0)
        self.assertEqual(ee.count_clean_alnum("{9992 [cos=0.7372] \ufffc"), 4)
        self.assertEqual(ee.count_clean_alnum("[cos=0.51] / \ufffc"), 0)
        self.assertEqual(ee.count_clean_alnum("Why do I want to meet the \ufffc"), 19)
        self.assertGreaterEqual(
            ee.count_clean_alnum("Quantum Arena Setup and Progress notes"), 15
        )

    def test_parity_fails_on_blind_calendar_and_notes(self) -> None:
        dd = """# Mac Live Delta
## Upcoming Calendar (Next 7 Days)
- (no upcoming events in next 7 days) `[cal · 2026-12-18]`
## Recently Touched Apple Notes
- (no recently modified notes) `[note:apple · 2026-12-18]`
"""
        model = """# Living Model
## 2. Hard Deadlines (Next 7 Days)
- None in the next 7 days.
"""
        res = ee.check_parity_against_docs(
            cal_count=3,
            notes_count=5,
            day_delta_text=dd,
            model_text=model,
        )
        self.assertEqual(res["status"], "FAIL")
        self.assertEqual(len(res["failures"]), 3)
        joined = " ".join(res["failures"])
        self.assertIn("Calendar blind spot", joined)
        self.assertIn("MODEL.md deadline blind spot", joined)
        self.assertIn("Notes blind spot", joined)

    def test_parity_passes_when_docs_have_events_and_notes(self) -> None:
        dd = """# Mac Live Delta
## Upcoming Calendar (Next 7 Days)
- 2026-12-19: EI filing `[cal · 2026-12-18]`
## Recently Touched Apple Notes
- 2026-12-18: Physics scratchpad `[note:apple · 2026-12-18]`
"""
        model = """# Living Model
## 2. Hard Deadlines (Next 7 Days)
- 2026-12-19: EI filing `[cal · 2026-12-18]`
"""
        res = ee.check_parity_against_docs(
            cal_count=1,
            notes_count=1,
            day_delta_text=dd,
            model_text=model,
        )
        self.assertEqual(res["status"], "PASS")
        self.assertEqual(res["failures"], [])

    def test_token_tax_counter_and_threshold(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            home = Path(td)
            (home / ".gemini").mkdir(parents=True)
            (home / ".claude/skills/entity-recall").mkdir(parents=True)
            (home / ".codex").mkdir(parents=True)

            (home / ".gemini/GEMINI.md").write_text("a" * 400, encoding="utf-8")
            (home / ".claude/CLAUDE.md").write_text("b" * 4000, encoding="utf-8")
            (home / ".codex/AGENTS.md").write_text("c" * 200, encoding="utf-8")
            (home / ".claude/skills/entity-recall/SKILL.md").write_text(
                "---\nname: entity-recall\ndescription: " + ("d" * 2200) + "\n---\nBody ignored.\n",
                encoding="utf-8",
            )

            res = ee.measure_token_tax(home=home, threshold_tokens=1500)
            self.assertEqual(res["status"], "FAIL")
            self.assertEqual(res["providers"]["gemini"]["total_tokens"], 100)
            self.assertEqual(res["providers"]["gemini"]["status"], "PASS")
            self.assertEqual(res["providers"]["claude"]["status"], "FAIL")
            # Body should NOT be counted toward frontmatter skill tokens
            self.assertEqual(res["providers"]["claude"]["skill_count"], 1)
            self.assertGreater(res["providers"]["claude"]["skill_tokens"], 500)
            self.assertLess(res["providers"]["claude"]["skill_tokens"], 600)


class TestTier2ModelRubric(unittest.TestCase):
    def test_rubric_catches_meta_filler_expired_missed_deadline_and_uncited(self) -> None:
        model = """# Living Model
## 1. Active Attractors (Emergent Eigenforms)
- **OpenU** — No completion evidence appears in the bundle. [t3:OpenU · 2026-12-17]
- **Uncited item** — Doing stuff with no tag here.
## 2. Hard Deadlines (Next 7 Days)
- 2026-12-01: Old expired task
## 3. Observed Cross-Source Tensions
- The snapshot shows no clean checkpoint; completion state is unclear. [entity-state · 2026-12-18]
"""
        rubric = ee.evaluate_model_md_rubric(
            model_text=model,
            live_cal_events=[{"date": "2026-12-19", "summary": "EI filing"}],
            today=datetime.date(2026, 12, 18),
        )
        self.assertEqual(rubric["status"], "FAIL")
        by_name = {c["name"]: c for c in rubric["checks"]}
        self.assertEqual(by_name["line_cap_120"]["status"], "PASS")
        self.assertEqual(by_name["no_expired_deadlines"]["status"], "FAIL")
        self.assertEqual(by_name["calendar_coverage"]["status"], "FAIL")
        self.assertEqual(by_name["no_meta_filler"]["status"], "FAIL")
        for phrase in ("the bundle", "the snapshot", "no completion evidence", "no clean checkpoint", "completion state is"):
            self.assertIn(phrase, by_name["no_meta_filler"]["detail"])
        self.assertEqual(by_name["provenance_coverage_100pct"]["status"], "FAIL")

    def test_rubric_passes_clean_model(self) -> None:
        model = """# Living Model
## 1. Active Attractors (Emergent Eigenforms)
- **Physics-Workbench** — Quantum Arena setup active with 3 commits. [t3:Physics-Workbench · 2026-12-18]
## 2. Hard Deadlines (Next 7 Days)
- 2026-12-19: EI filing [cal · 2026-12-18]
## 3. Observed Cross-Source Tensions
- **OpenU vs Physics** — Assignment work pauses while TOORUS ships. [t3:OpenU · 2026-12-17] [git:Physics-Workbench · 2026-12-18]
"""
        rubric = ee.evaluate_model_md_rubric(
            model_text=model,
            live_cal_events=[{"date": "2026-12-19", "summary": "EI filing"}],
            today=datetime.date(2026, 12, 18),
        )
        self.assertEqual(rubric["status"], "PASS")
        self.assertEqual(rubric["passed"], 5)

    def test_rubric_fails_over_120_lines(self) -> None:
        model = "# Living Model\n" + ("\n".join(f"line {i}" for i in range(125)))
        rubric = ee.evaluate_model_md_rubric(model, today=datetime.date(2026, 12, 18))
        by_name = {c["name"]: c for c in rubric["checks"]}
        self.assertEqual(by_name["line_cap_120"]["status"], "FAIL")


class TestTier3AdoptionAudit(unittest.TestCase):
    def _write_jsonl(self, path: Path, records: list[dict], mtime: float) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(json.dumps(r) for r in records) + "\n", encoding="utf-8")
        os.utime(path, (mtime, mtime))

    def test_strict_non_entity_filter_and_verdicts(self) -> None:
        now_t = time.time()
        iso_recent = datetime.datetime.fromtimestamp(now_t - 3600, tz=datetime.timezone.utc).isoformat()
        iso_10d = datetime.datetime.fromtimestamp(now_t - 10 * 86400, tz=datetime.timezone.utc).isoformat()

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ag_root = root / "ag"
            cx_root = root / "codex"
            cl_root = root / "claude"

            # 1. Entity-project Claude transcript (MUST BE EXCLUDED)
            self._write_jsonl(
                cl_root / "proj/entity_session.jsonl",
                [
                    {
                        "type": "assistant",
                        "cwd": "/Users/shunyaekam/Documents/entity",
                        "timestamp": iso_recent,
                        "message": {
                            "content": [
                                {"type": "tool_use", "name": "Bash", "input": {"command": "entity-recall foo; entity-recall bar; entity-recall baz; gwscli list"}}
                            ]
                        },
                    }
                ],
                now_t,
            )

            # 2. Build Thread transcript (MUST BE EXCLUDED)
            self._write_jsonl(
                ag_root / "conv-build/transcript.jsonl",
                [
                    {"type": "USER_INPUT", "created_at": iso_recent, "content": "Entity Build Thread: update scripts/entity-state"},
                    {"type": "PLANNER_RESPONSE", "created_at": iso_recent, "tool_calls": [{"name": "run_command", "args": {"CommandLine": "entity-files list; birdclaw search hi"}}]},
                ],
                now_t,
            )

            # 3. Duplicate transcript_full.jsonl and chunks/ (MUST BE SKIPPED)
            self._write_jsonl(
                ag_root / "conv-real/transcript_full.jsonl",
                [
                    {"type": "PLANNER_RESPONSE", "created_at": iso_recent, "tool_calls": [{"name": "run_command", "args": {"CommandLine": "peekaboo click"}}]},
                ],
                now_t,
            )
            self._write_jsonl(
                ag_root / "conv-real/chunks/0001.jsonl",
                [
                    {"type": "PLANNER_RESPONSE", "created_at": iso_recent, "tool_calls": [{"name": "run_command", "args": {"CommandLine": "peekaboo click"}}]},
                ],
                now_t,
            )

            # 4. Real non-Entity Antigravity transcript with system-prompt noise + real calls + errors
            self._write_jsonl(
                ag_root / "conv-real/transcript.jsonl",
                [
                    {
                        "type": "USER_INPUT",
                        "created_at": iso_recent,
                        "content": "<RULE[user_global]> Always call entity-recall, entity-day, gwscli, peekaboo, agent-browser, birdclaw, imsg, memo! </RULE[user_global]> Fix Physics-Workbench bug.",
                    },
                    {
                        "type": "PLANNER_RESPONSE",
                        "created_at": iso_recent,
                        "tool_calls": [
                            {"name": "run_command", "args": {"CommandLine": "entity-recall 'toorus spec' && memory_check && cat memo.txt"}},
                            {"name": "run_command", "args": {"CommandLine": "entity-recall 'quantum arena'"}},
                            {"name": "run_command", "args": {"CommandLine": "entity-recall 'redshift'"}},
                            {"name": "read_file", "args": {"Path": "/Users/shunyaekam/Cloud/Documents/_state/STATE.md"}},
                        ],
                    },
                    {
                        "type": "TOOL_RESPONSE",
                        "created_at": iso_recent,
                        "content": "Command exited with code 1\nsqlite3.OperationalError: database is locked",
                    },
                ],
                now_t,
            )

            # 5. Real non-Entity Codex transcript from 10 days ago (should make entity-state WATCH)
            self._write_jsonl(
                cx_root / "2026/12/08/rollout-1.jsonl",
                [
                    {"type": "session_meta", "timestamp": iso_10d, "payload": {"cwd": "/Users/shunyaekam/Documents/Physics-Workbench"}},
                    {
                        "type": "response_item",
                        "timestamp": iso_10d,
                        "payload": {
                            "type": "function_call",
                            "name": "shell_command",
                            "arguments": json.dumps({"cmd": "entity-state --project Physics"}),
                        },
                    },
                ],
                now_t - 10 * 86400,
            )

            res = ee.scan_adoption_transcripts(roots=[ag_root, cx_root, cl_root], days=7, ref_ts=now_t)
            self.assertEqual(res["transcripts_scanned"], 2)
            self.assertEqual(res["transcripts_excluded_entity"], 2)

            by_tool = {t["tool"]: t for t in res["tools"]}
            self.assertEqual(by_tool["entity-recall"]["calls_short"], 3)
            self.assertEqual(by_tool["entity-recall"]["verdict"], "KEEP")

            self.assertEqual(by_tool["entity-state"]["calls_short"], 0)
            self.assertEqual(by_tool["entity-state"]["calls_long"], 1)
            self.assertEqual(by_tool["entity-state"]["verdict"], "WATCH")

            self.assertEqual(by_tool["STATE.md"]["calls_short"], 1)
            self.assertEqual(by_tool["STATE.md"]["verdict"], "WATCH")

            # System prompt mentions, entity-project calls, and memory_check/memo.txt must NOT count!
            for zero_tool in ("gwscli", "peekaboo", "agent-browser", "entity-day", "entity-files", "memo", "MODEL.md"):
                self.assertEqual(by_tool[zero_tool]["calls_long"], 0, msg=f"false positive on {zero_tool}")
                self.assertEqual(by_tool[zero_tool]["verdict"], "KILL CANDIDATE")
            self.assertNotIn("birdclaw", by_tool)
            self.assertNotIn("imsg", by_tool)

            fr_patterns = [f["pattern"] for f in res["top_friction"]]
            self.assertIn("Command exited with code != 0", fr_patterns)
            self.assertIn("OperationalError", fr_patterns)


if __name__ == "__main__":
    unittest.main()
