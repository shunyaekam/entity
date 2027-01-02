#!/usr/bin/env python3
"""Strict unit tests proving <scene> tags / raw JSON can NEVER leak into spoken TTS."""

import importlib.machinery
import importlib.util
from pathlib import Path

COS_PATH = Path(__file__).resolve().parent.parent / "scripts" / "entity-cos"
loader = importlib.machinery.SourceFileLoader("entity_cos_mod", str(COS_PATH))
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
loader.exec_module(mod)


def test_valid_scene_stripped_before_tts() -> None:
    raw = '<scene>{"title":"Wave Cancel","beats":[{"ops":[{"op":"axes"}]}]}</scene>Here is how phase cancellation works.'
    text, scene = mod.extract_and_strip_scene(raw)
    assert scene is not None and scene["title"] == "Wave Cancel"
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "Here is how phase cancellation works."
    assert "<scene" not in cleaned and "{" not in cleaned


def test_streaming_unclosed_scene_never_leaks() -> None:
    streaming = '<scene>{"title":"Fourier","beats":[{"ops":[{"op":"curve","fn":"sin"'
    text, scene = mod.extract_and_strip_scene(streaming)
    assert scene is None
    assert mod.clean_for_speech(streaming) == ""
    sents, cur = mod.extract_complete_sentences(streaming, 0)
    assert sents == [] and cur == 0


def test_malformed_json_still_stripped_cleanly() -> None:
    raw = '<scene>{not valid json: [1,2,}</scene>Everything else on the board is done.'
    text, scene = mod.extract_and_strip_scene(raw)
    assert scene is None
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "Everything else on the board is done."
    assert "json" not in cleaned.lower() and "{" not in cleaned


def test_partial_tag_tail_stripped() -> None:
    raw = "First sentence is done. <sce"
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "First sentence is done."


def test_fenced_json_inside_scene() -> None:
    raw = '<scene>\n```json\n{"title":"Fields","beats":[{"ops":[{"op":"field","kind":"vortex"}]}]}\n```\n</scene>Watch the curl field.'
    text, scene = mod.extract_and_strip_scene(raw)
    assert scene is not None and scene["title"] == "Fields"
    assert mod.clean_for_speech(raw) == "Watch the curl field."


def test_procedural_escaped_js_draw_scene_level() -> None:
    js_body = (
        'V.field("grid", {color: "cyan", alpha: 0.3});\n'
        'const pts = [];\n'
        'for (let i = 0; i <= 40; i++) {\n'
        '  const u = i / 40;\n'
        '  pts.push([0.1 + u * 0.8, 0.5 + 0.2 * Math.sin(u * 6.28 - t * 2)]);\n'
        '}\n'
        'V.path(pts, {color: "gold", p: p, beads: 3});\n'
        'V.label(0.5, 0.14, beat > 0 ? "Converged" : "Scanning", {color: "sage"});'
    )
    import json
    payload = json.dumps({
        "title": "PROCEDURAL WAVE",
        "mode": "code",
        "beats": ["SCAN", "CONVERGE"],
        "draw": js_body,
    })
    raw = f"<scene>{payload}</scene>Watch how the wave locks onto the resonant frequency."
    text, scene = mod.extract_and_strip_scene(raw)
    assert scene is not None
    assert scene["mode"] == "code"
    assert 'for (let i = 0; i <= 40; i++)' in scene["draw"]
    assert 'beat > 0 ? "Converged" : "Scanning"' in scene["draw"]
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "Watch how the wave locks onto the resonant frequency."
    assert "V.path" not in cleaned and "Math.sin" not in cleaned and "<scene" not in cleaned


def test_procedural_per_beat_escaped_js_and_streaming() -> None:
    import json
    payload = json.dumps({
        "title": "ADMISSIONS FUNNEL",
        "beats": [
            {
                "title": "POOL",
                "draw": 'V.swarm("pool", 60, (pt, i, t) => { pt.x = (pt.seed + t * 0.1) % 1; pt.y = pt.seed2; }, {color: "cyan", trail: 6});',
            },
            {
                "title": "ADMIT",
                "draw": 'V.meter(0.5, 0.5, 0.5, 14, 100, {label: "Admit Rate", unit: "%", color: "sage"});',
            },
        ],
    })
    raw = f"<scene>{payload}</scene>First the applicant pool enters the funnel. Then only fourteen percent clear the bar."
    text, scene = mod.extract_and_strip_scene(raw)
    assert scene is not None and len(scene["beats"]) == 2
    assert 'V.swarm("pool"' in scene["beats"][0]["draw"]
    assert 'V.meter(0.5' in scene["beats"][1]["draw"]
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "First the applicant pool enters the funnel. Then only fourteen percent clear the bar."

    # Streaming mid-JS draw string (contains < and > comparisons) must NEVER leak
    streaming = f"<scene>{payload[:95]}"
    s_text, s_scene = mod.extract_and_strip_scene(streaming)
    assert s_scene is None
    assert mod.clean_for_speech(streaming) == ""
    sents, cur = mod.extract_complete_sentences(streaming, 0)
    assert sents == [] and cur == 0


def test_artifact_mode_scene_strip_and_pin_preserve() -> None:
    import json
    import tempfile

    payload = json.dumps({
        "title": "ZAHA BLADE 3D",
        "mode": "artifact",
        "path": "/Users/shunyaekam/Documents/zipper-cad/zipper_viewer_3d.html",
    })
    raw = f"<scene>{payload}</scene>Pulling up the interactive three D Zaha Blade zipper viewer now."
    _, scene = mod.extract_and_strip_scene(raw)
    assert scene is not None
    assert scene["mode"] == "artifact"
    assert scene["path"].endswith("zipper_viewer_3d.html")
    cleaned = mod.clean_for_speech(raw)
    assert cleaned == "Pulling up the interactive three D Zaha Blade zipper viewer now."
    assert "<scene" not in cleaned and "zipper_viewer_3d" not in cleaned

    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "canvas_scene.json"
        assert mod.write_canvas_scene_atomic(scene, path=p)
        assert p.exists()
        # Follow-up spoken turn without <scene> must keep artifact mounted
        mod.clear_canvas_scene(path=p)
        assert p.exists()
        # Explicit clear unmounts it
        assert mod.write_canvas_scene_atomic({"mode": "clear"}, path=p)
        assert not p.exists()


if __name__ == "__main__":
    test_valid_scene_stripped_before_tts()
    test_streaming_unclosed_scene_never_leaks()
    test_malformed_json_still_stripped_cleanly()
    test_partial_tag_tail_stripped()
    test_fenced_json_inside_scene()
    test_procedural_escaped_js_draw_scene_level()
    test_procedural_per_beat_escaped_js_and_streaming()
    test_artifact_mode_scene_strip_and_pin_preserve()
    print("ALL <scene> STRIPPING UNIT TESTS PASSED (8/8).")
