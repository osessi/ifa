"""Chatterbox multilingue (Resemble AI, MIT), facultatif et désactivé par défaut.

Clone une voix de Common Voice FR (CC0) : `voice.speaker` liste, séparés par
`|`, 2 ou 3 clips de référence du même locuteur (≥ 6 s au total), relatifs à
`<root>/raw/common_voice_fr/` ; ils sont mis bout à bout dans
`<root>/cache/chatterbox_refs/`. Exige l'extra `chatterbox` (torch 2.6,
numpy<2), dans un environnement à part : `uv run --no-dev --extra chatterbox …`.

Par clip : `torch.manual_seed(seed)` et des réglages tirés de `seed`
(`exaggeration`, `cfg_weight`, `temperature`). Pas de réglage de vitesse :
elle est appliquée par étirement temporel.
"""

from __future__ import annotations

import hashlib
from functools import lru_cache
from pathlib import Path

import numpy as np

from . import model_dir

REFERENCE_DATASET = "common_voice_fr"
REFERENCE_RATE = 24_000
_GAP_S = 0.15


def params(seed: int | None) -> dict[str, float]:
    """Réglages de génération propres à un clip, tirés de `seed`."""
    rng = np.random.default_rng(seed)
    return {
        "exaggeration": round(float(rng.uniform(0.3, 0.8)), 3),
        "cfg_weight": round(float(rng.uniform(0.3, 0.7)), 3),
        "temperature": round(float(rng.uniform(0.6, 1.0)), 3),
    }


@lru_cache(maxsize=1)
def _load(directory: str):
    import torch
    from chatterbox.mtl_tts import ChatterboxMultilingualTTS

    device = "cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu"
    return ChatterboxMultilingualTTS.from_local(directory, device)


def _reference(root: Path | None, speaker: str) -> Path:
    """Clips de référence mis bout à bout (fichier en cache)."""
    import librosa
    import soundfile

    clips = speaker.split("|")
    cache = Path(root) / "cache" / "chatterbox_refs"
    out = cache / (hashlib.sha256(speaker.encode()).hexdigest()[:16] + ".wav")
    if not out.exists():
        base = model_dir(root, REFERENCE_DATASET)
        gap = np.zeros(round(_GAP_S * REFERENCE_RATE), dtype=np.float32)
        parts = []
        for clip in clips:
            audio, _ = librosa.load(str(base / clip), sr=REFERENCE_RATE)
            parts += [audio.astype(np.float32), gap]
        cache.mkdir(parents=True, exist_ok=True)
        tmp = out.with_suffix(".tmp.wav")
        soundfile.write(str(tmp), np.concatenate(parts[:-1]), REFERENCE_RATE)
        tmp.replace(out)
    return out


def synth(voice, text: str, speed: float, root: Path | None, seed: int | None = None) -> tuple[np.ndarray, int]:
    import torch

    from ..synth import time_stretch

    model = _load(str(model_dir(root, voice.model)))
    if seed is not None:
        torch.manual_seed(seed)
    wav = model.generate(
        text, language_id="fr", audio_prompt_path=str(_reference(root, str(voice.speaker))), **params(seed)
    )
    audio = wav.squeeze(0).detach().cpu().numpy().astype(np.float32)
    return time_stretch(audio, round(len(audio) / speed)), model.sr
