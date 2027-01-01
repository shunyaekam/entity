import datetime
import importlib.machinery
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

LAMP_SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "entity-lamp"
loader = importlib.machinery.SourceFileLoader("entity_lamp", str(LAMP_SCRIPT))
spec = importlib.util.spec_from_loader("entity_lamp", loader)
entity_lamp = importlib.util.module_from_spec(spec)
sys.modules["entity_lamp"] = entity_lamp
loader.exec_module(entity_lamp)


class TestEntityLamp(unittest.TestCase):
    def test_oklch_roundtrip_and_shortest_arc_lerp(self):
        for rgb in [(255, 140, 40), (60, 150, 220), (80, 170, 95), (240, 240, 240)]:
            ok = entity_lamp.rgb_to_oklch(*rgb)
            back = entity_lamp.oklch_to_rgb(ok)
            for c1, c2 in zip(rgb, back):
                self.assertLessEqual(abs(c1 - c2), 2)

        # Shortest arc across 350 -> 10 goes through 0, not 180
        a = entity_lamp.OklchColor(0.6, 0.12, 350.0)
        b = entity_lamp.OklchColor(0.6, 0.12, 10.0)
        mid = entity_lamp.lerp_oklch(a, b, 0.5)
        self.assertTrue(mid.H < 5.0 or mid.H > 355.0)

    def test_circadian_curve_night_low_melanopic_vs_daylight(self):
        night_col, night_k, night_phase = entity_lamp.circadian_target(datetime.datetime(2026, 12, 30, 1, 30))
        self.assertEqual(night_phase, "night_ember")
        self.assertLessEqual(night_k, 1900)
        nr, ng, nb = entity_lamp.oklch_to_rgb(night_col)
        # Low melanopic EDI at night: minimal blue channel
        self.assertGreater(nr, nb * 3)

        day_col, day_k, day_phase = entity_lamp.circadian_target(datetime.datetime(2026, 12, 30, 12, 0))
        self.assertEqual(day_phase, "daylight")
        self.assertGreaterEqual(day_k, 3200)
        self.assertGreater(day_col.L, night_col.L + 0.25)

    def test_organism_voice_sync_and_signal_bus_nudges(self):
        org = entity_lamp.LampOrganism(palette="circadian")
        dt_day = datetime.datetime(2026, 12, 30, 12, 0)

        # Baseline idle frame
        f_idle = org.step(dt_s=0.5, now_mono=10.0, now_dt=dt_day)
        self.assertEqual(f_idle["voice_state"], "idle")

        # Speaking with RMS lifts brightness smoothly
        org.update_voice("speaking", rms=0.9)
        f_speak = org.step(dt_s=0.5, now_mono=10.5, now_dt=dt_day)
        self.assertEqual(f_speak["voice_state"], "speaking")
        self.assertGreater(org.voice_rms_smooth, 0.1)

        # Signal Bus alert nudge sets nudge_label and decays over time
        org.apply_signal({"source": "t3", "kind": "waiting_for_input", "title": "TOORUS PR"})
        self.assertTrue(org.nudge_label.startswith("alert:"))
        s0 = org.nudge_strength
        org.step(dt_s=5.0, now_mono=15.5, now_dt=dt_day)
        self.assertLess(org.nudge_strength, s0)

        # Wind-down mode shifts toward 1850K
        org.apply_signal({"source": "health", "kind": "wind_down", "title": "Bedtime"})
        f_wd = org.step(dt_s=0.5, now_mono=16.0, now_dt=dt_day)
        self.assertEqual(f_wd["kelvin"], 1850)

    def test_virtual_adapter_writes_state_json(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "lamp_state.json"
            ad = entity_lamp.VirtualLampAdapter(path=p)
            frame = entity_lamp.LampOrganism(palette="ember").step(dt_s=0.1)
            ad.push(frame)
            loaded = json.loads(p.read_text(encoding="utf-8"))
            self.assertEqual(loaded["palette"], "ember")
            self.assertEqual(len(loaded["rgb"]), 3)

    def test_lampbus_udp_5byte_encoding(self):
        pkt = entity_lamp.LampbusAdapter.encode_frame({"rgb": [128, 64, 0], "brightness": 0.425})
        self.assertEqual(len(pkt), 5)
        self.assertEqual((pkt[0], pkt[1], pkt[2]), (255, 128, 0))
        bri_10k = (pkt[3] << 8) | pkt[4]
        self.assertEqual(bri_10k, 4250)

    def test_sky_ephemeris_weather_and_signal_poke_mapping(self):
        sky = entity_lamp.compute_sky_snapshot()
        self.assertIn("sun_alt_deg", sky)
        self.assertIn("moon_alt_deg", sky)
        self.assertGreaterEqual(sky["sky_level_pct"], 0.0)
        self.assertLessEqual(sky["sky_level_pct"], 100.0)

        self.assertEqual(entity_lamp.WeatherFeed.classify_wmo(95, 90), "storm")
        self.assertEqual(entity_lamp.WeatherFeed.classify_wmo(61, 80), "rain")
        self.assertEqual(entity_lamp.WeatherFeed.classify_wmo(0, 5), "clear")

        rgb, pct = entity_lamp.compute_world_target(
            {"sun_alt_deg": 28.0}, {"condition": "clear"}, datetime.datetime(2026, 12, 30, 13, 0)
        )
        self.assertEqual(max(rgb), 255)
        self.assertGreater(pct, 30.0)

        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "t3", "kind": "waiting_for_input"}), ("warn", "agents"))
        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "t3", "kind": "run_completed"}), ("good", None))
        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "t3", "kind": "run_failed"}), ("bad", None))
        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "imsg", "kind": "dm"}), ("imsg", None))
        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "mail", "kind": "unread"}), ("mail", None))
        self.assertEqual(entity_lamp.map_signal_to_poke({"source": "calendar", "kind": "upcoming"}), ("calendar", None))


if __name__ == "__main__":
    unittest.main()
