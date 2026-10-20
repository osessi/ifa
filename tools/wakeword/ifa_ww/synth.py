"""Synthèse des clips d'entraînement et d'évaluation, en français, multi-voix.

`generate` écrit `<out>/clips/<modèle>/<kind>/<split>/NNNNNN.wav` (16 kHz,
mono, 16 bits) et `index.jsonl` (`file, text, voice, speed, pitch`).

- `kind="positive"` : `POSITIVES[modèle]` ; `"adversarial"` : `ADVERSARIAL[modèle]` ;
  `"speech"` : phrases génériques de Common Voice FR (CC0) dites par les
  **mêmes** voix, pour que le modèle n'apprenne pas « voix de synthèse = positif ».
- Variation : vitesse uniforme 0,75–1,35 (réglage du moteur) ; hauteur ±3
  demi-tons (rééchantillonnage puis étirement temporel WSOLA, sans dépendance
  GPL) ; ponctuation variée ; voix tirée uniformément parmi celles du split.
- Une voix en échec est journalisée et écartée ; la génération continue.
- Un clip trop long pour sa phrase (Piper « babille » parfois après un mot
  isolé) est refait avec une autre voix tirée au sort ; une voix qui produit
  surtout des clips trop longs est écartée.

Les voix de test (`split="test"`) ne servent jamais à l'entraînement ; les
phrases `VODUN_EVAL` ne sont jamais générées ici (évaluation seulement).
"""

from __future__ import annotations

import csv
import hashlib
import re
import json
import logging
import os
import wave
from collections import Counter
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
from typing import Literal

import numpy as np
from scipy.signal import resample_poly

from .manifest import Dataset, LicenseError, check_training_sources, load_manifest, restrictive_license
from .phrases import ADVERSARIAL, MODELS, POSITIVES, mentions_wake_word, normalize
from .tts import BACKENDS, get_backend

log = logging.getLogger(__name__)

SAMPLE_RATE = 16_000
SPEED_RANGE = (0.75, 1.35)
PITCH_RANGE = (-3.0, 3.0)
KINDS = ("positive", "adversarial", "speech")
SPLITS = ("train", "test")
# Ponctuation finale ajoutée aux négatifs (typographie française).
ENDINGS = ("", ".", " !", " ?", "…")
_HERE = Path(__file__).resolve().parent.parent
DEFAULT_VOICES = _HERE / "voices.json"
DEFAULT_MANIFEST = _HERE / "datasets.json"
_PEAK = 0.99
_SPEECH_WORDS = (2, 14)
# Durée plausible d'une phrase : 0,45 s par syllabe + 0,6 s, divisé par la vitesse.
_SECONDS_PER_SYLLABLE = 0.45
_SECONDS_SLACK = 0.6
# Une voix dont plus de la moitié des clips (et au moins 5) sont trop longs est écartée.
_MIN_OVERLONG = 5
_VOWELS = re.compile(r"[aeiouy]+")

_REQUIRED = {"id", "backend", "model", "speaker", "license", "split", "source_speaker"}
_OPTIONAL = {"in_rust_fixtures"}


@dataclass(frozen=True)
class Voice:
    id: str
    backend: Literal["piper", "kokoro", "chatterbox", "fake"]
    # Identifiant, dans `datasets.json`, du jeu qui fournit les poids.
    model: str
    speaker: int | str | None
    # Licence du jeu d'origine de la voix (égale à celle de `datasets.json`).
    license: str
    split: Literal["train", "test"]
    # Personne réelle derrière la voix : train et test doivent être disjoints
    # sur ce champ (une même locutrice peut exister dans plusieurs modèles).
    source_speaker: str = ""
    # Voix des fixtures Rust de 2a : signalée dans la fiche de modèle.
    in_rust_fixtures: bool = False


# --- Voix ------------------------------------------------------------------


def _parse_voice(entry: object) -> Voice:
    if not isinstance(entry, dict):
        raise ValueError("chaque voix doit être un objet")
    vid = entry.get("id")
    if missing := _REQUIRED - set(entry):
        raise ValueError(f"voix {vid!r} : champs manquants {sorted(missing)}")
    if extra := set(entry) - _REQUIRED - _OPTIONAL:
        raise ValueError(f"voix {vid!r} : champs inconnus {sorted(extra)}")
    if entry["backend"] not in BACKENDS:
        raise ValueError(f"voix {vid!r} : moteur inconnu {entry['backend']!r} (attendu : {BACKENDS})")
    if entry["split"] not in SPLITS:
        raise ValueError(f"voix {vid!r} : split {entry['split']!r} (attendu : {SPLITS})")
    speaker = entry["speaker"]
    if speaker is not None and not isinstance(speaker, (int, str)):
        raise ValueError(f"voix {vid!r} : `speaker` doit être un entier, une chaîne ou null")
    for key in ("id", "model", "license", "source_speaker"):
        if not isinstance(entry[key], str) or not entry[key]:
            raise ValueError(f"voix {vid!r} : `{key}` doit être une chaîne non vide")
    return Voice(
        id=entry["id"],
        backend=entry["backend"],
        model=entry["model"],
        speaker=speaker,
        license=entry["license"],
        split=entry["split"],
        source_speaker=entry["source_speaker"],
        in_rust_fixtures=bool(entry.get("in_rust_fixtures", False)),
    )


def load_voices(path: Path) -> list[Voice]:
    """Voix de `voices.json` (la section `chatterbox` n'en fait pas partie :
    ses voix sont produites par `chatterbox_voices`)."""
    doc = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(doc, dict) or doc.get("version") != 1 or not isinstance(doc.get("voices"), list):
        raise ValueError(f"{path} : attendu {{\"version\": 1, \"voices\": [...]}}")
    voices = [_parse_voice(e) for e in doc["voices"]]
    seen: set[str] = set()
    for v in voices:
        if v.id in seen:
            raise ValueError(f"{path} : voix en double {v.id}")
        seen.add(v.id)
    return voices


def check_voice_licenses(voices: list[Voice], datasets: list[Dataset]) -> None:
    """Lève `LicenseError` si une voix d'entraînement vient d'un jeu inconnu,
    réservé à l'évaluation ou dont la licence ne permet pas l'usage commercial."""
    by_id = {d.id: d for d in datasets}
    for v in voices:
        if v.split != "train" or v.backend == "fake":
            continue
        ds = by_id.get(v.model)
        if ds is None:
            raise LicenseError(f"voix {v.id} : poids {v.model} absents de datasets.json")
        if ds.use != "train":
            raise LicenseError(f"voix {v.id} : {v.model} ({ds.license}) est réservé à l'évaluation")
        check_training_sources([ds])
        if restrictive_license(v.license):
            raise LicenseError(f"voix {v.id} : licence restrictive {v.license!r} ({v.model})")


# --- Traitement du signal ---------------------------------------------------


def resample(audio: np.ndarray, rate: int, target: int = SAMPLE_RATE) -> np.ndarray:
    if rate == target:
        return audio
    ratio = Fraction(target, rate)
    return resample_poly(audio, ratio.numerator, ratio.denominator).astype(np.float32)


def time_stretch(x: np.ndarray, n_out: int, frame: int = 512, tolerance: int = 128) -> np.ndarray:
    """Étire `x` à `n_out` échantillons sans changer la hauteur (WSOLA)."""
    x = np.asarray(x, dtype=np.float32)
    if n_out == len(x):
        return x.copy()
    hop = frame // 2
    window = np.hanning(frame + 1)[:-1].astype(np.float32)
    pad = frame + tolerance
    xp = np.pad(x, (pad, pad + frame + tolerance))
    alpha = len(x) / n_out
    n_frames = n_out // hop + 2
    out = np.zeros(n_frames * hop + frame, dtype=np.float32)
    weight = np.zeros_like(out)
    prev = None
    for k in range(n_frames):
        nominal = pad + round(k * hop * alpha) - frame // 2
        if prev is None:
            pos = nominal
        else:
            target = xp[prev + hop : prev + hop + frame]
            region = xp[nominal - tolerance : nominal + tolerance + frame]
            pos = nominal - tolerance + int(np.argmax(np.correlate(region, target, mode="valid")))
        out[k * hop : k * hop + frame] += xp[pos : pos + frame] * window
        weight[k * hop : k * hop + frame] += window
        prev = pos
    out = np.where(weight > 1e-3, out / np.maximum(weight, 1e-3), 0.0)
    return out[frame // 2 : frame // 2 + n_out].astype(np.float32)


def pitch_shift(x: np.ndarray, semitones: float) -> np.ndarray:
    """Décale la hauteur de `semitones` en gardant la durée."""
    x = np.asarray(x, dtype=np.float32)
    if abs(semitones) < 1e-3:
        return x.copy()
    ratio = Fraction(2 ** (-semitones / 12)).limit_denominator(200)
    shifted = resample_poly(x, ratio.numerator, ratio.denominator)
    return time_stretch(shifted, len(x))


def trim_silence(x: np.ndarray, floor_db: float = -45.0, margin_s: float = 0.05) -> np.ndarray:
    """Retire le silence de début et de fin (fenêtres de 10 ms sous `floor_db`
    par rapport à la plus forte), en gardant une marge."""
    hop = SAMPLE_RATE // 100
    n = len(x) // hop
    if n == 0:
        return x
    rms = np.sqrt(np.mean(x[: n * hop].reshape(n, hop) ** 2, axis=1) + 1e-12)
    loud = np.flatnonzero(20 * np.log10(rms / rms.max()) > floor_db)
    margin = round(margin_s * SAMPLE_RATE)
    start = max(0, loud[0] * hop - margin)
    end = min(len(x), (loud[-1] + 1) * hop + margin)
    return x[start:end]


def _write_wav(path: Path, audio: np.ndarray) -> None:
    pcm = np.round(np.clip(audio, -1.0, 1.0) * 32767).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(SAMPLE_RATE)
        w.writeframes(pcm.tobytes())


# --- Synthèse ----------------------------------------------------------------


def _data_root() -> Path | None:
    value = os.environ.get("IFA_WW_DATA")
    return Path(value).expanduser() if value else None


def synthesize(voice: Voice, text: str, speed: float, root: Path | None = None) -> np.ndarray:
    """Dit `text` avec `voice` : float32, 16 kHz, mono, dans −1..1. Les poids
    sont lus dans `<root>/raw/<voice.model>/` (défaut : `$IFA_WW_DATA`)."""
    audio, rate = get_backend(voice.backend).synth(voice, text, speed, root or _data_root())
    audio = np.asarray(audio, dtype=np.float32)
    if audio.ndim > 1:  # canaux sur le plus petit axe
        audio = audio.mean(axis=int(np.argmin(audio.shape)))
    audio = resample(audio, rate)
    if audio.size == 0 or not np.isfinite(audio).all():
        raise RuntimeError(f"{voice.id} : son vide ou invalide pour {text!r}")
    return np.clip(audio, -1.0, 1.0)


def _find_cv_file(root: Path, names: tuple[str, ...]) -> Path:
    base = Path(root) / "raw" / "common_voice_fr"
    for name in names:
        # Profondeur bornée : ne jamais parcourir les millions de clips.
        for depth in range(5):
            if found := sorted(base.glob("/".join(["*"] * depth + [name]))):
                return found[0]
    raise FileNotFoundError(
        f"aucun {' ni '.join(names)} sous {base} : télécharger puis extraire Common Voice FR "
        "(`python -m ifa_ww fetch common_voice_fr --manual <archive>`)"
    )


def load_speech_texts(root: Path) -> list[str]:
    """Phrases de Common Voice FR (CC0) d'une longueur raisonnable."""
    tsv = _find_cv_file(root, ("validated_sentences.tsv", "validated.tsv"))
    with open(tsv, encoding="utf-8", newline="") as f:
        sentences = {row["sentence"].strip() for row in csv.DictReader(f, delimiter="\t", quoting=csv.QUOTE_NONE)}
    return sorted(s for s in sentences if s)


def _speech_pool(texts: list[str]) -> list[str]:
    lo, hi = _SPEECH_WORDS
    pool = sorted({t for t in texts if lo <= len(t.split()) <= hi and not mentions_wake_word(t)})
    if not pool:
        raise ValueError("aucune phrase générique utilisable (toutes vides, trop longues ou avec « Fa »)")
    return pool


def _phrases(kind: str, model: str, texts: list[str] | None, root: Path) -> list[str]:
    if kind == "positive":
        return POSITIVES[model]
    if kind == "adversarial":
        return ADVERSARIAL[model]
    return _speech_pool(texts if texts is not None else load_speech_texts(root))


def max_seconds(text: str, speed: float) -> float:
    """Durée au-delà de laquelle un clip est jugé raté (bafouillage du moteur)."""
    syllables = max(1, len(_VOWELS.findall(normalize(text))))
    return (_SECONDS_PER_SYLLABLE * syllables + _SECONDS_SLACK) / speed


def _with_ending(text: str, ending: str) -> str:
    return text.rstrip(" .!?…") + ending if ending else text


def generate(
    kind: Literal["positive", "adversarial", "speech"],
    model: str,
    n: int,
    split: str,
    out: Path,
    seed: int,
    *,
    voices_path: Path = DEFAULT_VOICES,
    manifest_path: Path = DEFAULT_MANIFEST,
    texts: list[str] | None = None,
    root: Path | None = None,
) -> Path:
    """Écrit `n` clips dans `<out>/clips/<model>/<kind>/<split>/` et rend ce
    dossier. `root` (poids des voix, textes Common Voice) vaut `out` par défaut.
    Une génération précédente dans le même dossier est remplacée."""
    if kind not in KINDS:
        raise ValueError(f"kind {kind!r} (attendu : {KINDS})")
    if model not in MODELS:
        raise ValueError(f"modèle {model!r} (attendu : {MODELS})")
    if split not in SPLITS:
        raise ValueError(f"split {split!r} (attendu : {SPLITS})")
    root = Path(root or out)
    voices = [v for v in load_voices(voices_path) if v.split == split]
    if split == "train" and any(v.backend != "fake" for v in voices):
        check_voice_licenses(voices, load_manifest(manifest_path))
    phrases = _phrases(kind, model, texts, root)

    dest = Path(out) / "clips" / model / kind / split
    dest.mkdir(parents=True, exist_ok=True)
    for old in [*dest.glob("*.wav"), dest / "index.jsonl"]:
        old.unlink(missing_ok=True)

    rng = np.random.default_rng(seed)
    alive = list(voices)
    attempts: Counter[str] = Counter()
    overlong: Counter[str] = Counter()
    rows = []
    for i in range(n):
        text = phrases[rng.integers(len(phrases))]
        if kind != "positive":
            text = _with_ending(text, ENDINGS[rng.integers(len(ENDINGS))])
        speed = round(float(rng.uniform(*SPEED_RANGE)), 4)
        pitch = round(float(rng.uniform(*PITCH_RANGE)), 3)
        limit = round(max_seconds(text, speed) * SAMPLE_RATE)
        audio = None
        while audio is None:
            if not alive:
                raise RuntimeError(f"aucune voix utilisable pour le split {split} ({len(voices)} voix essayées)")
            voice = alive[rng.integers(len(alive))]
            try:
                audio = trim_silence(pitch_shift(synthesize(voice, text, speed, root), pitch))
            except Exception as e:  # une voix en échec ne bloque pas la génération
                log.warning("voix %s écartée : %s", voice.id, e)
                alive.remove(voice)
                continue
            attempts[voice.id] += 1
            if len(audio) > limit:
                overlong[voice.id] += 1
                log.info("clip %d trop long avec %s (%.2f s pour %r), refait", i, voice.id, len(audio) / SAMPLE_RATE, text)
                if overlong[voice.id] >= _MIN_OVERLONG and overlong[voice.id] > attempts[voice.id] / 2:
                    log.warning("voix %s écartée : %d clips sur %d trop longs", voice.id, overlong[voice.id], attempts[voice.id])
                    alive.remove(voice)
                audio = None
        if (peak := float(np.abs(audio).max())) > _PEAK:
            audio = audio * (_PEAK / peak)
        name = f"{i:06d}.wav"
        _write_wav(dest / name, audio)
        rows.append({"file": name, "text": text, "voice": voice.id, "speed": speed, "pitch": pitch})

    tmp = dest / "index.jsonl.tmp"
    tmp.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows), encoding="utf-8")
    tmp.replace(dest / "index.jsonl")
    return dest


# --- Chatterbox (facultatif) -------------------------------------------------


def chatterbox_voices(
    root: Path, n_train: int, n_test: int, seed: int, model: str = "chatterbox_mtl", license: str | None = None
) -> list[Voice]:
    """Voix Chatterbox clonées depuis Common Voice FR (CC0) : un clip de
    référence par locuteur, locuteurs train et test disjoints. Les
    identifiants Common Voice sont hachés (aucun n'est recopié)."""
    tsv = _find_cv_file(root, ("validated.tsv",))
    raw = Path(root) / "raw" / "common_voice_fr"
    clips: dict[str, str] = {}
    with open(tsv, encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f, delimiter="\t", quoting=csv.QUOTE_NONE):
            client, path = row.get("client_id", ""), row.get("path", "")
            if client and path and (client not in clips or path < clips[client]):
                clips[client] = path
    ranked = sorted(clips, key=lambda c: hashlib.sha256(f"{seed}:{c}".encode()).hexdigest())
    if len(ranked) < n_train + n_test:
        raise ValueError(f"Common Voice : {len(ranked)} locuteurs, {n_train + n_test} demandés")
    lic = license or "MIT (Chatterbox) ; voix de référence Common Voice FR CC0-1.0"
    voices = []
    for rank, client in enumerate(ranked[: n_test + n_train]):
        digest = hashlib.sha256(f"ifa-ww:{client}".encode()).hexdigest()[:12]
        reference = (tsv.parent / "clips" / clips[client]).relative_to(raw).as_posix()
        voices.append(
            Voice(
                id=f"chatterbox-cv-{digest}",
                backend="chatterbox",
                model=model,
                speaker=reference,
                license=lic,
                split="test" if rank < n_test else "train",
                source_speaker=f"cv:{digest}",
            )
        )
    return voices


def write_voices(path: Path, voices: list[Voice]) -> None:
    doc = {"version": 1, "voices": [{k: v for k, v in voice.__dict__.items()} for voice in voices]}
    Path(path).write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
