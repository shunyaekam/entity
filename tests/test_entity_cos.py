import importlib.machinery
import importlib.util
import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

COS_SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "entity-cos"
loader = importlib.machinery.SourceFileLoader("entity_cos", str(COS_SCRIPT))
spec = importlib.util.spec_from_loader("entity_cos", loader)
entity_cos = importlib.util.module_from_spec(spec)
loader.exec_module(entity_cos)


class TestEntityCos(unittest.TestCase):
    def test_clean_for_speech_strips_markdown_and_urls(self):
        raw = "**TOORUS** finished [PR #23](https://github.com/org/repo/pull/23) with `pytest` green!\n- All 48 tests passed.\n```py\nprint(1)\n```"
        out = entity_cos.clean_for_speech(raw)
        self.assertNotIn("**", out)
        self.assertNotIn("https://", out)
        self.assertNotIn("```", out)
        self.assertIn("TOORUS finished PR 23 with pytest green!", out)
        self.assertIn("All 48 tests passed.", out)

    def test_streaming_sentence_extraction(self):
        full = "TOORUS just finished its run. All forty eight tests passed. Want me to open a PR"
        sents, cursor = entity_cos.extract_complete_sentences(full, 0)
        self.assertEqual(sents, ["TOORUS just finished its run.", "All forty eight tests passed."])
        self.assertEqual(full[cursor:], "Want me to open a PR")

        full2 = full + " now?"
        sents2, cursor2 = entity_cos.extract_complete_sentences(full2, cursor)
        self.assertEqual(sents2, [])
        self.assertEqual(full2[cursor2:].strip(), "Want me to open a PR now?")

    def test_no_reply_detection(self):
        self.assertTrue(entity_cos.is_no_reply("NO_REPLY"))
        self.assertTrue(entity_cos.is_no_reply("  no_reply. "))
        self.assertFalse(entity_cos.is_no_reply("TOORUS finished its build."))

    def test_echo_filter(self):
        self.assertTrue(entity_cos.is_likely_echo("Entity online.", "Entity online.", 1.2))
        self.assertFalse(entity_cos.is_likely_echo("Check what TOORUS is doing.", "Entity online.", 1.2))
        self.assertFalse(entity_cos.is_likely_echo("Entity online.", "Entity online.", 10.0))

    def test_ambient_filler_filter(self):
        self.assertTrue(entity_cos.is_ambient_filler("Yeah.", 20.0, False))
        self.assertTrue(entity_cos.is_ambient_filler("Mm.", 2.0, False))
        self.assertFalse(entity_cos.is_ambient_filler("Yeah.", 3.0, True))
        self.assertFalse(entity_cos.is_ambient_filler("Hello?", 20.0, False))
        self.assertFalse(entity_cos.is_ambient_filler("Stop", 20.0, False))

    def test_wake_word_detection(self):
        self.assertEqual(entity_cos.detect_wake_word("Hey Entity, what's running?"), (True, "what's running"))
        self.assertEqual(entity_cos.detect_wake_word("Jarvis"), (True, ""))
        self.assertEqual(entity_cos.detect_wake_word("We saw it charger."), (False, "We saw it charger."))

    def test_incomplete_clause_detection(self):
        self.assertTrue(entity_cos.is_incomplete_clause("Um I"))
        self.assertTrue(entity_cos.is_incomplete_clause("according to command center, so"))
        self.assertTrue(entity_cos.is_incomplete_clause("Also tell it"))
        self.assertTrue(entity_cos.is_incomplete_clause("Listen to me."))
        self.assertFalse(entity_cos.is_incomplete_clause("What is running right now?"))
        self.assertFalse(entity_cos.is_incomplete_clause("Tell Command Center to fix barge-in."))

    def test_board_filters_subagents_and_detects_transitions(self):
        with tempfile.TemporaryDirectory() as td:
            t3_db = Path(td) / "statev2.sqlite"
            board_db = Path(td) / "board.sqlite"
            con = sqlite3.connect(t3_db)
            con.executescript(
                """
                CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT);
                CREATE TABLE orchestration_v2_projection_threads (
                    thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT,
                    updated_at TEXT, archived_at TEXT, deleted_at TEXT, payload_json TEXT
                );
                CREATE TABLE orchestration_v2_projection_runs (
                    run_id TEXT PRIMARY KEY, thread_id TEXT, ordinal INTEGER, status TEXT,
                    requested_at TEXT, completed_at TEXT
                );
                CREATE TABLE orchestration_v2_projection_runtime_requests (
                    runtime_request_id TEXT PRIMARY KEY, thread_id TEXT, status TEXT
                );
                CREATE TABLE orchestration_v2_projection_messages (
                    message_id TEXT PRIMARY KEY, thread_id TEXT, run_id TEXT, role TEXT,
                    streaming INTEGER, created_at TEXT, updated_at TEXT, payload_json TEXT
                );
                INSERT INTO projection_projects VALUES ('p1', 'Physics-Workbench');
                INSERT INTO orchestration_v2_projection_threads VALUES
                    ('t1', 'p1', 'TOORUS Main', '2026-12-29T10:00:00Z', NULL, NULL, '{}'),
                    ('thread:subagent:abc', 'p1', 'Noisy Subagent', '2026-12-29T10:01:00Z', NULL, NULL, '{}'),
                    ('t2', 'p1', 'Old Settled', '2026-12-29T09:00:00Z', NULL, NULL, '{"settledAt":"2026-12-29T09:05:00Z"}');
                INSERT INTO orchestration_v2_projection_runs VALUES ('r1', 't1', 1, 'running', '2026-12-29T10:00:00Z', NULL);
                """
            )
            con.commit()
            con.close()

            board = entity_cos.T3Board(t3_db=t3_db, board_db=board_db)
            snap = board.snapshot()
            self.assertEqual(len(snap), 1)
            self.assertEqual(snap[0]["thread_id"], "t1")
            self.assertEqual(snap[0]["status"], "running")

            # Seed silently -> 0 deltas
            self.assertEqual(board.diff_and_update(seed_only=True), [])

            # Transition running -> completed
            con = sqlite3.connect(t3_db)
            con.execute("UPDATE orchestration_v2_projection_runs SET status='completed' WHERE run_id='r1'")
            con.execute(
                "INSERT INTO orchestration_v2_projection_messages VALUES ('m1','t1','r1','assistant',0,'2026-12-29T10:02:00Z','2026-12-29T10:02:00Z',?)",
                (json.dumps({"text": "All **tests** passed on IBM Heron."}),),
            )
            con.commit()
            con.close()

            deltas = board.diff_and_update(seed_only=False)
            self.assertEqual(len(deltas), 1)
            self.assertEqual(deltas[0]["kind"], "run_completed")
            self.assertIn("All tests passed on IBM Heron.", deltas[0]["snippet"])

            # Repeated poll -> deduped (0 deltas)
            self.assertEqual(board.diff_and_update(seed_only=False), [])

    def test_proactive_gate_wide_open_and_calibration(self):
        import datetime

        with tempfile.TemporaryDirectory() as td:
            gate_path = Path(td) / "proactive_gate.json"
            gate = entity_cos.ProactiveGate(path=gate_path)
            self.assertTrue(gate_path.exists())

            ev_low = {"source": "mail", "kind": "mail_unread", "priority": 0.45}
            ev_high = {"source": "calendar", "kind": "calendar_imminent", "priority": 0.92}

            # Wide-open initial state allows 0.45
            ok, reason = gate.should_barge_in(ev_low, now_mono=100.0, last_barge_mono=0.0)
            self.assertTrue(ok, reason)

            # Cooldown blocks normal priority, allows urgent >= 0.85
            ok_cd, reason_cd = gate.should_barge_in(ev_low, now_mono=105.0, last_barge_mono=100.0)
            self.assertFalse(ok_cd)
            self.assertEqual(reason_cd, "cooldown")
            ok_urg, _ = gate.should_barge_in(ev_high, now_mono=105.0, last_barge_mono=100.0)
            self.assertTrue(ok_urg)

            # Dismissing mail 3 times raises threshold above 0.45 (0.20 -> 0.32 -> 0.44 -> 0.56)
            for _ in range(3):
                gate.record_feedback("mail", "dismiss", reason="too noisy")
            ok_after, reason_after = gate.should_barge_in(ev_low, now_mono=200.0, last_barge_mono=100.0)
            self.assertFalse(ok_after)
            self.assertTrue(reason_after.startswith("below_threshold"))

            # Reload from disk preserves calibrated threshold & history
            gate2 = entity_cos.ProactiveGate(path=gate_path)
            self.assertEqual(gate2.snapshot()["sources"]["mail"]["dismissed"], 3)
            self.assertAlmostEqual(gate2.snapshot()["sources"]["mail"]["threshold"], 0.56)

            # Quiet hours block normal priority, allow critical >= 0.90
            gate2.record_feedback("mail", "welcome", quiet_hours={"start": 23, "end": 7})
            late = datetime.datetime(2026, 12, 30, 2, 0)
            ok_q, reason_q = gate2.should_barge_in(ev_low, now_dt=late, now_mono=300.0, last_barge_mono=100.0)
            self.assertFalse(ok_q)
            self.assertEqual(reason_q, "quiet_hours")
            ok_qc, _ = gate2.should_barge_in(ev_high, now_dt=late, now_mono=300.0, last_barge_mono=100.0)
            self.assertTrue(ok_qc)

            # Mute / enable source
            gate2.record_feedback("imsg", "mute_source")
            ok_m, reason_m = gate2.should_barge_in({"source": "imsg", "priority": 0.99}, now_mono=400.0)
            self.assertFalse(ok_m)
            self.assertEqual(reason_m, "source_disabled:imsg")

    def test_detect_proactive_feedback_phrases(self):
        self.assertEqual(entity_cos.detect_proactive_feedback("Mute mail", None, 999.0), ("mail", "mute_source"))
        self.assertEqual(entity_cos.detect_proactive_feedback("enable imessage", None, 999.0), ("imsg", "enable_source"))
        self.assertEqual(entity_cos.detect_proactive_feedback("Not now", "calendar", 10.0), ("calendar", "dismiss"))
        self.assertEqual(entity_cos.detect_proactive_feedback("Good catch!", "health", 15.0), ("health", "welcome"))
        self.assertIsNone(entity_cos.detect_proactive_feedback("Not now", "calendar", 120.0))

    def test_app_stream_watcher_deterministic_parsers(self):
        import datetime

        with tempfile.TemporaryDirectory() as td:
            t3_db = Path(td) / "statev2.sqlite"
            board_db = Path(td) / "board.sqlite"
            hlog = Path(td) / "health-log.log"
            dplan = Path(td) / "daily-plan.md"
            hlog.write_text("2026-12-29 08:00|T-inj-left||fact|Initial line\n", encoding="utf-8")
            dplan.write_text("# Daily plan\n- 08:30 Take T4 50 ug with water\n- 20:00 Evening ankle check\n", encoding="utf-8")

            board = entity_cos.T3Board(t3_db=t3_db, board_db=board_db)
            watcher = entity_cos.AppStreamWatcher(board=board, health_log_path=hlog, daily_plan_path=dplan)

            # 1. Calendar parser
            now_dt = datetime.datetime(2026, 12, 30, 10, 0)
            cal_out = "- Standup\n    10:10 - 10:30\n- Later Call\n    14:00 - 14:30\n"
            evs = watcher.parse_icalbuddy_imminent(cal_out, now_dt)
            self.assertEqual(len(evs), 1)
            self.assertEqual(evs[0]["source"], "calendar")
            self.assertEqual(evs[0]["title"], "Standup")
            self.assertEqual(watcher.parse_icalbuddy_imminent(cal_out, now_dt), [])

            # 2. Gmail parser (seed then new urgent thread)
            seed_payload = {"threads": [{"id": "th_old", "messages": [{"subject": "Old", "sender": "a@b.com", "snippet": "hi"}]}]}
            self.assertEqual(watcher.parse_gmail_threads(seed_payload, seed_only=True), [])
            new_payload = {
                "threads": [
                    {"id": "th_old", "messages": [{"subject": "Old", "sender": "a@b.com", "snippet": "hi"}]},
                    {"id": "th_new", "messages": [{"subject": "Urgent: Offer Letter", "sender": "hr@co.com", "snippet": "Please sign", "labelIds": ["IMPORTANT"]}]},
                ]
            }
            mail_evs = watcher.parse_gmail_threads(new_payload, seed_only=False)
            self.assertEqual(len(mail_evs), 1)
            self.assertEqual(mail_evs[0]["kind"], "mail_urgent")
            self.assertGreaterEqual(mail_evs[0]["priority"], 0.70)

            # 3. iMessage parser (seed then new DM)
            self.assertEqual(
                watcher.parse_imsg_chats([{"id": 1, "display_name": "Mom", "last_message_at": "2026-12-30T09:00:00Z", "unread_count": 0, "is_group": False}], seed_only=True),
                [],
            )
            imsg_evs = watcher.parse_imsg_chats(
                [{"id": 1, "display_name": "Mom", "last_message_at": "2026-12-30T10:01:00Z", "unread_count": 1, "is_group": False}],
                seed_only=False,
            )
            self.assertEqual(len(imsg_evs), 1)
            self.assertEqual(imsg_evs[0]["kind"], "imsg_dm")
            self.assertEqual(imsg_evs[0]["priority"], 0.75)

            # 4. Health log + daily plan milestones
            self.assertEqual(watcher._poll_health(seed_only=True), [])
            with open(hlog, "a", encoding="utf-8") as f:
                f.write("2026-12-30 08:28|T-inj-left||fact|Navicular test GREEN 0/10\n")
            h_evs = watcher._poll_health(seed_only=False, now_dt=datetime.datetime(2026, 12, 30, 8, 28))
            kinds = {e["kind"] for e in h_evs}
            self.assertIn("health_log_update", kinds)
            self.assertIn("health_milestone", kinds)

    def test_signal_bus_publish_dedupe_consume_and_jsonl(self):
        with tempfile.TemporaryDirectory() as td:
            db_path = Path(td) / "board.sqlite"
            jsonl_path = Path(td) / "signals.jsonl"
            bus = entity_cos.SignalBus(db_path=db_path, jsonl_path=jsonl_path)

            s1 = bus.publish({"source": "deals", "kind": "price_drop", "title": "EPYC 9354P $890", "summary": "Down 18% on eBay", "priority": 0.72, "dedupe_key": "deal:epyc9354p:890"})
            self.assertIsNotNone(s1)
            self.assertEqual(s1["source"], "deals")
            # Duplicate dedupe_key is rejected
            self.assertIsNone(bus.publish({"source": "deals", "kind": "price_drop", "title": "EPYC 9354P $890", "dedupe_key": "deal:epyc9354p:890"}))

            s2 = bus.publish({"source": "google_sync", "kind": "sync_done", "title": "Drive synced", "priority": 0.35})
            self.assertIsNotNone(s2)

            # JSONL mirror has 2 lines
            lines = [json.loads(ln) for ln in jsonl_path.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(lines), 2)

            # consume_pending returns both once, then empty
            pending = bus.consume_pending(limit=10)
            self.assertEqual(len(pending), 2)
            self.assertEqual(pending[0]["source"], "deals")
            self.assertEqual(bus.consume_pending(limit=10), [])

            # recent() still sees both for cross-silo synthesis
            recent = bus.recent(since_s=3600.0, limit=10)
            self.assertEqual(len(recent), 2)

    def test_cross_silo_synthesis_context_builder(self):
        class _FakeProc:
            def __init__(self, stdout: str):
                self.returncode = 0
                self.stdout = stdout

        def fake_run(cmd, **_kwargs):
            if cmd[0] == "entity-day":
                return _FakeProc("09:00 Chrome: EPYC server motherboard\n09:30 T3: entity-cos work")
            if cmd[0] == "entity-recall":
                return _FakeProc("Note: Backdesk DDR5 ECC RAM budget is $900")
            return _FakeProc("")

        with tempfile.TemporaryDirectory() as td:
            model_md = Path(td) / "MODEL.md"
            model_md.write_text("# Living Model\nUpgrading backdesk EPYC + RAM.", encoding="utf-8")
            sigs = [
                {"source": "deals", "kind": "price_drop", "title": "EPYC 9354P $890", "summary": "Matches backdesk build"},
                {"source": "t3", "kind": "run_completed", "title": "Entity CoS", "summary": "SignalBus tests green"},
            ]
            kw = entity_cos.extract_synthesis_keywords(sigs)
            self.assertIn("epyc", kw)
            ctx = entity_cos.build_cross_silo_synthesis_context(sigs, model_md_path=model_md, run_cmd=fake_run)
            self.assertIn("RECENT UNIFIED SIGNALS:", ctx)
            self.assertIn("LIVING MODEL (EXCERPT):", ctx)
            self.assertIn("TODAY TIMELINE (entity-day):", ctx)
            self.assertIn("ASSOCIATIVE RECALL", ctx)
            self.assertIn("DDR5 ECC RAM", ctx)

    def test_phone_call_active_state_and_turn_dedup(self):
        import threading
        d = entity_cos.EntityCosDaemon.__new__(entity_cos.EntityCosDaemon)
        d._phone_calls_lock = threading.Lock()
        d._active_phone_calls = {}
        d._seen_phone_turns = {}
        hushed = []
        d.hush = lambda: hushed.append(True)

        self.assertFalse(d.is_phone_call_active)
        self.assertTrue(d.set_phone_call_active(True, call_id="call-123", ttl_s=60.0))
        self.assertTrue(d.is_phone_call_active)
        self.assertEqual(len(hushed), 1)

        # Heartbeat refresh does not re-hush
        self.assertTrue(d.set_phone_call_active(True, call_id="call-123", ttl_s=60.0))
        self.assertEqual(len(hushed), 1)

        # Ending call restores room mic
        self.assertFalse(d.set_phone_call_active(False, call_id="call-123"))
        self.assertFalse(d.is_phone_call_active)

        # Turn deduplication
        self.assertTrue(d.claim_phone_turn("turn-abc"))
        self.assertFalse(d.claim_phone_turn("turn-abc"))
        self.assertTrue(d.claim_phone_turn("turn-def"))

    def test_sip_bridge_no_retry_on_timeout(self):
        import importlib.machinery
        import importlib.util
        import urllib.error
        from unittest import mock

        sip_path = Path(__file__).resolve().parents[1] / "scripts" / "entity-sip-bridge"
        loader = importlib.machinery.SourceFileLoader("entity_sip_bridge", str(sip_path))
        spec = importlib.util.spec_from_loader("entity_sip_bridge", loader)
        sip = importlib.util.module_from_spec(spec)
        loader.exec_module(sip)

        pcm = b"\x00\x00" * 1600
        calls = []

        def fake_urlopen_timeout(req, timeout=None):
            calls.append((req.full_url, req.get_header("X-entity-turn-id"), timeout))
            raise TimeoutError("timed out")

        with mock.patch.object(sip, "BOOK_ENDPOINTS", ["http://10.77.0.2:7879", "http://100.73.184.31:7879"]):
            with mock.patch.object(sip.urllib.request, "urlopen", side_effect=fake_urlopen_timeout):
                res = sip.call_book_phone_turn(pcm, call_id="c1", turn_id="t1")
        # Must NOT retry second endpoint on timeout, and must return ("", b"") instead of None (so no CPU fallback)
        self.assertEqual(res, ("", b""))
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][0], "http://10.77.0.2:7879/api/phone-turn")
        self.assertGreaterEqual(calls[0][2], 60.0)

        # ConnectionRefusedError SHOULD fail over to the second endpoint
        calls2 = []

        class _FakeResp:
            headers = {"X-Entity-Reply": "ok"}

            def __enter__(self):
                return self

            def __exit__(self, *a):
                return False

            def read(self):
                return b"RIFF" + b"\x00" * 44

        def fake_urlopen_failover(req, timeout=None):
            calls2.append(req.full_url)
            if len(calls2) == 1:
                raise urllib.error.URLError(ConnectionRefusedError("refused"))
            return _FakeResp()

        with mock.patch.object(sip, "BOOK_ENDPOINTS", ["http://10.77.0.2:7879", "http://100.73.184.31:7879"]):
            with mock.patch.object(sip.urllib.request, "urlopen", side_effect=fake_urlopen_failover):
                res2 = sip.call_book_phone_turn(pcm, call_id="c1", turn_id="t2")
        self.assertEqual(len(calls2), 2)
        self.assertEqual(res2[0], "ok")

    def test_incomplete_clause_detects_mid_thought_pauses(self):
        # Mid-sentence thinking pauses that previously cut off prematurely
        for frag in [
            "Well, I think",
            "Well, I think.",
            "And",
            "And.",
            "I want to",
            "We should",
            "Um, so",
            "Actually, wait.",
            "The thing is",
            "because I think",
        ]:
            self.assertTrue(entity_cos.is_incomplete_clause(frag), f"expected incomplete: {frag!r}")

        # Complete turns must NOT be held
        for done in [
            "What's up?",
            "Pull up the map.",
            "Yes, do that.",
            "Be careful of that.",
            "Send it to the Carbon thread.",
        ]:
            self.assertFalse(entity_cos.is_incomplete_clause(done), f"expected complete: {done!r}")

    def test_worker_loop_coalesces_well_i_think_pause(self):
        import threading
        import time

        daemon = entity_cos.EntityCosDaemon.__new__(entity_cos.EntityCosDaemon)
        daemon.stop_event = threading.Event()
        daemon.turn_queue = entity_cos.queue.Queue()
        daemon.last_proactive_event = None
        daemon.last_proactive_mono = 0.0
        daemon.last_model_mtime = float("inf")
        daemon.pending_proactive_lock = threading.Lock()
        daemon.pending_proactive = []
        dispatched = []
        daemon._board_delta_block = lambda: ""
        daemon._fresh_memory_block = lambda: ""
        daemon._run_cos_turn = lambda prompt, is_proactive=False, user_utterance="": dispatched.append(user_utterance)

        t = threading.Thread(target=daemon._worker_loop, daemon=True)
        t.start()
        try:
            daemon.turn_queue.put({"kind": "user", "text": "Well, I think", "barge_in": True, "heard": ""})
            time.sleep(0.4)
            daemon.turn_queue.put({"kind": "user", "text": "Be careful of that.", "barge_in": False, "heard": ""})
            deadline = time.monotonic() + 3.0
            while not dispatched and time.monotonic() < deadline:
                time.sleep(0.05)
        finally:
            daemon.stop_event.set()
            t.join(timeout=2.0)

        self.assertEqual(len(dispatched), 1)
        self.assertIn("Well, I think Be careful of that.", dispatched[0])

    def test_read_voiceprint_summary_v1_and_v2_multi_centroid(self):
        with tempfile.TemporaryDirectory() as td:
            p1 = Path(td) / "vp_v1.json"
            p1.write_text(json.dumps({
                "version": 1,
                "model": "campplus-192",
                "owner": "aryan",
                "threshold": 0.52,
                "centroid": [0.1] * 192,
                "clips": [{"id": "1", "label": "memo.m4a-1", "embedding": [0.1] * 192}],
            }), encoding="utf-8")
            s1 = entity_cos.read_voiceprint_summary(p1)
            self.assertTrue(s1["enrolled"])
            self.assertEqual(s1["clips"], 1)
            self.assertEqual(s1["centroids"], 1)
            self.assertEqual(s1["domains"], [])

            p2 = Path(td) / "vp_v2.json"
            p2.write_text(json.dumps({
                "version": 2,
                "model": "campplus-192",
                "owner": "aryan",
                "threshold": 0.52,
                "centroid": [0.1] * 192,
                "centroids": [[0.1] * 192, [0.2] * 192, [0.3] * 192],
                "centroidDomains": ["phone", "room-mic", "voice-memo"],
                "clips": [{"id": "1"}, {"id": "2"}, {"id": "3"}],
            }), encoding="utf-8")
            s2 = entity_cos.read_voiceprint_summary(p2)
            self.assertTrue(s2["enrolled"])
            self.assertEqual(s2["clips"], 3)
            self.assertEqual(s2["centroids"], 3)
            self.assertEqual(s2["domains"], ["phone", "room-mic", "voice-memo"])

    def test_cmd_enroll_passes_room_mic_domain_and_aec3(self):
        from unittest import mock
        recorded_cmds = []

        class _Res:
            returncode = 0

        def fake_run(cmd, *a, **kw):
            recorded_cmds.append(cmd)
            return _Res()

        args = entity_cos.argparse.Namespace(
            seconds=25.0,
            domain=None,
            aec_mode="aec3",
            no_sys_aec=False,
            wav=None,
            verify=None,
            replace=False,
            replace_domain=True,
            threshold=None,
            voiceprint="/tmp/vp.json",
            port=7879,
        )
        with mock.patch.object(entity_cos, "find_face_bin", return_value="/usr/local/bin/entity-face"), \
             mock.patch.object(entity_cos.subprocess, "run", side_effect=fake_run):
            rc = entity_cos.cmd_enroll(args)
        self.assertEqual(rc, 0)
        self.assertEqual(len(recorded_cmds), 1)
        cmd = recorded_cmds[0]
        self.assertIn("--aec-mode", cmd)
        self.assertIn("aec3", cmd)
        self.assertIn("--replace-domain", cmd)
        self.assertIn("--enroll-domain", cmd)
        self.assertIn("room-mic", cmd)
        self.assertIn("--enroll-mic", cmd)
        self.assertIn("25.0", cmd)

    def test_bitter_lesson_turn_log_and_living_context(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            tl = entity_cos.CosTurnLog(
                db_path=tmp / "turns.sqlite",
                jsonl_path=tmp / "turns.jsonl",
                memory_md_path=tmp / "memory.md",
            )
            # NO_REPLY must be ignored
            self.assertIsNone(tl.record_turn("background noise", "NO_REPLY", channel="room"))

            long_u = "Can we pass raw recent conversation turns across Chief-of-Staff thread rotations without chopping any words or deadlines?"
            long_e = "Done. Every turn is stored verbatim in SQLite with FTS5 and handed off cleanly across rotations."
            t1 = tl.record_turn(long_u, long_e, thread_id="t-1", channel="room")
            t2 = tl.record_turn("Check the phone call audio path too.", "Phone and text channels are both wired into the same immutable log.", thread_id="t-1", channel="phone")
            self.assertEqual(t1, 1)
            self.assertEqual(t2, 2)

            # Verify JSONL mirror & derived memory.md contain full verbatim text (no [:120] chop)
            jsonl_lines = (tmp / "turns.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(jsonl_lines), 2)
            self.assertEqual(json.loads(jsonl_lines[0])["user"], long_u)
            self.assertIn(long_u, (tmp / "memory.md").read_text(encoding="utf-8"))

            # Verify FTS5 search & read-only SQL
            hits = tl.search_fts("rotations")
            self.assertEqual(len(hits), 1)
            self.assertEqual(hits[0]["id"], 1)
            sql_rows = tl.query_sql("SELECT channel, COUNT(*) AS n FROM cos_turns GROUP BY channel ORDER BY channel")
            self.assertEqual(sql_rows, [{"channel": "phone", "n": 1}, {"channel": "room", "n": 1}])

            # Verify load_living_context injects WHOLE MODEL.md (>1200 chars) + verbatim turns
            model_file = tmp / "MODEL.md"
            model_file.write_text(("A" * 1300) + "\n## 2. Hard Deadlines\n- 2027-01-05 Ship Entity CoS\n", encoding="utf-8")
            with mock.patch.object(entity_cos, "MODEL_MD_PATH", model_file):
                ctx = entity_cos.load_living_context(turn_log=tl)
            self.assertIn("2027-01-05 Ship Entity CoS", ctx)
            self.assertIn("RECENT VERBATIM CONVERSATION", ctx)
            self.assertIn(long_u, ctx)
            self.assertIn("Phone and text channels are both wired", ctx)

    def test_two_stage_triage_push_and_file_rules(self):
        # Stage 1: Quiet FILE rules
        newsletter = {
            "source": "mail",
            "kind": "mail_unread",
            "title": "Weekly AI Digest: 50% off inside",
            "summary": "From newsletter@substack.com: Click here to unsubscribe",
            "meta": {"sender": "newsletter@substack.com", "labels": ["CATEGORY_PROMOTIONS"]},
        }
        tr = entity_cos.triage_event(newsletter)
        self.assertEqual(tr["decision"], "FILE")
        self.assertEqual(tr["status"], "filed")

        receipt = {
            "source": "mail",
            "kind": "mail_unread",
            "title": "Your receipt for order #1234",
            "summary": "From auto-confirm@amazon.com: Order confirmation",
            "meta": {"sender": "auto-confirm@amazon.com", "body": "Order confirmation for USB cable"},
        }
        self.assertEqual(entity_cos.triage_event(receipt)["decision"], "FILE")

        group_noise = {
            "source": "imsg",
            "kind": "imsg_group",
            "title": "the singularity",
            "summary": "5 unread messages in group the singularity",
            "meta": {"is_group": True, "sender": "the singularity", "body": "lmao look at this meme"},
        }
        tr_grp = entity_cos.triage_event(group_noise)
        self.assertEqual(tr_grp["decision"], "FILE")
        self.assertEqual(tr_grp["decision_reason"], "file:imsg_group_chatter")

        heartbeat = {
            "source": "synthesis",
            "kind": "cross_silo_synthesis",
            "title": "Cross-silo (t3, mail)",
            "summary": "routine heartbeat",
        }
        self.assertEqual(entity_cos.triage_event(heartbeat)["decision"], "FILE")

        # Stage 2: Explicit PUSH rules
        dm = {
            "source": "imsg",
            "kind": "imsg_dm",
            "title": "Mom",
            "summary": "1 unread message in Mom: Call me when free",
            "meta": {"is_group": False, "sender": "Mom", "body": "Call me when free"},
        }
        self.assertEqual(entity_cos.triage_event(dm)["decision"], "PUSH")

        group_direct = {
            "source": "imsg",
            "kind": "imsg_group",
            "title": "the singularity",
            "meta": {"is_group": True, "sender": "the singularity", "body": "@aryan are you coming tonight?"},
        }
        self.assertEqual(entity_cos.triage_event(group_direct)["decision"], "PUSH")

        human_mail = {
            "source": "mail",
            "kind": "mail_urgent",
            "title": "Interview schedule for Friday",
            "meta": {"sender": "recruiter@deepmind.com", "body": "Can we confirm 2pm EST?", "labels": ["IMPORTANT"], "urgent": True},
        }
        self.assertEqual(entity_cos.triage_event(human_mail)["decision"], "PUSH")

        cal = {
            "source": "calendar",
            "kind": "calendar_imminent",
            "title": "Physics Lab Sync",
            "summary": "Starts at 14:00 (in 10m)",
        }
        self.assertEqual(entity_cos.triage_event(cal)["decision"], "PUSH")

        t3_done = {
            "source": "t3",
            "kind": "run_completed",
            "title": "Entity Hardening (Entity)",
            "summary": "All unit tests passed.",
        }
        self.assertEqual(entity_cos.triage_event(t3_done)["decision"], "PUSH")

        sys_err = {
            "source": "system",
            "kind": "disk_error",
            "title": "Backdesk root disk at 96%",
            "summary": "Disk full warning on /",
            "priority": 0.9,
        }
        self.assertEqual(entity_cos.triage_event(sys_err)["decision"], "PUSH")

    def test_event_inbox_persistence_and_dispatch_paths(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            inbox = entity_cos.EventInbox(db_path=tmp / "inbox.db")

            # Verify exact required columns exist in inbox_events
            cols = [r["name"] for r in inbox.query_sql("PRAGMA table_info(inbox_events)")]
            for req in ("id", "ts", "source", "sender", "title", "body", "category", "priority", "status", "decision_reason"):
                self.assertIn(req, cols)

            # Enqueue 1 FILE + 1 PUSH event
            filed_row = inbox.enqueue(
                {
                    "dedupe_key": "imsg:grp1",
                    "source": "imsg",
                    "kind": "imsg_group",
                    "title": "the singularity",
                    "meta": {"is_group": True, "sender": "the singularity", "body": "random chatter"},
                }
            )
            push_row = inbox.enqueue(
                {
                    "dedupe_key": "imsg:dm1",
                    "source": "imsg",
                    "kind": "imsg_dm",
                    "title": "Alex",
                    "meta": {"is_group": False, "sender": "Alex", "body": "Are we still on for 5?"},
                }
            )
            self.assertIsNotNone(filed_row)
            self.assertIsNotNone(push_row)
            self.assertEqual(filed_row["status"], "filed")
            self.assertEqual(push_row["status"], "push_pending")

            # Dedupe prevents duplicate rows
            self.assertIsNone(
                inbox.enqueue(
                    {
                        "dedupe_key": "imsg:dm1",
                        "source": "imsg",
                        "kind": "imsg_dm",
                        "title": "Alex",
                    }
                )
            )

            # Persistence across fresh EventInbox instance (simulating thread rotation / restart)
            inbox2 = entity_cos.EventInbox(db_path=tmp / "inbox.db")
            self.assertEqual(inbox2.counts()["filed"], 1)
            self.assertEqual(inbox2.counts()["push_pending"], 1)
            self.assertEqual(len(inbox2.pending_pushes()), 1)

            # Smoke test CoS _run_cos_turn hard fallback when LLM returns NO_REPLY on a PUSH event
            board = entity_cos.T3Board(t3_db=tmp / "missing_t3.sqlite", board_db=tmp / "board.sqlite")

            class FakeCos:
                thread_id = "mcp:test-cos"
                def __init__(self):
                    self.prompts = []
                def send_and_stream(self, prompt, on_sentence=None, cancel_event=None, timeout_s=90.0):
                    self.prompts.append(prompt)
                    return "NO_REPLY"

            fake_cos = FakeCos()
            daemon = entity_cos.EntityCosDaemon(cos=fake_cos, board=board, face_bin="/bin/true")
            daemon.inbox = inbox2
            spoken = []
            daemon.speak = lambda txt: spoken.append(txt)
            daemon._record_cos_turn = lambda: None
            daemon._maybe_rotate_if_idle = lambda: None

            push_ev = dict(push_row)
            push_ev["inbox_id"] = push_row["id"]
            daemon._run_cos_turn("[PROACTIVE_PUSH] test", is_proactive=True, proactive_event=push_ev)

            # Even though FakeCos returned NO_REPLY, fallback spoke aloud and marked event 'pushed'
            self.assertEqual(len(spoken), 1)
            self.assertIn("Alex", spoken[0])
            self.assertEqual(inbox2.counts()["pushed"], 1)
            self.assertEqual(inbox2.counts()["push_pending"], 0)

            # Acknowledge handled
            acked = inbox2.ack_events(event_ids=[push_row["id"]])
            self.assertEqual(acked, 1)
            self.assertEqual(inbox2.counts()["handled"], 1)

    def test_imsg_poller_does_not_spam_on_unchanged_or_decreasing_unread(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            board = entity_cos.T3Board(t3_db=tmp / "missing_t3.sqlite", board_db=tmp / "board.sqlite")
            watcher = entity_cos.AppStreamWatcher(board=board)

            # Seed at unread=33
            chat = {
                "id": 555,
                "name": "+16477643275",
                "contact_name": "Hayden Wong",
                "display_name": "",
                "is_group": False,
                "last_message_at": "2027-01-01T01:20:00.000Z",
                "unread_count": 33,
            }
            self.assertEqual(watcher.parse_imsg_chats([chat], seed_only=True), [])

            # Unread drops 33 -> 32 and last_message_at bumps: MUST NOT fire
            chat_32a = dict(chat, last_message_at="2027-01-01T01:21:00.000Z", unread_count=32)
            self.assertEqual(watcher.parse_imsg_chats([chat_32a], seed_only=False), [])

            # Unread stays 32 while last_message_at keeps changing every 30s: MUST NOT fire
            chat_32b = dict(chat, last_message_at="2027-01-01T01:21:30.000Z", unread_count=32)
            chat_32c = dict(chat, last_message_at="2027-01-01T01:22:00.000Z", unread_count=32)
            self.assertEqual(watcher.parse_imsg_chats([chat_32b], seed_only=False), [])
            self.assertEqual(watcher.parse_imsg_chats([chat_32c], seed_only=False), [])

            # Genuine new incoming message: unread increases 32 -> 33 -> fires ONCE with contact_name
            chat_33 = dict(chat, last_message_at="2027-01-01T01:22:30.000Z", unread_count=33)
            evs = watcher.parse_imsg_chats([chat_33], seed_only=False)
            self.assertEqual(len(evs), 1)
            self.assertEqual(evs[0]["title"], "Hayden Wong")

            # Even if unread bounces 32 -> 33 again, dedupe key (chat_id, unread=33) prevents re-firing
            self.assertEqual(watcher.parse_imsg_chats([chat_32c], seed_only=False), [])
            self.assertEqual(watcher.parse_imsg_chats([dict(chat_33, last_message_at="2027-01-01T01:23:00.000Z")], seed_only=False), [])

    def test_pinned_state_cli_and_bootstrap_injection(self):
        from unittest import mock
        import os

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            pinned_file = tmp / "pinned.md"
            model_file = tmp / "MODEL.md"
            model_file.write_text("# Living Model\nActive work on Entity.\n", encoding="utf-8")
            tl = entity_cos.CosTurnLog(
                db_path=tmp / "turns.sqlite",
                jsonl_path=tmp / "turns.jsonl",
                memory_md_path=tmp / "memory.md",
            )
            tl.record_turn("Lock in State Loop Ports", "Locked in.", thread_id="t1", channel="room")

            r1 = entity_cos.append_pinned_decision("Cybernetic triad: State, Loop, Ports.", pinned_path=pinned_file)
            self.assertIn("Cybernetic triad: State, Loop, Ports.", r1["entry"])
            self.assertFalse(r1["over_budget"])
            self.assertTrue(pinned_file.exists())

            r2 = entity_cos.append_pinned_decision("Ban SaaS card dashboards.", pinned_path=pinned_file)
            self.assertIn("Ban SaaS card dashboards.", pinned_file.read_text(encoding="utf-8"))
            self.assertGreater(r2["chars"], r1["chars"])

            # Verify Static-First, Dynamic-Last order in load_living_context
            with mock.patch.object(entity_cos, "MODEL_MD_PATH", model_file):
                ctx = entity_cos.load_living_context(turn_log=tl, pinned_path=pinned_file)
            self.assertIn("PINNED CANON & LOCKED DECISIONS", ctx)
            self.assertIn("Cybernetic triad: State, Loop, Ports.", ctx)
            self.assertLess(ctx.index("PINNED CANON"), ctx.index("LIVING MODEL:"))
            self.assertLess(ctx.index("LIVING MODEL:"), ctx.index("RECENT VERBATIM CONVERSATION"))

            # Verify _pinned_delta_block fires only on mtime advance
            d = entity_cos.EntityCosDaemon.__new__(entity_cos.EntityCosDaemon)
            d.last_pinned_mtime = pinned_file.stat().st_mtime
            self.assertEqual(d._pinned_delta_block(pinned_path=pinned_file), "")
            os.utime(pinned_file, (d.last_pinned_mtime + 5.0, d.last_pinned_mtime + 5.0))
            delta = d._pinned_delta_block(pinned_path=pinned_file)
            self.assertIn("[PINNED_UPDATE]", delta)
            self.assertIn("Ban SaaS card dashboards.", delta)
            self.assertEqual(d._pinned_delta_block(pinned_path=pinned_file), "")

            # Remove pinned decision
            rem = entity_cos.remove_pinned_decision("SaaS card", pinned_path=pinned_file)
            self.assertEqual(rem["removed"], 1)
            self.assertNotIn("Ban SaaS card dashboards.", pinned_file.read_text(encoding="utf-8"))

    def test_fast_auto_recall_cross_thread_and_latency(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            tl = entity_cos.CosTurnLog(
                db_path=tmp / "turns.sqlite",
                jsonl_path=tmp / "turns.jsonl",
                memory_md_path=tmp / "memory.md",
            )
            tl.record_turn(
                "Do adversarial reduction on the cybernetic architecture.",
                "The organism collapses to State, Loop, and Ports with a thalamus attention filter.",
                thread_id="t-old",
                channel="room",
            )
            tl.record_turn(
                "How do we measure my hoodie zipper for CAD?",
                "Lay the zipper next to a credit card or Canadian quarter for sub-millimeter flattening.",
                thread_id="t-old",
                channel="room",
            )
            tl.record_turn(
                "What's the current status of the cybernetic loop?",
                "Running smoothly right now in the active thread.",
                thread_id="t-new",
                channel="room",
            )

            # Trivial utterance must NOT trigger recall
            blk_triv, ms_triv = entity_cos.fast_auto_recall("Thanks!", turn_log=tl, current_thread_id="t-new")
            self.assertEqual(blk_triv, "")
            self.assertLess(ms_triv, 50.0)

            # Past-work reference across thread rotation recalls t-old, excludes recent t-new, <50ms
            blk, elapsed_ms = entity_cos.fast_auto_recall(
                "Remember what we decided yesterday about cybernetic ports & architecture?",
                turn_log=tl,
                current_thread_id="t-new",
            )
            self.assertIn("[AUTO_RECALL turns.sqlite", blk)
            self.assertIn("State, Loop, and Ports", blk)
            self.assertNotIn("Running smoothly right now", blk)
            self.assertLess(elapsed_ms, 50.0)

            # Hyphens/quotes in query must never raise FTS5 syntax error
            blk_zip, elapsed_zip = entity_cos.fast_auto_recall(
                'What was that "sub-millimeter" hoodie-zipper trick?',
                turn_log=tl,
                current_thread_id="t-new",
            )
            self.assertIn("Canadian quarter", blk_zip)
            self.assertLess(elapsed_zip, 50.0)

    def test_periodic_model_refresh_staleness_and_debounce(self):
        import os
        import time

        with tempfile.TemporaryDirectory() as td:
            model_file = Path(td) / "MODEL.md"
            model_file.write_text("# Living Model\n", encoding="utf-8")
            d = entity_cos.EntityCosDaemon.__new__(entity_cos.EntityCosDaemon)
            d.last_model_refresh_attempt = 0.0

            calls = []

            class _Ok:
                returncode = 0
                stdout = "updated"
                stderr = ""

            def fake_run(cmd, **_kw):
                calls.append(cmd)
                return _Ok()

            now = time.time()
            # Fresh MODEL.md (< 6h old) -> must NOT run entity-dream
            self.assertFalse(d.maybe_refresh_model(now_ts=now, model_path=model_file, interval_s=3600.0, run_cmd=fake_run))
            self.assertEqual(len(calls), 0)

            # Stale MODEL.md (> 6h old) -> runs entity-dream once
            stale_ts = now - 7200.0
            os.utime(model_file, (stale_ts, stale_ts))
            self.assertTrue(d.maybe_refresh_model(now_ts=now, model_path=model_file, interval_s=3600.0, run_cmd=fake_run))
            self.assertEqual(len(calls), 1)

            # Immediate repeat -> debounced
            self.assertFalse(d.maybe_refresh_model(now_ts=now + 60.0, model_path=model_file, interval_s=3600.0, run_cmd=fake_run))
            self.assertEqual(len(calls), 1)

    def test_jarvis_progress_cues_and_barge_in_safety(self):
        import time

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            board = entity_cos.T3Board(t3_db=tmp / "missing_t3.sqlite", board_db=tmp / "board.sqlite")

            class SlowCos:
                thread_id = "mcp:test-slow"
                def __init__(self, delay_s: float, cancel_midway: bool = False):
                    self.delay_s = delay_s
                    self.cancel_midway = cancel_midway
                def send_and_stream(self, prompt, on_sentence=None, cancel_event=None, timeout_s=90.0):
                    t0 = time.monotonic()
                    while time.monotonic() - t0 < self.delay_s:
                        if self.cancel_midway and cancel_event is not None and time.monotonic() - t0 > 0.02:
                            cancel_event.set()
                            return ""
                        if cancel_event is not None and cancel_event.is_set():
                            return ""
                        time.sleep(0.01)
                    if on_sentence:
                        on_sentence("Here is the full answer.")
                    return "Here is the full answer."

            # 1. Slow turn (> ack threshold) emits chime + 1s spoken cue + real reply
            daemon = entity_cos.EntityCosDaemon(cos=SlowCos(0.14), board=board, face_bin="/bin/true")
            daemon.turn_log = entity_cos.CosTurnLog(
                db_path=tmp / "turns.sqlite",
                jsonl_path=tmp / "turns.jsonl",
                memory_md_path=tmp / "memory.md",
            )
            daemon._progress_chime_s = 0.03
            daemon._progress_ack_s = 0.07
            daemon._progress_followup_s = 5.0
            daemon._record_cos_turn = lambda: None
            daemon._maybe_rotate_if_idle = lambda: None
            face_events = []
            daemon.send_face = lambda obj: face_events.append(obj)

            daemon._run_cos_turn("[VOICE]\nAryan: Check my threads", is_proactive=False, user_utterance="Check my threads")
            chimes = [e for e in face_events if "chime" in e]
            says = [e["say"] for e in face_events if "say" in e]
            self.assertEqual(len(chimes), 1)
            self.assertEqual(chimes[0]["chime"], "think")
            self.assertGreaterEqual(len(says), 2)
            self.assertIn(says[0], entity_cos.PROGRESS_ACK_PHRASES)
            self.assertEqual(says[-1], "Here is the full answer.")

            # 2. Barge-in before ack threshold suppresses spoken progress cue
            daemon2 = entity_cos.EntityCosDaemon(cos=SlowCos(0.14, cancel_midway=True), board=board, face_bin="/bin/true")
            daemon2._progress_chime_s = 0.05
            daemon2._progress_ack_s = 0.09
            daemon2._progress_followup_s = 5.0
            daemon2._record_cos_turn = lambda: None
            daemon2._maybe_rotate_if_idle = lambda: None
            face_events2 = []
            daemon2.send_face = lambda obj: face_events2.append(obj)

            daemon2._run_cos_turn("[VOICE]\nAryan: Check my threads", is_proactive=False, user_utterance="Check my threads")
            time.sleep(0.11)
            self.assertEqual([e for e in face_events2 if "say" in e], [])

    def test_room_update_zero_delta_and_new_delta_injection(self):
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            deltas_path = tmp / "room_deltas.jsonl"
            room_map_path = tmp / "room_map.json"
            room_map_path.write_text(
                json.dumps(
                    {
                        "room_id": "main_room",
                        "dimensions_m": {"width": 3.5, "depth": 4.0, "height": 2.4},
                        "anchors": [{"id": "desk0", "kind": "furniture"}],
                    }
                ),
                encoding="utf-8",
            )

            # 1. Zero deltas + normal utterance -> 0 tokens ("")
            blk, wm = entity_cos.build_room_update_block(
                0.0,
                utterance="What is on my calendar today?",
                deltas_path=deltas_path,
                room_map_path=room_map_path,
            )
            self.assertEqual(blk, "")
            self.assertEqual(wm, 0.0)

            # 2. Seed an existing historical delta and initialize daemon watermark
            ev1 = {
                "ts": 1000.0,
                "iso": "2027-01-02 00:10:00",
                "camera": "mac",
                "changed": True,
                "changed_ratio": 0.085,
                "norm_bbox": [680, 380, 920, 620],
                "crop": str(tmp / "delta_1.jpg"),
                "settled_frame": str(tmp / "settled_mac.jpg"),
            }
            deltas_path.write_text(json.dumps(ev1) + "\n", encoding="utf-8")

            board = entity_cos.T3Board(t3_db=tmp / "missing_t3.sqlite", board_db=tmp / "board.sqlite")
            daemon = entity_cos.EntityCosDaemon(cos=None, board=board, face_bin="/bin/true")
            daemon.last_room_delta_ts = entity_cos.latest_room_delta_ts(deltas_path)
            self.assertEqual(daemon.last_room_delta_ts, 1000.0)

            # No new delta since watermark + normal utterance -> 0 tokens
            self.assertEqual(
                daemon._room_delta_block("How are my builds?", deltas_path=deltas_path, room_map_path=room_map_path),
                "",
            )

            # 3. Append a NEW settled delta -> injected ONCE with compact metadata
            ev2 = {
                "ts": 1015.5,
                "iso": "2027-01-02 00:10:15",
                "camera": "mac",
                "changed": True,
                "changed_ratio": 0.123,
                "norm_bbox": [100, 120, 260, 280],
                "crop": str(tmp / "delta_2.jpg"),
                "settled_frame": str(tmp / "settled_mac.jpg"),
            }
            with deltas_path.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(ev2) + "\n")

            blk2 = daemon._room_delta_block("Check my email", deltas_path=deltas_path, room_map_path=room_map_path)
            self.assertIn("[ROOM_UPDATE]", blk2)
            self.assertIn("cam=mac", blk2)
            self.assertIn("region=top-left", blk2)
            self.assertIn("bbox=[100,120,260,280]", blk2)
            self.assertIn(str(tmp / "delta_2.jpg"), blk2)
            self.assertEqual(daemon.last_room_delta_ts, 1015.5)

            # Immediately subsequent turn with no new delta -> 0 tokens again
            self.assertEqual(
                daemon._room_delta_block("And what about Slack?", deltas_path=deltas_path, room_map_path=room_map_path),
                "",
            )

            # 4. On-demand room query with no new delta -> compact room snapshot
            blk_ondemand = daemon._room_delta_block(
                "Hey, what changed in my room?",
                deltas_path=deltas_path,
                room_map_path=room_map_path,
            )
            self.assertIn("[ROOM_UPDATE on-demand]", blk_ondemand)
            self.assertIn("dims=3.5x4.0x2.4m", blk_ondemand)
            self.assertIn(str(tmp / "delta_2.jpg"), blk_ondemand)


if __name__ == "__main__":
    unittest.main()
