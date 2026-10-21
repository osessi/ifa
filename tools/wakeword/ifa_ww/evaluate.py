"""Évaluation d'un classifieur : fausses détections par heure, faux rejets,
règle de pause, dans les conditions du moteur.

**Conditions du moteur.** L'état mel / embedding d'openWakeWord suit tout le
flux du micro, sans remise à zéro par segment (Task 9). Ici :

- `scores_stream` : un score par morceau de 80 ms, sémantique en flux de
  `Embedder.stream` (fenêtre de 16 embeddings amorcée), 5 premiers scores du
  flux forcés à 0. Un seul appel par flux continu, jamais de remise à zéro au
  milieu.
- Fichiers longs (FA/h) : chaque fichier est scoré d'un bout à l'autre en un
  seul flux ; les fichiers courts d'un même dossier (MLS, LibriSpeech, FSD50K)
  sont mis bout à bout en flux d'au plus `max_stream_s`.
- Positifs de test (`positive_stream`) : clip précédé d'une amorce d'au moins
  2 s (≥ 31 712 échantillons, la fenêtre complète) et suivi d'une queue
  (≥ un morceau + 240 ms), tirées de la même condition ; bruit ou voix d'Ifa
  mêlés en **un seul signal continu** sur amorce + clip + queue, sans couture
  aux bords du clip. Les 5 scores forcés à 0 tombent dans l'amorce.

**Règle commune morceaux ↔ segment** (plan, « Décision : la pause » ; même
règle en Rust, Tasks 9 et 10) : positions en échantillons du flux, le morceau
`k` finit à `e_k = 1280 (k + 1)` ; pour une portée de parole `[a, b)`, les
morceaux retenus sont ceux où `a < e_k ≤ b + 240 ms` (`counted_chunks`). Clip
de test : `[a, b)` = le clip. Segment du VAD : `a` = début du segment
(pré-roll compris), `b = a + speech_end`. Position du pic dans le segment :
`peak_end = e_k − a`.

**Règle de pause** (`pause_rule`, même règle que `OwwWake` en Task 10) : pic ≥
seuil, `speech_end − peak_end ≤ 240 ms`, `peak_end − speech_start ≤ 1000 ms`,
segment non tronqué. Limites de parole : Silero VAD v6.2 (le même fichier
ONNX que l'app, SHA-256 épinglé, livré par le paquet pip `silero-vad`, MIT)
et un segmenteur identique au `Segmenter` Rust (`SegmenterCfg` : ouverture
et parole ≥ 0,5, silence < 0,35 pendant 250 ms, pré-roll 300 ms, parole
minimale 250 ms, segment maximal 15 s).

Jeux (jamais vus à l'entraînement) :
- FA/h : `fr` = VoxPopuli FR (≥ 20 h) + split `test` de MLS FR ; `en` =
  LibriSpeech test-clean ; `noise` = clips CC0 / CC BY de FSD50K `eval_audio`
  (l'entraînement n'utilise que `dev_audio`).
- FRR : positifs des voix de test (`clips/<model>/positive/test/`) dans les
  conditions `clean`, `noise_10db`, `noise_0db` (bruits FSD50K `eval`),
  `far_field` (RIR synthétiques à 3–5 m) et, pour `fa_stop`, `echo_0db` et
  `echo_-6db` (par-dessus la voix d'Ifa, Kokoro `ff_siwis`, phrases tenues à
  l'écart de l'entraînement : `augment.eval_echo`).
- `vodun_accept_rate` (`ifa`, `he_fa`) : phrases `VODUN_EVAL` dites par les
  voix de test, acceptées après la règle de pause, et sans elle.
- `real_frr` : enregistrements réels de `$IFA_WW_DATA/real/<model>/` s'il existe
  (jamais dans le dépôt).

Seuil recommandé : le plus petit seuil de la grille tel que FA/h ≤ cible sur
**chacun** des trois jeux (`fr`, `en`, `noise`).
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import logging
import math
import os
from collections.abc import Sequence
from dataclasses import asdict, dataclass, field, fields
from pathlib import Path

import numpy as np

from . import augment
from scipy.signal import fftconvolve

from .augment import FLOOR_DB, ROOM_HEIGHT_M, RT60_S, SILENT_RMS, WALL_MARGIN_M, _active_power, pink_noise
from .features import (
    CHUNK,
    FEATURES_ID,
    WINDOW,
    Embedder,
    _audio_files,
    _bounded,
    models_dir,
    pinned_models,
    window_samples,
)
from .fetch import ChecksumError, sha256_file
from .filters import allowed_clips
from .manifest import load_manifest
from .phrases import VODUN_EVAL
from .synth import MODELS, SAMPLE_RATE, SPEED_RANGE, load_voices, synthesize, trim_silence

__all__ = [
    "ChecksumError",
    "EvalCfg",
    "SegmenterCfg",
    "SileroVad",
    "counted_chunks",
    "evaluate",
    "false_accepts_per_hour",
    "false_reject_rate",
    "load_eval_cfg",
    "pause_rule",
    "positive_stream",
    "scores_stream",
    "segment_stream",
]

log = logging.getLogger(__name__)

_HERE = Path(__file__).resolve().parent.parent
DEFAULT_MANIFEST = _HERE / "datasets.json"
DEFAULT_VOICES = _HERE / "voices.json"

WARMUP_CHUNKS = 5  # scores forcés à 0 au démarrage d'un flux (openWakeWord)
WAKE_TAIL_MS = 240
WAKE_MAX_SPAN_MS = 1000
TAIL_SAMPLES = WAKE_TAIL_MS * SAMPLE_RATE // 1000  # 3 840
LEAD_MIN = window_samples()  # 31 712 : fenêtre complète de 16 embeddings
LEAD_JITTER = SAMPLE_RATE  # amorce de 31 712 à 47 712 échantillons, grille quelconque
TAIL_MIN = round(0.6 * SAMPLE_RATE)  # ≥ un morceau + 240 ms, et clôture du segment du VAD
REFRACTORY_S = 2.0
STREAM_VERSION = 1  # semantics of `Embedder.stream` and of the stream plan; bump when they change
PREDICT_BATCH = 4096

FA_SOURCES = ("voxpopuli_fr", "mls_fr_test", "librispeech_test_clean", "fsd50k_eval")
FA_SETS = {"fr": ("voxpopuli_fr", "mls_fr_test"), "en": ("librispeech_test_clean",), "noise": ("fsd50k_eval",)}
CONDITIONS = ("clean", "noise_10db", "noise_0db", "far_field")
ECHO_CONDITIONS = ("echo_0db", "echo_-6db")
_SNR = {"noise_10db": 10.0, "noise_0db": 0.0, "echo_0db": 0.0, "echo_-6db": -6.0}
PAUSE_MODELS = ("ifa", "he_fa")  # « Fa, stop » n'a pas de règle de pause
PAUSE_CONDITIONS = ("clean", "noise_10db", "noise_0db")  # FRR avec la règle de pause

FAR_DISTANCE_M = (3.0, 5.0)
FAR_ROOM_SIDE_M = (4.5, 8.0)

SILERO_SHA256 = "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3"  # v6.2, = scripts/models.json
SILERO_FILE = "silero_vad.onnx"
VAD_FRAME = 512
_VAD_CONTEXT = 64


def _default_thresholds() -> list[float]:
    return [round(0.01 * i, 2) for i in range(1, 100)] + [round(0.99 + 0.001 * i, 3) for i in range(1, 10)]


def _default_fa_hours() -> dict[str, float | None]:
    return {"voxpopuli_fr": 20.0, "mls_fr_test": None, "librispeech_test_clean": None, "fsd50k_eval": 2.0}


# --- Configuration ------------------------------------------------------------------------


@dataclass(frozen=True)
class EvalCfg:
    """Section `eval:` de `configs/<modèle>.yaml` (+ `model`, et la cible de
    FA/h de la section `train` par défaut)."""

    model: str
    # Heures par source de FA/h ; `null` = toute la source.
    fa_hours: dict[str, float | None] = field(default_factory=_default_fa_hours)
    max_positives: int = 2000  # positifs de test par condition (tirés si plus)
    vodun_voices: int = 3  # voix de test par phrase `VODUN_EVAL`
    far_rirs: int = 64  # RIR synthétiques à 3–5 m
    level_dbfs: tuple[float, float] = (-30.0, -10.0)  # crête de la parole dans le flux
    max_stream_s: float = 3600.0  # fichiers courts mis bout à bout jusqu'à cette durée
    thresholds: list[float] = field(default_factory=_default_thresholds)
    target_fa_per_hour: float = 0.5
    seed: int = 0

    def __post_init__(self):
        object.__setattr__(self, "target_fa_per_hour", float(self.target_fa_per_hour))
        object.__setattr__(self, "level_dbfs", tuple(float(v) for v in self.level_dbfs))
        object.__setattr__(self, "thresholds", sorted(float(t) for t in self.thresholds))
        if self.model not in MODELS:
            raise ValueError(f"eval : modèle {self.model!r} (attendu : {MODELS})")
        if set(self.fa_hours) != set(FA_SOURCES):
            raise ValueError(f"eval.fa_hours : exactement {FA_SOURCES} (null = toute la source)")
        if any(h is not None and float(h) <= 0 for h in self.fa_hours.values()):
            raise ValueError("eval.fa_hours : heures > 0 ou null")
        if self.max_positives <= 0 or self.vodun_voices <= 0 or self.far_rirs <= 0 or self.max_stream_s <= 0:
            raise ValueError("eval : max_positives, vodun_voices, far_rirs et max_stream_s > 0 exigés")
        if not self.thresholds or not all(0 < t < 1 for t in self.thresholds):
            raise ValueError("eval.thresholds : seuils dans ]0 ; 1[")
        lo, hi = self.level_dbfs
        if not lo <= hi < 0:
            raise ValueError("eval.level_dbfs : [bas, haut] en dBFS, < 0")
        if self.target_fa_per_hour < 0:
            raise ValueError("eval.target_fa_per_hour ≥ 0 exigé")


def load_eval_cfg(path: Path) -> EvalCfg:
    """`model`, section `eval` (clés inconnues refusées) ; cible de FA/h :
    `eval.target_fa_per_hour`, sinon `train.target_fa_per_hour`."""
    import yaml

    doc = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    if not isinstance(doc, dict) or doc.get("model") not in MODELS:
        raise ValueError(f"{path} : `model` doit valoir l'un de {MODELS}")
    section = doc.get("eval") or {}
    if not isinstance(section, dict):
        raise ValueError(f"{path} : `eval` doit être une table")
    if unknown := set(section) - ({f.name for f in fields(EvalCfg)} - {"model"}):
        raise ValueError(f"{path} : clés inconnues dans `eval` : {sorted(unknown)}")
    section = dict(section)
    if "fa_hours" in section:
        section["fa_hours"] = _default_fa_hours() | dict(section["fa_hours"])
    train = doc.get("train") or {}
    if "target_fa_per_hour" not in section and isinstance(train, dict) and "target_fa_per_hour" in train:
        section["target_fa_per_hour"] = train["target_fa_per_hour"]
    return EvalCfg(model=doc["model"], **section)


def default_run(path: Path) -> str:
    """`train.run` de la config (défaut `v1`)."""
    import yaml

    doc = yaml.safe_load(Path(path).read_text(encoding="utf-8")) or {}
    return str((doc.get("train") or {}).get("run", "v1"))


# --- Scores en flux ----------------------------------------------------------------------------


def _predict(model, windows: np.ndarray) -> np.ndarray:
    """Scores `[B]` d'un `WakeNet` (torch) ou de tout appelable numpy `[B,16,96] → [B,1]`."""
    out = np.empty(len(windows), np.float32)
    is_torch = hasattr(model, "state_dict") and hasattr(model, "parameters")
    for a in range(0, len(windows), PREDICT_BATCH):
        x = np.ascontiguousarray(windows[a : a + PREDICT_BATCH], np.float32)
        if is_torch:
            import torch

            with torch.no_grad():
                y = model(torch.from_numpy(x)).cpu().numpy()
        else:
            y = np.asarray(model(x))
        out[a : a + len(x)] = y.reshape(len(x), -1)[:, 0]
    return out


def scores_stream(model, embedder: Embedder, audio: np.ndarray) -> np.ndarray:
    """Un score par morceau de 1280 échantillons d'un flux continu : le score du
    morceau `k` est celui de la fenêtre des 16 derniers embeddings après ce
    morceau (fenêtre de départ : l'amorce). Les 5 premiers valent 0. Un seul
    appel par flux continu."""
    return scores_from_embeddings(model, embedder, embedder.stream(audio))


def scores_from_embeddings(model, embedder: Embedder, emb: np.ndarray) -> np.ndarray:
    """Scores d'un flux dont les embeddings `[N, 96]` (`Embedder.stream`) sont
    déjà calculés (cache des flux de FA/h, communs aux trois modèles)."""
    if not len(emb):
        return np.zeros(0, np.float32)
    full = np.concatenate([embedder.primed_window(), emb]).astype(np.float32, copy=False)
    view = np.lib.stride_tricks.sliding_window_view(full, WINDOW, axis=0)[1:]  # [N, 96, 16]
    scores = np.empty(len(emb), np.float32)
    for a in range(0, len(emb), PREDICT_BATCH):
        part = view[a : a + PREDICT_BATCH].transpose(0, 2, 1)
        scores[a : a + len(part)] = _predict(model, part)
    scores[:WARMUP_CHUNKS] = 0.0
    return scores


def counted_chunks(start: int, end: int, n_chunks: int, tail: int = TAIL_SAMPLES) -> slice:
    """Règle commune morceaux ↔ segment : morceaux `k` du flux dont la fin
    `1280 (k + 1)` vérifie `start < fin ≤ end + tail` (positions en échantillons
    du flux), bornés par `n_chunks`."""
    first = max(start // CHUNK, 0)
    stop = min((end + tail) // CHUNK, n_chunks)
    return slice(first, max(stop, first))


# --- FA/h et faux rejets ----------------------------------------------------------------------


def count_detections(scores: np.ndarray, threshold: float, refractory_s: float = REFRACTORY_S) -> int:
    """Morceaux ≥ seuil séparés d'au moins `refractory_s` de la détection
    précédente (comme `train.count_detections`, au pas de 80 ms)."""
    gap = math.ceil(refractory_s * SAMPLE_RATE / CHUNK)
    count, last = 0, -gap
    for i in np.flatnonzero(np.asarray(scores) >= threshold):
        if i - last >= gap:
            count += 1
            last = int(i)
    return count


def false_accepts_per_hour(scores: np.ndarray, threshold: float, hours: float, refractory_s: float = REFRACTORY_S) -> float:
    """Détections (séparées d'au moins `refractory_s`) par heure d'audio."""
    if hours <= 0:
        raise ValueError(f"heures {hours} : > 0 exigé")
    return count_detections(scores, threshold, refractory_s) / hours


def false_reject_rate(clip_scores: list[np.ndarray], threshold: float) -> float:
    """Part des clips sans aucun score ≥ seuil (un clip sans score est un rejet)."""
    if not clip_scores:
        raise ValueError("aucun clip")
    missed = sum(1 for s in clip_scores if not len(s) or float(np.max(s)) < threshold)
    return missed / len(clip_scores)


# --- Règle de pause -------------------------------------------------------------------------------


def pause_rule(
    scores: np.ndarray,
    speech_start: int,
    speech_end: int,
    threshold: float,
    tail_ms: int = WAKE_TAIL_MS,
    max_span_ms: int = WAKE_MAX_SPAN_MS,
    *,
    chunk_ends: np.ndarray | None = None,
) -> bool:
    """Réveil accepté si le pic des scores est ≥ seuil, si la parole ne
    continue pas plus de `tail_ms` après la fin du morceau du pic, et si la fin
    du pic est à moins de `max_span_ms` du début de la parole. Positions en
    échantillons dans le segment ; `chunk_ends` : fin de chaque morceau dans le
    segment (défaut `1280 (i + 1)`, grille alignée sur le segment)."""
    scores = np.asarray(scores)
    ends = (np.arange(len(scores)) + 1) * CHUNK if chunk_ends is None else np.asarray(chunk_ends)
    if len(ends) != len(scores):
        raise ValueError(f"chunk_ends : {len(ends)} positions pour {len(scores)} scores")
    if not len(scores):
        return False
    peak = int(np.argmax(scores))
    if scores[peak] < threshold:
        return False
    peak_end = int(ends[peak])
    tail = tail_ms * SAMPLE_RATE // 1000
    span = max_span_ms * SAMPLE_RATE // 1000
    return speech_end - peak_end <= tail and peak_end - speech_start <= span


# --- VAD : Silero et segmenteur -------------------------------------------------------------------


def silero_path(required: bool = True) -> Path | None:
    """`$IFA_MODELS_DIR/silero_vad.onnx` s'il existe, sinon le fichier du paquet
    `silero-vad` (extra `train`), localisé sans l'importer."""
    if (d := os.environ.get("IFA_MODELS_DIR")) and (p := Path(d).expanduser() / SILERO_FILE).is_file():
        return p
    spec = importlib.util.find_spec("silero_vad")
    if spec is not None and spec.submodule_search_locations:
        p = Path(next(iter(spec.submodule_search_locations))) / "data" / SILERO_FILE
        if p.is_file():
            return p
    if required:
        raise FileNotFoundError(f"{SILERO_FILE} introuvable : `uv sync --extra train` (paquet silero-vad) ou IFA_MODELS_DIR")
    return None


class SileroVad:
    """Silero VAD v6.2 (onnxruntime), comme `Vad` en Rust : trames de 512,
    contexte de 64, état `[2, 1, 128]`, état remis à zéro au début du flux."""

    def __init__(self, path: Path | None = None):
        path = Path(path) if path is not None else silero_path()
        if (sha := sha256_file(path)) != SILERO_SHA256:
            raise ChecksumError(f"{path} : SHA-256 {sha} au lieu de {SILERO_SHA256} (Silero VAD v6.2)")
        import onnxruntime as ort

        opts = ort.SessionOptions()
        opts.intra_op_num_threads = 1
        opts.inter_op_num_threads = 1
        opts.log_severity_level = 3
        self._session = ort.InferenceSession(str(path), opts, providers=["CPUExecutionProvider"])

    def probs(self, audio: np.ndarray) -> np.ndarray:
        """Probabilité de parole de chaque trame complète de 512 échantillons."""
        x = np.asarray(audio, np.float32).reshape(-1)
        n = len(x) // VAD_FRAME
        state = np.zeros((2, 1, 128), np.float32)
        context = np.zeros(_VAD_CONTEXT, np.float32)
        sr = np.array(SAMPLE_RATE, np.int64)
        out = np.empty(n, np.float32)
        for k in range(n):
            frame = x[k * VAD_FRAME : (k + 1) * VAD_FRAME]
            inp = np.concatenate([context, frame])[None]
            prob, state = self._session.run(None, {"input": inp, "state": state, "sr": sr})
            out[k] = float(np.asarray(prob).reshape(-1)[0])
            context = frame[-_VAD_CONTEXT:]
        return out


@dataclass(frozen=True)
class SegmenterCfg:
    """Comme `SegmenterCfg` en Rust (valeurs par défaut identiques)."""

    open: float = 0.5
    close: float = 0.35
    min_silence_ms: int = 250
    max_segment_ms: int = 15_000
    pre_roll_ms: int = 300
    min_speech_ms: int = 250


@dataclass(frozen=True)
class Segment:
    """Segment du VAD. `start` : premier échantillon (pré-roll compris) dans le
    flux ; `speech_start` / `speech_end` : début de la première et fin de la
    dernière trame de parole (≥ seuil d'ouverture), en échantillons du segment."""

    start: int
    length: int
    speech_start: int
    speech_end: int
    truncated: bool


def _ms(ms: int) -> int:
    return ms * SAMPLE_RATE // 1000


def segment_stream(probs: np.ndarray, n_samples: int, cfg: SegmenterCfg = SegmenterCfg()) -> list[Segment]:
    """Segments d'un flux d'après les probabilités par trame de 512 (mêmes
    règles que `Segmenter::push` en Rust). Un segment encore ouvert à la fin du
    flux est rendu (non tronqué) : aucune acceptation n'est perdue."""
    probs = np.asarray(probs)
    if len(probs) > n_samples // VAD_FRAME:
        raise ValueError("plus de probabilités que de trames complètes")
    out: list[Segment] = []
    pre: list[int] = []
    in_speech = False
    seg_start = pcm = silence = speech = 0
    sp_start: int | None = None
    sp_end = 0

    def finish(length: int, truncated: bool) -> None:
        if speech >= _ms(cfg.min_speech_ms) and sp_start is not None:
            out.append(Segment(seg_start, length, sp_start, min(sp_end, length), truncated))

    for k, p in enumerate(probs):
        fs = k * VAD_FRAME
        if not in_speech:
            if p >= cfg.open:
                in_speech, silence = True, 0
                seg_start = pre[0] if pre else fs
                pre = []
                pcm = fs - seg_start + VAD_FRAME
                sp_start, sp_end, speech = pcm - VAD_FRAME, pcm, VAD_FRAME
            else:
                pre.append(fs)
                while pre and (len(pre) - 1) * VAD_FRAME >= _ms(cfg.pre_roll_ms):
                    pre.pop(0)
                continue
        else:
            pcm += VAD_FRAME
            if p >= cfg.open:
                speech += VAD_FRAME
                sp_end = pcm
                if sp_start is None:
                    sp_start = pcm - VAD_FRAME
            silence = silence + VAD_FRAME if p < cfg.close else 0
        max_len = _ms(cfg.max_segment_ms)
        if pcm >= max_len:
            finish(max_len, True)
            seg_start += max_len
            pcm -= max_len
            speech, sp_start = 0, None
            sp_end = max(sp_end - max_len, 0)
            continue
        if silence >= _ms(cfg.min_silence_ms):
            in_speech = False
            finish(pcm, False)
    if in_speech:
        finish(pcm, False)
    return out


def _segment_part(scores: np.ndarray, seg: Segment) -> tuple[np.ndarray, np.ndarray]:
    a = seg.start
    sl = counted_chunks(a, a + seg.speech_end, len(scores))
    return scores[sl], (np.arange(sl.start, sl.stop) + 1) * CHUNK - a


def segment_wakes(scores: np.ndarray, seg: Segment, threshold: float) -> bool:
    """Le segment réveille-t-il (règle de pause, segment non tronqué) ? `scores` :
    scores du flux entier (`scores_stream`)."""
    if seg.truncated:
        return False
    part, ends = _segment_part(scores, seg)
    return pause_rule(part, seg.speech_start, seg.speech_end, threshold, chunk_ends=ends)


def segment_any(scores: np.ndarray, seg: Segment, threshold: float) -> bool:
    """Un score ≥ seuil parmi les morceaux du segment (sans règle de pause)."""
    part, _ = _segment_part(scores, seg)
    return bool(len(part)) and float(part.max()) >= threshold


# --- Conditions des positifs ---------------------------------------------------------------------------


@dataclass
class ConditionSources:
    """Bruits d'évaluation (FSD50K `eval`), voix d'Ifa (`fa_stop`), RIR à 3–5 m."""

    noises: Sequence[Path] = ()
    echo: Sequence[Path] = ()
    rirs: Sequence[np.ndarray] = ()
    _cache: dict = field(default_factory=dict, repr=False)

    def load(self, path: Path) -> np.ndarray:
        if (audio := self._cache.get(path)) is None:
            audio = augment._read_audio(Path(path))
            if len(self._cache) >= 256:
                self._cache.pop(next(iter(self._cache)))
            self._cache[path] = audio
        return audio


@dataclass(frozen=True)
class StreamCase:
    """Flux d'un positif : `audio = speech + background` ; clip dans `[start, end)`."""

    audio: np.ndarray
    start: int
    end: int
    speech: np.ndarray
    background: np.ndarray


def _continuous(paths: Sequence[Path], n: int, rng: np.random.Generator, sources: ConditionSources) -> np.ndarray:
    """Un seul signal de `n` échantillons : une tranche d'un fichier tiré, ou des
    fichiers tirés mis bout à bout s'ils sont courts (comme une télé, une voix
    qui parle) ; bruit rose si le passage est silencieux."""
    parts, have, empty = [], 0, 0
    while have < n:
        audio = sources.load(paths[int(rng.integers(len(paths)))])
        if not len(audio):
            empty += 1
            if empty > 100:
                return pink_noise(n, rng)
            continue
        if not parts and len(audio) >= n:
            start = int(rng.integers(0, len(audio) - n + 1))
            parts.append(audio[start : start + n])
        else:
            start = int(rng.integers(0, len(audio))) if not parts else 0
            parts.append(audio[start:])
        have += len(parts[-1])
    seg = np.concatenate(parts)[:n].astype(np.float64)
    if np.sqrt(np.mean(seg**2)) < SILENT_RMS:
        return pink_noise(n, rng)
    return seg


def positive_stream(clip: np.ndarray, condition: str, rng: np.random.Generator, sources: ConditionSources,
                    level_dbfs: tuple[float, float] = (-30.0, -10.0)) -> StreamCase:
    """Flux continu d'un positif de test : amorce (≥ 31 712 échantillons, grille
    quelconque) + clip + queue (≥ 0,6 s), fond de la condition sur tout le flux.

    `clean` / `far_field` : « silence bruité » (bruit rose très faible) ;
    `noise_*` : bruit FSD50K `eval` au rapport signal / bruit visé (puissance
    active du clip / puissance moyenne du bruit) ; `echo_*` : voix d'Ifa au
    rapport visé. `far_field` : clip réverbéré par une RIR à 3–5 m (convolution
    complète, la réverbération déborde dans la queue ; `[start, end)` reste la
    durée du clip sec)."""
    if condition not in CONDITIONS + ECHO_CONDITIONS:
        raise ValueError(f"condition {condition!r} (attendu : {CONDITIONS + ECHO_CONDITIONS})")
    x = np.asarray(clip, np.float64).reshape(-1)
    dry = len(x)
    if condition == "far_field":
        if not sources.rirs:
            raise FileNotFoundError("far_field : aucune RIR à 3–5 m")
        rir = np.asarray(sources.rirs[int(rng.integers(len(sources.rirs)))], np.float64)
        # Convolution complète, alignée sur le son direct : la queue de
        # réverbération déborde dans la queue du flux.
        x = fftconvolve(x, rir)[int(np.argmax(np.abs(rir))) :]
    lead = LEAD_MIN + int(rng.integers(0, LEAD_JITTER + 1))
    tail = TAIL_MIN + int(rng.integers(0, CHUNK))
    n = lead + max(len(x), dry + tail)
    speech = np.zeros(n)
    speech[lead : lead + len(x)] = x
    peak = float(np.max(np.abs(x))) if len(x) else 0.0
    peak = peak if peak > 0 else 1.0
    background = peak * 10 ** (rng.uniform(*FLOOR_DB) / 20) * pink_noise(n, rng)  # jamais de zéros numériques
    if condition.startswith(("noise_", "echo_")):
        paths = sources.noises if condition.startswith("noise_") else sources.echo
        if not paths:
            raise FileNotFoundError(f"{condition} : aucun fichier de {'bruit' if condition.startswith('noise_') else 'voix d’Ifa'}")
        other = _continuous(paths, n, rng, sources)
        p_s, p_n = _active_power(x), float(np.mean(other**2))
        if p_s > 0 and p_n > 0:
            background = background + other * np.sqrt(p_s / (p_n * 10 ** (_SNR[condition] / 10)))
    gain = 10 ** (rng.uniform(*level_dbfs) / 20) / peak
    speech, background = speech * gain, background * gain
    top = float(np.max(np.abs(speech + background)))
    if top > 0.99:
        speech, background = speech * (0.99 / top), background * (0.99 / top)
    speech, background = speech.astype(np.float32), background.astype(np.float32)
    return StreamCase(speech + background, lead, lead + dry, speech, background)


def clip_scores(model, embedder: Embedder, case: StreamCase) -> np.ndarray:
    """Scores retenus d'un positif : flux entier scoré d'un seul appel, puis
    morceaux du clip selon la règle commune (clip + 240 ms)."""
    scores = scores_stream(model, embedder, case.audio)
    return scores[counted_chunks(case.start, case.end, len(scores))]


def far_field_room(rng: np.random.Generator) -> tuple[np.ndarray, float, np.ndarray, np.ndarray]:
    """Pièce synthétique avec la source à 3–5 m du micro (dimensions, RT60, source, micro)."""
    import pyroomacoustics as pra

    for _ in range(1000):
        dims = np.array([rng.uniform(*FAR_ROOM_SIDE_M), rng.uniform(*FAR_ROOM_SIDE_M), rng.uniform(*ROOM_HEIGHT_M)])
        rt60 = float(rng.uniform(*RT60_S))
        mic = WALL_MARGIN_M + rng.uniform(0, 1, 3) * (dims - 2 * WALL_MARGIN_M)
        az, el = rng.uniform(0, 2 * np.pi), rng.uniform(-0.2, 0.2)
        src = mic + rng.uniform(*FAR_DISTANCE_M) * np.array([np.cos(el) * np.cos(az), np.cos(el) * np.sin(az), np.sin(el)])
        if np.any(src < WALL_MARGIN_M) or np.any(src > dims - WALL_MARGIN_M):
            continue
        try:
            pra.inverse_sabine(rt60, dims)
        except ValueError:
            continue
        return dims, rt60, src, mic
    raise RuntimeError("aucune pièce à 3–5 m valide après 1000 tirages")


def far_field_rirs(n: int, seed: int) -> list[np.ndarray]:
    rng = np.random.default_rng(_seed(seed, "far_field"))
    return [augment.synthetic_rir(*far_field_room(rng), rng) for _ in range(n)]


# --- Entrées -------------------------------------------------------------------------------------------


def _seed(seed: int, *keys: object) -> int:
    return int.from_bytes(hashlib.sha256(":".join(map(str, [seed, *keys])).encode()).digest()[:8], "big")


def _duration_s(path: Path) -> float:
    import soundfile as sf

    info = sf.info(str(path))
    return info.frames / info.samplerate


def _fa_files(source: str, root: Path, manifest: Path) -> list[Path]:
    raw = Path(root) / "raw"
    if source == "voxpopuli_fr":
        files = _audio_files(raw / "voxpopuli_fr") if (raw / "voxpopuli_fr").is_dir() else []
        hint = "fetch voxpopuli_fr puis extract voxpopuli_fr"
    elif source == "mls_fr_test":
        files = [p for d in _bounded(raw / "mls_fr", "test") for p in _audio_files(d / "audio")] if (raw / "mls_fr").is_dir() else []
        hint = "fetch mls_fr puis extract mls_fr (split test)"
    elif source == "librispeech_test_clean":
        base = raw / "librispeech_test_clean"
        files = [p for d in _bounded(base, "test-clean") for p in _audio_files(d)] if base.is_dir() else []
        hint = "fetch librispeech_test_clean puis extract librispeech_test_clean"
    elif source == "fsd50k_eval":
        ds = next(d for d in load_manifest(manifest) if d.id == "fsd50k")
        rels = sorted(r for r in allowed_clips(ds, root) if r.startswith("FSD50K.eval_audio/")) if (raw / "fsd50k").is_dir() else []
        files = [raw / ds.id / r for r in rels if (raw / ds.id / r).is_file()]
        hint = "fetch fsd50k puis extract fsd50k (eval_audio, métadonnées)"
    else:
        raise ValueError(f"source de FA/h inconnue : {source!r}")
    if not files:
        raise FileNotFoundError(f"{source} : aucun fichier audio sous {raw} ({hint})")
    return files


def _select(files: list[Path], hours: float | None, seed: int, root: Path) -> list[Path]:
    """Fichiers tirés jusqu'à couvrir `hours` (tous si None), dans un ordre qui
    ne dépend que du chemin relatif à `root` : même tirage sur toute machine."""
    if hours is None:
        return sorted(files)
    root = Path(root)

    def key(p: Path) -> str:
        return hashlib.sha256(f"{seed}:{Path(p).relative_to(root).as_posix()}".encode()).hexdigest()

    order = sorted(files, key=key)
    out, total = [], 0.0
    for p in order:
        if total >= hours * 3600:
            break
        out.append(p)
        total += _duration_s(p)
    if total < hours * 3600:
        log.warning("%d fichiers : %.2f h seulement sur %.2f h demandées", len(files), total / 3600, hours)
    return sorted(out)


def _plan_streams(files: list[Path], max_s: float) -> list[list[Path]]:
    """Flux continus : fichiers d'un même dossier mis bout à bout jusqu'à
    `max_s` (un fichier plus long forme seul son flux). Durées lues dans les
    en-têtes, sans décoder l'audio."""
    by_dir: dict[Path, list[Path]] = {}
    for p in sorted(files):
        by_dir.setdefault(p.parent, []).append(p)
    plans: list[list[Path]] = []
    for group in by_dir.values():
        buf: list[Path] = []
        have = 0.0
        for p in group:
            d = _duration_s(p)
            if buf and have + d > max_s:
                plans.append(buf)
                buf, have = [], 0.0
            buf.append(p)
            have += d
        if buf:
            plans.append(buf)
    return plans


def _stream_embeddings(embedder: Embedder, paths: list[Path], root: Path, cache_dir: Path | None,
                       manifest: Path = DEFAULT_MANIFEST) -> tuple[np.ndarray, int]:
    """Embeddings en flux `[N, 96]` et nombre d'échantillons d'un flux de FA/h.
    Avec `cache_dir`, gardés sur disque : ils ne dépendent que de l'audio et des
    modèles de caractéristiques, pas du classifieur (communs aux trois modèles)."""
    if cache_dir is not None:
        ident = [STREAM_VERSION, FEATURES_ID, pinned_models(manifest), type(embedder).__name__] + [
            [Path(p).relative_to(root).as_posix(), Path(p).stat().st_size] for p in paths
        ]
        key = hashlib.sha256(json.dumps(ident, sort_keys=True).encode()).hexdigest()[:32]
        emb_path, meta_path = Path(cache_dir) / f"{key}.npy", Path(cache_dir) / f"{key}.json"
        if emb_path.is_file() and meta_path.is_file():
            try:  # unreadable or inconsistent entry: recomputed
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                emb = np.load(emb_path)
                if meta.get("ident") == json.loads(json.dumps(ident)) and emb.ndim == 2 and emb.shape[1] == 96:
                    return emb, int(meta["samples"])
            except (OSError, ValueError, EOFError, KeyError, TypeError):
                log.warning("cache entry %s unreadable: recomputed", emb_path.name)
    audio = np.concatenate([augment._read_audio(p) for p in paths])
    emb = embedder.stream(audio)
    if cache_dir is not None:
        Path(cache_dir).mkdir(parents=True, exist_ok=True)
        tmp = emb_path.with_name(emb_path.stem + ".tmp.npy")
        np.save(tmp, emb.astype(np.float32))
        tmp.replace(emb_path)
        tmp_meta = meta_path.with_name(meta_path.name + ".tmp")
        tmp_meta.write_text(json.dumps({"ident": ident, "samples": len(audio)}) + "\n", encoding="utf-8")
        tmp_meta.replace(meta_path)
    return emb, len(audio)


def _test_positives(root: Path, model: str, n_max: int, seed: int) -> list[Path]:
    base = Path(root) / "clips" / model / "positive" / "test"
    paths = []
    for index in sorted(base.glob("*/index.jsonl")):
        for line in index.read_text(encoding="utf-8").splitlines():
            if line.strip():
                name = str(json.loads(line)["file"])
                if not augment._CLIP_NAME.match(name):
                    raise ValueError(f"{index} : nom de clip invalide {name!r}")
                paths.append(index.parent / name)
    if not paths:
        raise FileNotFoundError(f"aucun positif de test sous {base} : `synth --model {model} --kind positive --split test`")
    if len(paths) > n_max:
        idx = np.sort(np.random.default_rng(_seed(seed, "positives")).choice(len(paths), n_max, replace=False))
        paths = [paths[i] for i in idx]
    return paths


def _vodun_clips(root: Path, voices_path: Path, per_sentence: int, seed: int) -> list[tuple[str, str, np.ndarray]]:
    """Phrases `VODUN_EVAL` dites par des voix de test (jamais en train)."""
    voices = [v for v in load_voices(voices_path) if v.split == "test" and v.backend != "chatterbox"]
    if not voices:
        raise ValueError(f"{voices_path} : aucune voix de test")
    rng = np.random.default_rng(_seed(seed, "vodun"))
    out = []
    for text in VODUN_EVAL:
        for i in rng.choice(len(voices), min(per_sentence, len(voices)), replace=False):
            voice = voices[int(i)]
            try:
                audio = synthesize(voice, text, float(rng.uniform(*SPEED_RANGE)), root, int(rng.integers(2**31)))
            except Exception as e:  # une voix en échec ne bloque pas l'évaluation
                log.warning("vodun : voix %s écartée pour %r : %s", voice.id, text, e)
                continue
            out.append((text, voice.id, trim_silence(audio)))
    if not out:
        raise RuntimeError("vodun : aucune phrase synthétisée")
    return out


# --- Évaluation -------------------------------------------------------------------------------------------


def poisson_upper(k: int, confidence: float = 0.95) -> float:
    """Borne supérieure (unilatérale, `confidence`) du nombre moyen d'événements
    d'une loi de Poisson dont on a observé `k` : `chi2(2 (k + 1)) / 2`."""
    from scipy.stats import chi2

    return float(chi2.ppf(confidence, 2 * (k + 1)) / 2)


def recommend_threshold(curve: list[dict], target: float) -> tuple[float, bool]:
    """Plus petit seuil dont la FA/h est ≤ `target` sur chaque jeu ; aucun : celui
    au moins de FA/h (le plus haut à égalité), `False`."""
    rows = sorted(curve, key=lambda r: r["threshold"])
    for r in rows:
        if max(r["fa_per_hour"].values()) <= target:
            return r["threshold"], True
    best = min(rows, key=lambda r: (max(r["fa_per_hour"].values()), -r["threshold"]))
    return best["threshold"], False


def _fa_streams(model, embedder: Embedder, cfg: EvalCfg, root: Path, manifest: Path,
                cache_dir: Path | None = None) -> tuple[dict, dict]:
    """Scores de chaque flux de FA/h, par jeu ; heures par source."""
    files = {s: _select(_fa_files(s, root, manifest), cfg.fa_hours[s], cfg.seed, root) for s in FA_SOURCES}
    scores: dict[str, list[np.ndarray]] = {k: [] for k in FA_SETS}
    hours: dict[str, float] = {}
    for set_name, sources in FA_SETS.items():
        for source in sources:
            total = 0
            for paths in _plan_streams(files[source], cfg.max_stream_s):
                emb, samples = _stream_embeddings(embedder, paths, root, cache_dir, manifest)
                scores[set_name].append(scores_from_embeddings(model, embedder, emb))
                total += samples
            hours[source] = total / SAMPLE_RATE / 3600
            log.info("FA/h %s : %.2f h scorées", source, hours[source])
    return scores, hours


def _real_frr(model, embedder: Embedder, root: Path, name: str, threshold: float, seed: int, vad=None) -> dict | None:
    """FRR sur les enregistrements réels ; avec `vad` (`ifa`, `he_fa`), aussi la
    FRR avec la règle de pause (`frr_pause_rule`)."""
    base = Path(root) / "real" / name
    if not base.is_dir():
        return None
    files = _audio_files(base)
    if not files:
        return None
    rng = np.random.default_rng(_seed(seed, "real"))
    kept, woke = [], []
    for p in files:
        rec = augment._read_audio(p)
        hop = SAMPLE_RATE // 50
        n = len(rec) // hop
        quiet = float(np.sqrt(np.min(np.mean(rec[: n * hop].reshape(n, hop) ** 2, axis=1)))) if n else 0.0
        level = max(quiet, 1e-5)
        lead = LEAD_MIN + int(rng.integers(0, LEAD_JITTER + 1))
        tail = TAIL_MIN
        audio = np.concatenate([level * pink_noise(lead, rng), rec, level * pink_noise(tail, rng)]).astype(np.float32)
        scores = scores_stream(model, embedder, audio)
        kept.append(scores[counted_chunks(lead, lead + len(rec), len(scores))])
        if vad is not None:
            woke.append(any(segment_wakes(scores, s, threshold) for s in segment_stream(vad.probs(audio), len(audio))))
    out = {"frr": false_reject_rate(kept, threshold), "n": len(files), "threshold": threshold}
    if vad is not None:
        out["frr_pause_rule"] = 1.0 - sum(woke) / len(woke)
    return out


def _load_model(ckpt: Path, model_name: str):
    import torch

    from .train import load_model

    state = torch.load(Path(ckpt), map_location="cpu", weights_only=True)
    if state["config"]["model"] != model_name:
        raise ValueError(f"{ckpt} : point de contrôle du modèle {state['config']['model']!r}, pas {model_name!r}")
    return load_model(ckpt)


def evaluate(
    model_ckpt: Path,
    cfg: EvalCfg,
    root: Path,
    *,
    model=None,
    embedder: Embedder | None = None,
    vad=None,
    models: str | None = None,
    voices_path: Path = DEFAULT_VOICES,
    manifest: Path = DEFAULT_MANIFEST,
    echo: Sequence[Path] | None = None,
    cache_dir: Path | None = None,
) -> dict:
    """Évalue le point de contrôle `model_ckpt` et écrit `report.json` à côté
    (`runs/<model>/<run>/report.json`) ; rend le rapport.

    `model`, `embedder`, `vad`, `echo` : remplacent le classifieur du point de
    contrôle, l'embedder openWakeWord, Silero VAD et la voix d'Ifa (tests).
    `cache_dir` : embeddings des flux de FA/h gardés sur disque et réutilisés
    (par les deux autres modèles, ou une nouvelle évaluation)."""
    root, model_ckpt = Path(root), Path(model_ckpt)
    name = cfg.model
    pause = name in PAUSE_MODELS
    # Entrées résolues d'abord : une donnée manquante arrête tout avant le calcul.
    for source in FA_SOURCES:
        _fa_files(source, root, manifest)
    positives = _test_positives(root, name, cfg.max_positives, cfg.seed)
    if model is None:
        model = _load_model(model_ckpt, name)
    if embedder is None:
        embedder = Embedder.from_dir(models_dir(models, root), 1, manifest=manifest)
    if vad is None and pause:
        vad = SileroVad()
    sources = ConditionSources(noises=_fa_files("fsd50k_eval", root, manifest), rirs=far_field_rirs(cfg.far_rirs, cfg.seed))
    conditions = CONDITIONS
    if name == "fa_stop":
        sources.echo = list(echo) if echo is not None else augment.eval_echo(root, manifest, voices_path)
        conditions = CONDITIONS + ECHO_CONDITIONS

    # FA/h, courbe, seuil.
    fa_scores, hours_by_source = _fa_streams(model, embedder, cfg, root, manifest, cache_dir)
    hours = {k: sum(hours_by_source[s] for s in FA_SETS[k]) for k in FA_SETS}

    def fa_at(t: float) -> dict[str, float]:
        return {k: sum(count_detections(s, t) for s in fa_scores[k]) / hours[k] for k in FA_SETS}

    # Positifs : par clip et par condition, seuls les scores retenus (et, pour la
    # règle de pause, les scores du flux et ses segments) sont gardés, jamais l'audio.
    kept: dict[str, list[np.ndarray]] = {c: [] for c in conditions}
    paused: dict[str, list[tuple[np.ndarray, slice, list[Segment]]]] = {c: [] for c in PAUSE_CONDITIONS if pause}
    for i, path in enumerate(positives):
        clip = augment._read_audio(path)
        for c in conditions:
            case = positive_stream(clip, c, np.random.default_rng(_seed(cfg.seed, c, i)), sources, cfg.level_dbfs)
            scores = scores_stream(model, embedder, case.audio)
            span = counted_chunks(case.start, case.end, len(scores))
            kept[c].append(scores[span])
            if c in paused:
                paused[c].append((scores, span, segment_stream(vad.probs(case.audio), len(case.audio))))
            del case
    log.info("FRR : %d positifs × %d conditions", len(positives), len(conditions))

    curve = [
        {"threshold": t, "fa_per_hour": fa_at(t), "frr": {c: false_reject_rate(kept[c], t) for c in conditions}}
        for t in cfg.thresholds
    ]
    threshold, meets = recommend_threshold(curve, cfg.target_fa_per_hour)
    if not meets:
        log.warning("aucun seuil sous %.2f FA/h ; seuil retenu = le moins de FA/h (%.3f)", cfg.target_fa_per_hour, threshold)
    at = next(r for r in curve if r["threshold"] == threshold)
    detections = {k: sum(count_detections(s, threshold) for s in fa_scores[k]) for k in FA_SETS}

    report: dict = {
        "model": name,
        "run": model_ckpt.parent.name,
        "checkpoint": model_ckpt.name,
        "checkpoint_sha256": sha256_file(model_ckpt),
        "features": FEATURES_ID,
        "manifest_sha256": sha256_file(manifest),
        "target_fa_per_hour": cfg.target_fa_per_hour,
        "threshold": threshold,
        "meets_target": meets,
        "fa_per_hour": at["fa_per_hour"],
        # Détections brutes au seuil et borne supérieure à 95 % (Poisson) de la FA/h.
        "fa_detections": detections,
        "fa_per_hour_upper95": {k: poisson_upper(detections[k]) / hours[k] for k in FA_SETS},
        "hours": hours,
        "hours_by_source": hours_by_source,
        "frr": at["frr"],
        "n_positives": len(positives),
        "frr_pause_rule": None,
        "vodun_accept_rate": None,
        "real_frr": None,
        "conditions": {
            "lead_samples": [LEAD_MIN, LEAD_MIN + LEAD_JITTER],
            "tail_samples": [TAIL_MIN, TAIL_MIN + CHUNK - 1],
            "chunk_rule": "a < 1280 (k + 1) ≤ b + 240 ms",
            "warmup_chunks": WARMUP_CHUNKS,
            "state": "continu sur le flux (amorce + clip + queue), jamais remis à zéro au bord du clip",
            "far_field": "RIR synthétiques à 3–5 m, convolution complète (la réverbération déborde dans la queue)",
            "echo": "voix d'Ifa (ff_siwis), phrases tenues à l'écart de l'entraînement (sha256 % 10 == 0)",
            "positives": "voix de test synthétiques (une synthèse par clip ; Piper : variabilité limitée)",
        },
        "config": asdict(cfg),
        "curve": curve,
    }

    if pause:
        desc = "silero_vad v6.2 " + SILERO_SHA256[:12] if isinstance(vad, SileroVad) else type(vad).__name__
        report["conditions"]["vad"] = desc + ", sans porte d'énergie (le moteur filtre d'abord par EnergyGate)"
        # FRR totale avec la règle (rejet du classifieur ou de la règle) et part due à la règle seule.
        report["frr_pause_rule"] = {}
        for c, rows in paused.items():
            woke = [any(segment_wakes(sc, seg, threshold) for seg in segs) for sc, _, segs in rows]
            raw = [bool(len(sc[sp])) and float(sc[sp].max()) >= threshold for sc, sp, _ in rows]
            report["frr_pause_rule"][c] = {
                "frr": 1.0 - sum(woke) / len(rows),
                "rule_only": sum(r and not w for r, w in zip(raw, woke)) / len(rows),
            }
        with_rule = without_rule = 0
        clips = _vodun_clips(root, voices_path, cfg.vodun_voices, cfg.seed)
        for j, (_text, _voice, clip) in enumerate(clips):
            case = positive_stream(clip, "clean", np.random.default_rng(_seed(cfg.seed, "vodun", j)), sources, cfg.level_dbfs)
            scores = scores_stream(model, embedder, case.audio)
            segs = segment_stream(vad.probs(case.audio), len(case.audio))
            span = scores[counted_chunks(case.start, case.end, len(scores))]
            raw = (len(span) and float(span.max()) >= threshold) or any(segment_any(scores, s, threshold) for s in segs)
            with_rule += any(segment_wakes(scores, s, threshold) for s in segs)
            without_rule += bool(raw)
        report["vodun_accept_rate"] = {
            "with_pause_rule": with_rule / len(clips),
            "without_pause_rule": without_rule / len(clips),
            "n": len(clips),
            "threshold": threshold,
        }

    report["real_frr"] = _real_frr(model, embedder, root, name, threshold, cfg.seed, vad if pause else None)

    out = model_ckpt.parent / "report.json"
    tmp = out.with_name(out.name + ".tmp")
    tmp.write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    tmp.replace(out)
    return report


def checkpoint_of_run(root: Path, model: str, run: str) -> Path:
    """Meilleur point de contrôle d'un run (`best.json` de l'entraînement)."""
    run_dir = Path(root) / "runs" / model / run
    best = run_dir / "best.json"
    if not best.is_file():
        raise FileNotFoundError(f"{best} absent : lancer d'abord `python -m ifa_ww train` (run {run!r})")
    ckpt = run_dir / f"step_{int(json.loads(best.read_text(encoding='utf-8'))['step'])}.pt"
    if not ckpt.is_file():
        raise FileNotFoundError(f"{ckpt} absent (désigné par {best})")
    return ckpt

