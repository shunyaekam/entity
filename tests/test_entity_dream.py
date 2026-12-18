#!/usr/bin/env python3
"""Unit tests for the deterministic promotion gate in scripts/entity-dream."""
from __future__ import annotations

import datetime
import importlib.machinery
import importlib.util
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "scripts" / "entity-dream"
_loader = importlib.machinery.SourceFileLoader("entity_dream", str(SCRIPT_PATH))
_spec = importlib.util.spec_from_loader("entity_dream", _loader)
assert _spec is not None
dream = importlib.util.module_from_spec(_spec)
_loader.exec_module(dream)


VALID_MODEL = """# Living Model (Grounded Snapshot · 2026-12-16 23:20)

> Derived lens over raw immutable traces. Never canonical over source files. Edit or delete any line freely.

## 1. Active Attractors (Emergent Eigenforms)

- **Physics Research & GenMat Outreach** — Active Redshift Curvature Theory work plus Friday Deep Prasad call `[t3:Redshift Curvature Theory · 2026-12-16] [cal · 2026-12-18]`
- **Entity Personal OS** — Cybernetic core canon, unified recall, and automated dream loop `[git:Entity · 2026-12-16]`
- **Health & Body Integration** — Active Health threads and ongoing recovery notes `[t3:Health · 2026-12-16]`
- **Open University & Logistics** — Next OU assignment and EI filing `[t3:OpenU · 2026-12-16] [cal:Home · 2026-12-19]`

## 2. Hard Deadlines (Next 7 Days)

- **2026-12-18 12:30** — Aryan Singh & Deep Prasad (GenMat) `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`
- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`

## 3. Observed Cross-Source Tensions

1. **Prep Compression vs. Deep Build Velocity:** Friday's Deep Prasad call is 37 hours away while the `Discussion` prep note remains unfinished `[cal · 2026-12-18] [note:apple · 2026-12-14]`.
2. **Uncommitted Live Repos:** Active research and Entity branches carry uncommitted changes `[entity-state · 2026-12-16]`.

## 4. Recent Trajectory (7d)

- **Shifted:** Unified `entity-recall`, `entity-day`, and `entity-files` shipped on Backdesk + Mac `[git:Entity · 2026-12-16]`.
- **Stalled:** `Discussion` prep note for Deep Prasad has not been updated since Dec 14 `[note:apple · 2026-12-14]`.

## 5. Highest-Epistemic-Value Question (0 or 1)

> **Do you want to turn the unfinished `Discussion` note and `Redshift Curvature Theory` results into a 1-page Deep Prasad call brief tomorrow?**
"""


class TestEntityDreamPromotionGate(unittest.TestCase):
    def setUp(self) -> None:
        self.today = datetime.date(2026, 12, 16)
        self.now_dt = datetime.datetime(2026, 12, 16, 23, 20)
        self.now_ts = datetime.datetime(2026, 12, 17, 4, 20, tzinfo=datetime.timezone.utc).timestamp()

    def test_valid_candidate_passes(self) -> None:
        ok, reasons, meta = dream.validate_candidate(
            VALID_MODEL, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertTrue(ok, f"Expected pass, got reasons: {reasons}")
        self.assertEqual(reasons, [])
        self.assertLessEqual(meta["lines"], dream.MAX_LINES)
        self.assertIn("Deep Prasad", meta["question"])

    def test_markdown_fence_stripped_and_passes(self) -> None:
        fenced = f"```markdown\n{VALID_MODEL}\n```"
        ok, reasons, _meta = dream.validate_candidate(
            fenced, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertTrue(ok, f"Expected fenced markdown to pass, got: {reasons}")

    def test_rejects_over_120_lines(self) -> None:
        bloated = VALID_MODEL + ("\n- filler line" * 105)
        ok, reasons, meta = dream.validate_candidate(
            bloated, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertGreater(meta["lines"], 120)
        self.assertTrue(any("exceeds line cap" in r for r in reasons))

    def test_rejects_missing_required_section(self) -> None:
        missing_traj = VALID_MODEL.split("## 4. Recent Trajectory (7d)")[0] + (
            "## 5. Highest-Epistemic-Value Question (0 or 1)\n\n- None.\n"
        )
        ok, reasons, _meta = dream.validate_candidate(
            missing_traj, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertTrue(any("missing required section: trajectory" in r for r in reasons))

    def test_rejects_missing_provenance_in_attractors(self) -> None:
        bad = VALID_MODEL.replace(
            "`[git:Entity · 2026-12-16]`",
            "(no citation)",
            1,
        )
        ok, reasons, _meta = dream.validate_candidate(
            bad, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertTrue(any("Active Attractor #2 missing" in r for r in reasons))

    def test_rejects_missing_provenance_in_tensions(self) -> None:
        bad = VALID_MODEL.replace("`[entity-state · 2026-12-16]`", "")
        ok, reasons, _meta = dream.validate_candidate(
            bad, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertTrue(any("Tension #2 missing" in r for r in reasons))

    def test_rejects_stale_past_date_in_deadlines(self) -> None:
        stale = VALID_MODEL.replace(
            "- **2026-12-18 12:30**",
            "- **2026-12-15 19:00** — Expired task `[cal · 2026-12-15]`\n- **2026-12-18 12:30**",
        )
        ok, reasons, _meta = dream.validate_candidate(
            stale, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertTrue(any("expired past date in Hard Deadlines: 2026-12-15" in r for r in reasons))

    def test_rejects_passed_clock_time_today_in_deadlines(self) -> None:
        passed_today = VALID_MODEL.replace(
            "- **2026-12-18 12:30**",
            "- **2026-12-16 19:00** — TMA02 `[cal:Home · 2026-12-16]`\n- **2026-12-18 12:30**",
        )
        ok, reasons, _meta = dream.validate_candidate(
            passed_today, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertFalse(ok)
        self.assertTrue(any("expired past time in Hard Deadlines: 2026-12-16 19:00" in r for r in reasons))

    def test_allows_all_day_today_deadline(self) -> None:
        all_day_today = VALID_MODEL.replace(
            "- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`",
            "- **2026-12-16 00:00** — EI filing `[cal:Home · 2026-12-16]`",
        )
        ok, reasons, _meta = dream.validate_candidate(
            all_day_today, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
        )
        self.assertTrue(ok, f"All-day 00:00 event on today should pass, got: {reasons}")

    def test_rejects_repeated_question_after_48h_ttl(self) -> None:
        old_ts = datetime.datetime.fromtimestamp(self.now_ts - 50 * 3600, datetime.timezone.utc).isoformat()
        log_entries = [
            {
                "ts": old_ts,
                "event": "dream",
                "status": "promoted",
                "question": "Do you want to turn your unfinished Discussion note and Redshift Curvature Theory results into a 1-page Deep Prasad call brief tomorrow?",
            }
        ]
        ok, reasons, _meta = dream.validate_candidate(
            VALID_MODEL, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, log_entries=log_entries
        )
        self.assertFalse(ok)
        self.assertTrue(any("blocked question (expired >48h TTL" in r for r in reasons))

    def test_allows_same_question_within_48h_ttl(self) -> None:
        recent_ts = datetime.datetime.fromtimestamp(self.now_ts - 12 * 3600, datetime.timezone.utc).isoformat()
        log_entries = [
            {
                "ts": recent_ts,
                "event": "dream",
                "status": "promoted",
                "question": "Do you want to turn the unfinished Discussion note and Redshift Curvature Theory results into a 1-page Deep Prasad call brief tomorrow?",
            }
        ]
        ok, reasons, _meta = dream.validate_candidate(
            VALID_MODEL, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, log_entries=log_entries
        )
        self.assertTrue(ok, f"Question within 48h TTL should pass, got: {reasons}")

    def test_rejects_explicitly_dismissed_question_fuzzy(self) -> None:
        recent_ts = datetime.datetime.fromtimestamp(self.now_ts - 600, datetime.timezone.utc).isoformat()
        log_entries = [
            {
                "ts": recent_ts,
                "event": "dismiss",
                "status": "dismissed",
                "question": "Do you want to turn the unfinished Discussion note and Redshift Curvature Theory findings into a 1-page Deep Prasad call brief tomorrow?",
            }
        ]
        ok, reasons, _meta = dream.validate_candidate(
            VALID_MODEL, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, log_entries=log_entries
        )
        self.assertFalse(ok)
        self.assertTrue(any("blocked question (dismissed" in r for r in reasons))

    def test_none_question_passes_even_with_blocked_history(self) -> None:
        no_q = VALID_MODEL.split("## 5. Highest-Epistemic-Value Question (0 or 1)")[0] + (
            "## 5. Highest-Epistemic-Value Question (0 or 1)\n\n- None.\n"
        )
        log_entries = [
            {
                "ts": "2026-12-10T00:00:00Z",
                "event": "dismiss",
                "status": "dismissed",
                "question": "Any previously dismissed question?",
            }
        ]
        ok, reasons, meta = dream.validate_candidate(
            no_q, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, log_entries=log_entries
        )
        self.assertTrue(ok, f"Expected None question to pass, got: {reasons}")
        self.assertEqual(meta["question"], "")

    def test_dream_log_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "dream-log.jsonl"
            dream.append_dream_log({"ts": "2026-12-16T00:00:00Z", "event": "dismiss", "question": "Test Q?"}, p)
            loaded = dream.load_dream_log(p)
            self.assertEqual(len(loaded), 1)
            self.assertEqual(loaded[0]["question"], "Test Q?")

    def test_rejects_banned_meta_filler_phrases(self) -> None:
        phrases = [
            "the bundle records no progress",
            "the snapshot leaves it unclear",
            "no completion evidence appears here",
            "there is no clean checkpoint yet",
            "current completion state is unknown",
            "details are not supplied in this feed",
        ]
        for phrase in phrases:
            with self.subTest(phrase=phrase):
                bad = VALID_MODEL.replace(
                    "Active research and Entity branches carry uncommitted changes",
                    phrase,
                )
                ok, reasons, _meta = dream.validate_candidate(
                    bad, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts
                )
                self.assertFalse(ok, f"Expected rejection for {phrase!r}")
                self.assertTrue(
                    any("banned meta-filler phrase" in r for r in reasons),
                    f"Expected meta-filler reason for {phrase!r}, got: {reasons}",
                )

    def test_rejects_none_deadlines_when_day_delta_has_upcoming_event(self) -> None:
        delta = """# Mac Live Delta Snapshot (2026-12-16 23:20 · host: book)

## Upcoming Calendar (Next 7 Days)
- **2026-12-18 12:30** — Deep Prasad call `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`
- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`

## Last 48h Activity Summary
- (none)
"""
        no_dl = VALID_MODEL.replace(
            "- **2026-12-18 12:30** — Aryan Singh & Deep Prasad (GenMat) `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`\n"
            "- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`",
            "- None in the next 7 days.",
        )
        ok, reasons, _meta = dream.validate_candidate(
            no_dl, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, day_delta_text=delta
        )
        self.assertFalse(ok)
        self.assertTrue(any("omits upcoming calendar event" in r for r in reasons), f"Got: {reasons}")

    def test_rejects_undated_deadlines_when_day_delta_has_upcoming_event(self) -> None:
        delta = """## Upcoming Calendar (Next 7 Days)
- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`
"""
        undated_dl = VALID_MODEL.replace(
            "- **2026-12-18 12:30** — Aryan Singh & Deep Prasad (GenMat) `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`\n"
            "- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`",
            "- EI filing coming up soon",
        )
        ok, reasons, _meta = dream.validate_candidate(
            undated_dl, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, day_delta_text=delta
        )
        self.assertFalse(ok)
        self.assertTrue(any("omits upcoming calendar event" in r for r in reasons), f"Got: {reasons}")

    def test_allows_none_deadlines_when_day_delta_has_no_real_upcoming_events(self) -> None:
        deltas = [
            "## Upcoming Calendar (Next 7 Days)\n- (no upcoming events in next 7 days) `[cal · 2026-12-16]`\n",
            "## Upcoming Calendar (Next 7 Days)\n- (Apple Calendar TCC-blocked; unavailable) `[cal-tcc-blocked · 2026-12-16]`\n",
            "## Upcoming Calendar (Next 7 Days)\n- **2026-12-16 19:00** — Earlier event `[cal:Home · 2026-12-16]`\n",
            "## Upcoming Calendar (Next 7 Days)\n- **2026-12-18 12:30** — Canceled: Deep Prasad `[cal:google · 2026-12-18]`\n",
        ]
        no_dl = VALID_MODEL.replace(
            "- **2026-12-18 12:30** — Aryan Singh & Deep Prasad (GenMat) `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`\n"
            "- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`",
            "- None in the next 7 days.",
        )
        for delta in deltas:
            with self.subTest(delta=delta.splitlines()[1]):
                ok, reasons, _meta = dream.validate_candidate(
                    no_dl, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, day_delta_text=delta
                )
                self.assertTrue(ok, f"Expected pass, got: {reasons}")

    def test_passes_with_dated_deadlines_and_upcoming_day_delta(self) -> None:
        delta = """## Upcoming Calendar (Next 7 Days)
- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`
- **2026-12-23 19:00** — Christmas Eve `[cal:Holidays in Canada · 2026-12-23]`
"""
        ok, reasons, _meta = dream.validate_candidate(
            VALID_MODEL, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, day_delta_text=delta
        )
        self.assertTrue(ok, f"Expected pass with dated deadlines, got: {reasons}")

    def test_rejects_multiline_none_deadline(self) -> None:
        delta = """## Upcoming Calendar (Next 7 Days)
- **2026-12-19 00:00** — EI filing `[cal:Home · 2026-12-19]`
"""
        bad = VALID_MODEL.replace(
            "- **2026-12-18 12:30** — Aryan Singh & Deep Prasad (GenMat) `[cal:aryan.s.shisodiya@gmail.com · 2026-12-18]`",
            "- None.",
        )
        ok, reasons, _meta = dream.validate_candidate(
            bad, today=self.today, now_dt=self.now_dt, now_ts=self.now_ts, day_delta_text=delta
        )
        self.assertFalse(ok)
        self.assertTrue(any("omits upcoming calendar event" in r for r in reasons), f"Got: {reasons}")


if __name__ == "__main__":
    unittest.main()
