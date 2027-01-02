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


if __name__ == "__main__":
    test_valid_scene_stripped_before_tts()
    test_streaming_unclosed_scene_never_leaks()
    test_malformed_json_still_stripped_cleanly()
    test_partial_tag_tail_stripped()
    test_fenced_json_inside_scene()
    print("ALL <scene> STRIPPING UNIT TESTS PASSED (5/5).")
