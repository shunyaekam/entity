"""Model files: where they live and how to fetch them.

Everything is kept in user caches, never in the repo:
  ~/.cache/entity-face/          Silero VAD + Kokoro ONNX (about 120 MB)
  ~/.cache/huggingface/hub/      Parakeet TDT 0.6B v3, MLX (about 1.25 GB)
"""
import hashlib
import os
import sys
import urllib.request
from pathlib import Path

CACHE = Path(os.environ.get("ENTITY_FACE_CACHE", Path.home() / ".cache" / "entity-face"))

_KOKORO = "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/"
FILES = {
    # name: (url, sha256 or None)
    "silero_vad.onnx": (
        "https://github.com/snakers4/silero-vad/raw/v6.2/src/silero_vad/data/silero_vad.onnx",
        None,
    ),
    "kokoro-v1.0.int8.onnx": (_KOKORO + "kokoro-v1.0.int8.onnx", None),
    "voices-v1.0.bin": (_KOKORO + "voices-v1.0.bin", None),
}

STT_MODEL = os.environ.get("ENTITY_FACE_STT", "mlx-community/parakeet-tdt-0.6b-v3")


def path(name: str) -> Path:
    p = CACHE / name
    if not p.exists():
        fetch(name)
    return p


def fetch(name: str) -> None:
    url, sha = FILES[name]
    CACHE.mkdir(parents=True, exist_ok=True)
    dst = CACHE / name
    tmp = dst.with_suffix(dst.suffix + ".part")
    print(f"face: downloading {name} ...", file=sys.stderr)
    urllib.request.urlretrieve(url, tmp)
    if sha:
        got = hashlib.sha256(tmp.read_bytes()).hexdigest()
        if got != sha:
            tmp.unlink()
            raise RuntimeError(f"{name}: sha256 {got} != {sha}")
    tmp.rename(dst)


def fetch_all() -> None:
    for name in FILES:
        path(name)
    from huggingface_hub import snapshot_download

    snapshot_download(STT_MODEL, allow_patterns=["config.json", "model.safetensors"])
    print(f"face: models ready in {CACHE} and the HF cache", file=sys.stderr)


if __name__ == "__main__":
    fetch_all()
