"""Synthèse des clips d'entraînement et d'évaluation, en français, multi-voix.

`generate` écrit `<out>/clips/<modèle>/<kind>/<split>/<source>/NNNNNN.wav`
(16 kHz, mono, 16 bits) et `index.jsonl` (`file, text, voice, speed, pitch`).
Une source (`tts` : Piper et Kokoro ; `chatterbox`…) a son propre dossier : en
regénérer une n'efface pas les autres ; `load_clip_index` les réunit avec un
poids explicite par source.

- `kind="positive"` : `POSITIVES[modèle]` ; `"adversarial"` : `ADVERSARIAL[modèle]` ;
  `"speech"` : phrases génériques de Common Voice FR (CC0) dites par les
  **mêmes** voix, pour que le modèle n'apprenne pas « voix de synthèse = positif ».
- Variation : vitesse uniforme 0,75–1,35 (réglage du moteur) ; hauteur ±3
  demi-tons (rééchantillonnage puis étirement temporel WSOLA, sans dépendance
  GPL) ; ponctuation variée ; voix tirée uniformément parmi celles du split.
- Une voix en échec est journalisée et écartée ; la génération continue.
- Positifs `extract=True` : la cible est dite dans une phrase porteuse
  (`CARRIERS`, « Alors, Ifa, écoute. ») puis découpée, d'après les bornes des
  mots quand le moteur les donne (alignements Piper), sinon d'après les pauses
  qui l'entourent ; un découpage invraisemblable est refusé. Piper « babille »
  sur un mot isolé. Un moteur propre sur un mot isolé et sans vraies pauses
  aux virgules (Kokoro, `CLEAN_ISOLATED`) dit la cible seule.
- Un clip trop long pour sa phrase est refait avec une autre voix tirée au
  sort ; une voix qui produit surtout des clips ratés est écartée.

Les voix de test (`split="test"`) ne servent jamais à l'entraînement ; les
phrases `VODUN_EVAL` ne sont jamais générées ici (évaluation seulement).
"""

from __future__ import annotations

import csv
import hashlib
import html
import json
import re
import logging
import os
import wave
import zlib
from collections import Counter
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
from typing import Literal

import numpy as np
from scipy.signal import resample_poly

from .manifest import Dataset, LicenseError, check_training_sources, load_manifest, restrictive_license
from .phrases import ADVERSARIAL, CARRIERS, MODELS, POSITIVES, carrier_targets, mentions_wake_word, normalize
from .tts import BACKENDS, get_backend
from .tts.piper import word_spans

__all__ = ["CARRIERS", "word_spans"]  # réexportés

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
# Positifs découpés : 0,25 s par syllabe + 0,3 s (+ 0,3 s par pause interne).
_EXTRACT_PER_SYLLABLE = 0.25
_EXTRACT_SLACK = 0.3
_EXTRACT_PER_PAUSE = 0.3
_EXTRACT_MIN_PER_SYLLABLE = 0.08
DEFAULT_SOURCE = "tts"
# Une voix dont plus de la moitié des clips (et au moins 5) sont ratés est écartée.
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


def _to_16k(voice: Voice, text: str, audio: np.ndarray, rate: int) -> np.ndarray:
    audio = np.asarray(audio, dtype=np.float32)
    if audio.ndim > 1:  # canaux sur le plus petit axe
        audio = audio.mean(axis=int(np.argmin(audio.shape)))
    audio = resample(audio, rate)
    if audio.size == 0 or not np.isfinite(audio).all():
        raise RuntimeError(f"{voice.id} : son vide ou invalide pour {text!r}")
    return np.clip(audio, -1.0, 1.0)


def synthesize(voice: Voice, text: str, speed: float, root: Path | None = None, seed: int | None = None) -> np.ndarray:
    """Dit `text` avec `voice` : float32, 16 kHz, mono, dans −1..1. Les poids
    sont lus dans `<root>/raw/<voice.model>/` (défaut : `$IFA_WW_DATA`) ;
    `seed` règle l'aléa propre au clip quand le moteur en a (Chatterbox)."""
    audio, rate = get_backend(voice.backend).synth(voice, text, speed, root or _data_root(), seed)
    return _to_16k(voice, text, audio, rate)


def _synthesize_words(voice: Voice, text: str, speed: float, root: Path | None, seed: int | None):
    """Comme `synthesize`, plus les bornes des mots (16 kHz) si le moteur les donne."""
    backend = get_backend(voice.backend)
    if not hasattr(backend, "synth_words"):
        return synthesize(voice, text, speed, root, seed), None
    audio, rate, spans = backend.synth_words(voice, text, speed, root or _data_root(), seed)
    audio = _to_16k(voice, text, audio, rate)
    if spans is not None:
        spans = [(round(a * SAMPLE_RATE / rate), round(b * SAMPLE_RATE / rate)) for a, b in spans]
    return audio, spans


# --- Découpage de la cible dans une phrase porteuse ----------------------------


def _syllables(text: str) -> int:
    return len(_VOWELS.findall(normalize(text)))


def extracted_max_seconds(target: str, speed: float) -> float:
    """Durée maximale vraisemblable d'une cible découpée."""
    pauses = target.count(",")
    return (_EXTRACT_PER_SYLLABLE * max(1, _syllables(target)) + _EXTRACT_SLACK + _EXTRACT_PER_PAUSE * pauses) / speed


def _gaps(audio: np.ndarray, hop: int, min_frames: int = 4) -> tuple[list[tuple[int, int]], int, int]:
    """Pauses (début, fin, en trames) à l'intérieur de la parole, et bornes de la parole."""
    n = len(audio) // hop
    rms = np.sqrt(np.mean(audio[: n * hop].reshape(n, hop) ** 2, axis=1) + 1e-12)
    db = 20 * np.log10(rms / rms.max())
    speech = db > -30.0
    idx = np.flatnonzero(speech)
    if idx.size == 0:
        return [], 0, 0
    first, last = int(idx[0]), int(idx[-1]) + 1
    gaps, start = [], None
    for i in range(first, last):
        if not speech[i] and start is None:
            start = i
        elif speech[i] and start is not None:
            if i - start >= min_frames:
                gaps.append((start, i))
            start = None
    return gaps, first, last


def extract_target(
    audio: np.ndarray,
    template: str,
    target: str,
    speed: float,
    spans: list[tuple[int, int]] | None = None,
) -> np.ndarray | None:
    """Découpe `target` dans `audio` (la phrase `template.format(target)`, 16 kHz).

    Avec `spans` (bornes de chaque mot) cohérents avec le texte, découpe aux
    bornes des mots de la cible ; sinon cherche les pauses qui l'entourent, au
    plus près des positions attendues (proportion des syllabes). Rend `None`
    si le découpage n'est pas vraisemblable."""
    prefix, suffix = template.split("{}")
    lead, tail = round(0.03 * SAMPLE_RATE), round(0.1 * SAMPLE_RATE)
    words = (prefix + target + suffix).split()
    if spans is not None and len(spans) == len(words):
        i0 = len(prefix.split())
        i1 = i0 + len(target.split())
        cut = audio[max(0, spans[i0][0] - lead) : spans[i1 - 1][1] + tail]
    else:
        hop = SAMPLE_RATE // 100
        gaps, first, last = _gaps(audio, hop)
        if len(gaps) < 2:
            return None
        s_pre, s_tgt, s_suf = (max(1, _syllables(t)) for t in (prefix, target, suffix))
        total = s_pre + s_tgt + s_suf
        span = last - first
        expect_start = first + span * s_pre / total
        expect_end = first + span * (s_pre + s_tgt) / total
        tolerance = max(30, 0.2 * span)  # trames de 10 ms

        def nearest(candidates, expected):
            best = min(candidates, key=lambda g: abs((g[0] + g[1]) / 2 - expected), default=None)
            if best is None or abs((best[0] + best[1]) / 2 - expected) > tolerance:
                return None
            return best

        g0 = nearest(gaps, expect_start)
        g1 = nearest([g for g in gaps if g[0] >= (g0[1] if g0 else last)], expect_end) if g0 else None
        if g0 is None or g1 is None:
            return None
        cut = audio[max(0, g0[1] * hop - lead) : g1[0] * hop + min(tail, (g1[1] - g1[0]) * hop)]
    voiced = trim_silence(cut)
    seconds = len(voiced) / SAMPLE_RATE
    if seconds < _EXTRACT_MIN_PER_SYLLABLE * max(1, _syllables(target)) / speed:
        return None
    if seconds > extracted_max_seconds(target, speed):
        return None
    return cut


# --- Textes ------------------------------------------------------------------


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


def _read_tsv(path: Path) -> list[dict[str, str]]:
    with open(path, encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f, delimiter="\t", quoting=csv.QUOTE_NONE))


def load_speech_texts(root: Path) -> list[str]:
    """Phrases de Common Voice FR (CC0) d'une longueur raisonnable."""
    tsv = _find_cv_file(root, ("validated_sentences.tsv", "validated.tsv"))
    return sorted({row["sentence"].strip() for row in _read_tsv(tsv)} - {""})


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
    return (_SECONDS_PER_SYLLABLE * max(1, _syllables(text)) + _SECONDS_SLACK) / speed


def _with_ending(text: str, ending: str) -> str:
    return text.rstrip(" .!?…") + ending if ending else text


# --- Génération ----------------------------------------------------------------


def _clear(dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    for old in [*dest.glob("*.wav"), dest / "index.jsonl"]:
        old.unlink(missing_ok=True)


def _write_index(dest: Path, rows: list[dict]) -> None:
    tmp = dest / "index.jsonl.tmp"
    tmp.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows), encoding="utf-8")
    tmp.replace(dest / "index.jsonl")


def _render(
    dest: Path,
    voices: list[Voice],
    model: str,
    phrases: list[str],
    n: int,
    rng: np.random.Generator,
    root: Path,
    *,
    vary_ending: bool,
    extract: bool,
) -> list[dict]:
    """Écrit `n` clips dans `dest` ; rend les lignes de l'index."""
    alive = list(voices)
    attempts: Counter[str] = Counter()
    failed: Counter[str] = Counter()
    targets = carrier_targets(model)
    rows = []
    for i in range(n):
        if extract:
            text = targets[rng.integers(len(targets))]
            template = CARRIERS[model][rng.integers(len(CARRIERS[model]))]
            said = template.format(text)
        else:
            text = phrases[rng.integers(len(phrases))]
            if vary_ending:
                text = _with_ending(text, ENDINGS[rng.integers(len(ENDINGS))])
            said = text
        speed = round(float(rng.uniform(*SPEED_RANGE)), 4)
        pitch = round(float(rng.uniform(*PITCH_RANGE)), 3)
        limit = extracted_max_seconds(text, speed) if extract else max_seconds(text, speed)
        audio = None
        while audio is None:
            if not alive:
                raise RuntimeError(f"aucune voix utilisable ({len(voices)} voix essayées)")
            voice = alive[rng.integers(len(alive))]
            clip_seed = int(rng.integers(2**31))
            try:
                if extract and getattr(get_backend(voice.backend), "CLEAN_ISOLATED", False):
                    cut = synthesize(voice, text, speed, root, clip_seed)  # propre sur un mot isolé
                elif extract:
                    full, spans = _synthesize_words(voice, said, speed, root, clip_seed)
                    cut = extract_target(full, template, text, speed, spans)
                else:
                    cut = synthesize(voice, said, speed, root, clip_seed)
            except Exception as e:  # une voix en échec ne bloque pas la génération
                log.warning("voix %s écartée : %s", voice.id, e)
                alive.remove(voice)
                continue
            attempts[voice.id] += 1
            if cut is not None:
                audio = trim_silence(pitch_shift(cut, pitch))
                if len(audio) > round(limit * SAMPLE_RATE):
                    audio = None
            if audio is None:
                failed[voice.id] += 1
                log.info("clip %d raté avec %s (%r) : découpage invraisemblable ou trop long, refait", i, voice.id, said)
                if failed[voice.id] >= _MIN_OVERLONG and failed[voice.id] > attempts[voice.id] / 2:
                    log.warning("voix %s écartée : %d clips ratés sur %d", voice.id, failed[voice.id], attempts[voice.id])
                    alive.remove(voice)
        if (peak := float(np.abs(audio).max())) > _PEAK:
            audio = audio * (_PEAK / peak)
        name = f"{i:06d}.wav"
        _write_wav(dest / name, audio)
        rows.append({"file": name, "text": text, "voice": voice.id, "speed": speed, "pitch": pitch})
    return rows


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
    source: str = DEFAULT_SOURCE,
    extract: bool = False,
) -> Path:
    """Écrit `n` clips dans `<out>/clips/<model>/<kind>/<split>/<source>/` et
    rend ce dossier. `root` (poids des voix, textes Common Voice) vaut `out`
    par défaut. Seul le dossier de `source` est remplacé. `extract=True`
    (positifs seulement) : cible découpée dans une phrase porteuse."""
    if kind not in KINDS:
        raise ValueError(f"kind {kind!r} (attendu : {KINDS})")
    if model not in MODELS:
        raise ValueError(f"modèle {model!r} (attendu : {MODELS})")
    if split not in SPLITS:
        raise ValueError(f"split {split!r} (attendu : {SPLITS})")
    if extract and kind != "positive":
        raise ValueError("extract=True ne vaut que pour les positifs")
    if not re.fullmatch(r"[a-z0-9_]+", source):
        raise ValueError(f"nom de source invalide : {source!r}")
    root = Path(root or out)
    voices = [v for v in load_voices(voices_path) if v.split == split]
    if split == "train" and any(v.backend != "fake" for v in voices):
        check_voice_licenses(voices, load_manifest(manifest_path))
    phrases = [] if extract else _phrases(kind, model, texts, root)

    dest = Path(out) / "clips" / model / kind / split / source
    _clear(dest)
    rng = np.random.default_rng(seed)
    try:
        rows = _render(dest, voices, model, phrases, n, rng, root, vary_ending=kind != "positive", extract=extract)
    except RuntimeError as e:
        raise RuntimeError(f"split {split} : {e}") from e
    _write_index(dest, rows)
    return dest


def load_clip_index(out: Path, model: str, kind: str, split: str, weights: dict[str, float]) -> list[dict]:
    """Réunit les clips de toutes les sources de `<out>/clips/<model>/<kind>/<split>/`.

    `weights` donne le poids total de chaque source (obligatoire pour toute
    source présente ; 0 l'exclut). Chaque ligne reçoit `source`, `path`
    (relatif au dossier du split) et `weight` (poids de la source réparti
    également entre ses clips)."""
    base = Path(out) / "clips" / model / kind / split
    sources = sorted(d.name for d in base.iterdir() if (d / "index.jsonl").is_file()) if base.is_dir() else []
    if missing := [s for s in sources if s not in weights]:
        raise ValueError(f"poids manquant pour la source {', '.join(missing)} ({base})")
    rows: list[dict] = []
    for source in sources:
        if weights[source] <= 0:
            continue
        lines = (base / source / "index.jsonl").read_text(encoding="utf-8").splitlines()
        for line in lines:
            row = json.loads(line)
            row.update(source=source, path=f"{source}/{row['file']}", weight=weights[source] / len(lines))
            rows.append(row)
    return rows


# --- Feuille d'écoute ------------------------------------------------------------


def listening_sheet(
    out: Path,
    n_per_voice: int = 3,
    seed: int = 0,
    *,
    voices_path: Path = DEFAULT_VOICES,
    voice_ids: list[str] | None = None,
    models: tuple[str, ...] = MODELS,
    root: Path | None = None,
) -> Path:
    """Positifs découpés, `n_per_voice` par voix et par modèle, à écouter :
    `<out>/listen/<modèle>/<voix>/NN.wav`, `index.jsonl` et `index.html`."""
    sheet = Path(out) / "listen"
    voices = [v for v in load_voices(voices_path) if voice_ids is None or v.id in voice_ids]
    rows: list[dict] = []
    dropped: list[tuple[str, str, str]] = []
    for model in models:
        for voice in voices:
            dest = sheet / model / voice.id
            _clear(dest)
            rng = np.random.default_rng([seed, zlib.crc32(voice.id.encode())])
            try:
                clips = _render(dest, [voice], model, [], n_per_voice, rng, Path(root or out), vary_ending=False, extract=True)
            except RuntimeError as e:
                dropped.append((model, voice.id, str(e)))
                continue
            for c in clips:
                rows.append({**c, "file": f"{model}/{voice.id}/{c['file']}", "model": model, "split": voice.split})
    _write_index(sheet, rows)
    body = "".join(
        f"<tr><td>{html.escape(r['model'])}</td><td>{html.escape(r['voice'])}</td><td>{r['split']}</td>"
        f"<td>{html.escape(r['text'])}</td><td>{r['speed']}</td><td>{r['pitch']}</td>"
        f'<td><audio controls preload="none" src="{html.escape(r["file"])}"></audio></td></tr>\n'
        for r in rows
    )
    missing = "".join(f"<li>{html.escape(m)} / {html.escape(v)} : {html.escape(e)}</li>\n" for m, v, e in dropped)
    (sheet / "index.html").write_text(
        "<!doctype html>\n<meta charset=\"utf-8\">\n<title>Écoute des positifs</title>\n"
        "<h1>Positifs découpés : prononciation /i.fa/, /e.fa/, /fa.stɔp/ ?</h1>\n"
        "<table border=\"1\" cellpadding=\"4\">\n<tr><th>modèle</th><th>voix</th><th>split</th><th>texte</th>"
        f"<th>vitesse</th><th>hauteur</th><th>écoute</th></tr>\n{body}</table>\n"
        + (f"<h2>Voix écartées</h2>\n<ul>\n{missing}</ul>\n" if dropped else ""),
        encoding="utf-8",
    )
    return sheet


# --- Chatterbox (facultatif) -------------------------------------------------

# Durée minimale de la référence d'un locuteur (2 ou 3 clips mis bout à bout).
MIN_REFERENCE_S = 6.0
_MAX_REFERENCE_CLIPS = 3
# Part des locuteurs Common Voice réservés au test, fixée par le hachage de
# leur identifiant (indépendante de la graine).
_TEST_BUCKETS = 5


def _is_test_speaker(client: str) -> bool:
    return int(hashlib.sha256(f"ifa-ww:split:{client}".encode()).hexdigest(), 16) % _TEST_BUCKETS == 0


def _int(value: str | None) -> int:
    try:
        return int(value or 0)
    except ValueError:
        return 0


def chatterbox_voices(
    root: Path,
    n_train: int,
    n_test: int,
    seed: int,
    model: str = "chatterbox_mtl",
    license: str | None = None,
    audit_path: Path | None = None,
) -> list[Voice]:
    """Voix Chatterbox clonées depuis Common Voice FR (CC0).

    - Référence : 2 ou 3 clips du locuteur, les mieux votés d'abord, jusqu'à
      ≥ 6 s (`clip_durations.tsv`) ; un locuteur sans assez de parole est écarté.
    - Split fixé par le hachage de l'identifiant (≈ 20 % en test), quelle que
      soit la graine ; la graine ne choisit que parmi les locuteurs de chaque côté.
    - Choix stratifié par genre et accent (tour de rôle entre strates).
    - Identifiants hachés ; `audit_path` reçoit des comptes seulement."""
    tsv = _find_cv_file(root, ("validated.tsv",))
    durations_tsv = tsv.parent / "clip_durations.tsv"
    if not durations_tsv.is_file():
        raise FileNotFoundError(f"{durations_tsv} absent : durées des clips nécessaires")
    durations = {r["clip"]: _int(r.get("duration[ms]")) / 1000 for r in _read_tsv(durations_tsv)}
    raw = Path(root) / "raw" / "common_voice_fr"

    clips: dict[str, list[tuple[int, float, str]]] = {}
    gender: dict[str, Counter[str]] = {}
    accent: dict[str, Counter[str]] = {}
    for row in _read_tsv(tsv):
        client, path = row.get("client_id", ""), row.get("path", "")
        if not client or not path:
            continue
        score = _int(row.get("up_votes")) - _int(row.get("down_votes"))
        clips.setdefault(client, []).append((-score, -durations.get(path, 0.0), path))
        gender.setdefault(client, Counter())[(row.get("gender") or "").strip() or "inconnu"] += 1
        accent.setdefault(client, Counter())[(row.get("accents") or "").strip().lower() or "inconnu"] += 1

    references: dict[str, list[str]] = {}
    for client, items in clips.items():
        chosen, total = [], 0.0
        for _, neg_duration, path in sorted(items)[:_MAX_REFERENCE_CLIPS]:
            chosen.append(path)
            total += -neg_duration
            if total >= MIN_REFERENCE_S:
                break
        if total >= MIN_REFERENCE_S:
            references[client] = chosen

    def stratum(client: str) -> tuple[str, str]:
        return gender[client].most_common(1)[0][0], accent[client].most_common(1)[0][0]

    def pick(pool: list[str], count: int, split: str) -> list[str]:
        strata: dict[tuple[str, str], list[str]] = {}
        for client in sorted(pool, key=lambda c: hashlib.sha256(f"{seed}:{c}".encode()).hexdigest()):
            strata.setdefault(stratum(client), []).append(client)
        queues = [strata[k] for k in sorted(strata)]
        chosen: list[str] = []
        while len(chosen) < count and any(queues):
            for q in queues:
                if q and len(chosen) < count:
                    chosen.append(q.pop(0))
        if len(chosen) < count:
            raise ValueError(f"Common Voice : {len(chosen)} locuteurs utilisables en {split}, {count} demandés")
        return chosen

    test = pick([c for c in references if _is_test_speaker(c)], n_test, "test")
    train = pick([c for c in references if not _is_test_speaker(c)], n_train, "train")
    lic = license or "MIT (Chatterbox) ; voix de référence Common Voice FR CC0-1.0"
    voices = []
    for split, chosen in (("test", test), ("train", train)):
        for client in chosen:
            digest = hashlib.sha256(f"ifa-ww:{client}".encode()).hexdigest()[:12]
            refs = [(tsv.parent / "clips" / p).relative_to(raw).as_posix() for p in references[client]]
            voices.append(
                Voice(
                    id=f"chatterbox-cv-{digest}",
                    backend="chatterbox",
                    model=model,
                    speaker="|".join(refs),
                    license=lic,
                    split=split,
                    source_speaker=f"cv:{digest}",
                )
            )
    if audit_path is not None:
        audit = {
            "min_reference_seconds": MIN_REFERENCE_S,
            **{
                split: {
                    "count": len(chosen),
                    "gender": dict(Counter(stratum(c)[0] for c in chosen)),
                    "accents": dict(Counter(stratum(c)[1] for c in chosen)),
                }
                for split, chosen in (("train", train), ("test", test))
            },
        }
        Path(audit_path).write_text(json.dumps(audit, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return voices


def write_voices(path: Path, voices: list[Voice]) -> None:
    doc = {"version": 1, "voices": [dict(voice.__dict__) for voice in voices]}
    Path(path).write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
