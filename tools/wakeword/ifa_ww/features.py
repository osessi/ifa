"""Caractéristiques compatibles openWakeWord : mel + embedding, en lot et en flux.

Modèles : exactement `melspectrogram.onnx` et `embedding_model.onnx`
d'openWakeWord v0.5.1 (entrée `openwakeword_features` de `datasets.json`,
SHA-256 épinglés, les mêmes que `scripts/models.json` côté app), exécutés par
onnxruntime sur CPU.

- Audio à l'échelle int16 : un tableau `int16` est pris tel quel, un tableau
  flottant (−1..1) est multiplié par 32768, sans arrondi (comme `OwwEmbedder`
  en Rust). Sortie du mel transformée en `x / 10 + 2`. Embedding sur des
  fenêtres de 76 trames mel au pas de 8 trames (80 ms).
- Lot (`windows`) : mel sur tout le clip, 16 derniers embeddings. Sert à
  l'entraînement, comme `AudioFeatures.embed_clips` d'openWakeWord.
- Flux (`stream`) : sémantique de référence, **identique** à celle de
  `OwwWake` en Rust (Task 9) : morceaux de 1280 échantillons, mel sur le
  morceau et 480 échantillons de contexte (tampon brut initialisé à 0), tampon
  mel initialisé à 1 (76 trames), un embedding par morceau, dernier morceau
  partiel complété de zéros. La fenêtre d'embeddings du classifieur démarre
  pleine : les 16 derniers embeddings (en lot) de 4 s de bruit déterministe
  (`priming_noise`, `primed_window`).
- Négatifs (`negative_windows`) : fenêtres glissantes de 16 embeddings sur un
  long fichier, avec la sémantique du lot (mel par blocs, raccord exact). Le
  jeu de caractéristiques les stocke en embeddings par fichier `[M, 96]` +
  décalages (16 fois moins de place que les fenêtres) ; `load_negative_set`
  les refenêtre à la lecture.

Toutes les fenêtres d'entraînement sont calculées sur de l'audio réel en
continu (mel sur tout le signal) : aucune ne suppose un état remis à zéro
(tampon mel à 1, amorce). C'est la condition du moteur, qui garde l'état
mel / embedding en continu sur le flux du micro, sans remise à zéro par
segment.

`build_features` écrit le jeu d'entraînement d'un modèle ; il ne lit jamais
une source `use: "eval"` ni un split `test`, et la validation est tirée par
speaker (voice id, Common Voice client, MLS / LibriSpeech speaker): no voice
is on both sides.
"""

from __future__ import annotations

import hashlib
import json
import logging
import os
import shutil
import sys
from dataclasses import asdict, dataclass, field, fields
from functools import lru_cache
from pathlib import Path

import numpy as np

from . import augment
from .augment import Augmenter, load_rirs, place_in_window, training_babble, training_echo, training_noises
from .fetch import ChecksumError, sha256_file
from .filters import allowed_clips
from .manifest import LicenseError, ManifestError, check_training_sources, load_manifest
from .synth import MODELS, SAMPLE_RATE, load_clip_index, load_voices

__all__ = [
    "ChecksumError",
    "Embedder",
    "FeatureCfg",
    "NegativeSet",
    "build_features",
    "golden",
    "load_negative_set",
    "priming_noise",
]

log = logging.getLogger(__name__)

_HERE = Path(__file__).resolve().parent.parent
DEFAULT_MANIFEST = _HERE / "datasets.json"
DEFAULT_VOICES = _HERE / "voices.json"

CHUNK = 1280  # 80 ms : un embedding par morceau
EMB_DIM = 96
WINDOW = 16  # embeddings vus par le classifieur
MEL_BANDS = 32
MEL_FRAMES = 76  # trames mel en entrée de l'embedding
MEL_STEP = 8  # pas des fenêtres d'embedding, en trames (= CHUNK / MEL_HOP)
MEL_HOP = 160
MEL_FRAME = 512  # échantillons vus par une trame mel
STREAM_CONTEXT = 3 * MEL_HOP  # contexte du mel en flux
INT16_SCALE = 32768.0
MEL_BLOCK_FRAMES = 6000  # mel d'un long fichier par blocs de 60 s
EMB_BATCH = 1024

PRIMING = "xorshift32:0x1FA"
PRIMING_SEED = 0x1FA
PRIMING_SAMPLES = 4 * SAMPLE_RATE
FEATURES_ID = "openwakeword-0.5.1-mel+embedding"
MODELS_DATASET = "openwakeword_features"
MEL_FILE = "melspectrogram.onnx"
EMB_FILE = "embedding_model.onnx"

KINDS = ("positive", "adversarial", "speech")
SPLITS = ("train", "val")
AUDIO_SUFFIXES = (".wav", ".flac", ".opus", ".ogg", ".mp3")


# --- Amorce --------------------------------------------------------------------------


@lru_cache(maxsize=1)
def _priming() -> bytes:
    x = PRIMING_SEED
    out = np.empty(PRIMING_SAMPLES, np.int16)
    for i in range(PRIMING_SAMPLES):
        x ^= (x << 13) & 0xFFFFFFFF
        x ^= x >> 17
        x ^= (x << 5) & 0xFFFFFFFF
        out[i] = x % 2000 - 1000
    return out.tobytes()


def priming_noise() -> np.ndarray:
    """4 s de bruit déterministe à l'échelle int16 : xorshift32 (u32), graine
    0x1FA, `x ^= x << 13; x ^= x >> 17; x ^= x << 5`, valeur `(x % 2000) − 1000`.
    Remplace le `np.random.randint(-1000, 1000, 64000)` d'openWakeWord."""
    return np.frombuffer(_priming(), np.int16).copy()


def window_samples() -> int:
    """Échantillons couverts par une fenêtre de 16 embeddings (lot)."""
    return MEL_HOP * (MEL_STEP * (WINDOW - 1) + MEL_FRAMES - 1) + MEL_FRAME


# --- Modèles ----------------------------------------------------------------------------


def pinned_models(manifest: Path = DEFAULT_MANIFEST) -> dict[str, str]:
    """SHA-256 épinglés de `melspectrogram.onnx` et `embedding_model.onnx`."""
    ds = next((d for d in load_manifest(manifest) if d.id == MODELS_DATASET), None)
    if ds is None or set(ds.sha256) != {MEL_FILE, EMB_FILE}:
        raise ManifestError(f"{manifest} : entrée {MODELS_DATASET} absente ou incomplète")
    return dict(ds.sha256)


def models_dir(arg: str | None = None, root: Path | None = None) -> Path:
    """`arg`, sinon `IFA_MODELS_DIR`, sinon `<root>/raw/openwakeword_features`
    (`root` : dossier de données, défaut `$IFA_WW_DATA`)."""
    if value := arg or os.environ.get("IFA_MODELS_DIR"):
        return Path(value).expanduser()
    if root is not None:
        return Path(root) / "raw" / MODELS_DATASET
    if data := os.environ.get("IFA_WW_DATA"):
        return Path(data).expanduser() / "raw" / MODELS_DATASET
    raise SystemExit(f"modèles introuvables : passer --models, ou définir IFA_MODELS_DIR ou IFA_WW_DATA (fetch {MODELS_DATASET})")


def _scale(audio: np.ndarray) -> np.ndarray:
    a = np.asarray(audio)
    if a.dtype == np.int16:
        return a.astype(np.float32)
    return a.astype(np.float32) * np.float32(INT16_SCALE)


def _n_frames(n_samples: int) -> int:
    return 0 if n_samples < MEL_FRAME else (n_samples - MEL_FRAME) // MEL_HOP + 1


def _n_embeddings(n_frames: int) -> int:
    return 0 if n_frames < MEL_FRAMES else (n_frames - MEL_FRAMES) // MEL_STEP + 1


class Embedder:
    """Mel + embedding openWakeWord (onnxruntime, CPU). `n_threads` : threads
    intra-op de chaque session (1 pour les tests et le flux ; plus pour le lot,
    0 = choix d'onnxruntime)."""

    def __init__(self, mel: Path, emb: Path, n_threads: int = 1, *, manifest: Path = DEFAULT_MANIFEST):
        pins = pinned_models(manifest)
        for path, name in ((Path(mel), MEL_FILE), (Path(emb), EMB_FILE)):
            if not path.is_file():
                raise FileNotFoundError(f"{path} absent : `python -m ifa_ww fetch {MODELS_DATASET}`")
            if (sha := sha256_file(path)) != pins[name]:
                raise ChecksumError(f"{path} : SHA-256 {sha} au lieu de {pins[name]} ({name} d'openWakeWord v0.5.1)")
        import onnxruntime as ort

        opts = ort.SessionOptions()
        opts.intra_op_num_threads = n_threads
        opts.inter_op_num_threads = 1
        opts.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
        opts.log_severity_level = 3
        self._mel_session = ort.InferenceSession(str(mel), opts, providers=["CPUExecutionProvider"])
        self._emb_session = ort.InferenceSession(str(emb), opts, providers=["CPUExecutionProvider"])
        self._mel_input = self._mel_session.get_inputs()[0].name
        self._emb_input = self._emb_session.get_inputs()[0].name
        self.n_threads = n_threads
        self._primed: np.ndarray | None = None

    @classmethod
    def from_dir(cls, directory: Path, n_threads: int = 1, *, manifest: Path = DEFAULT_MANIFEST) -> Embedder:
        return cls(Path(directory) / MEL_FILE, Path(directory) / EMB_FILE, n_threads, manifest=manifest)

    # Les deux modèles ; remplacés par un faux dans les tests.
    def _mel(self, x: np.ndarray) -> np.ndarray:
        """`[B, N]` (échelle int16) → `[B, F, 32]` (sortie brute du modèle)."""
        out = self._mel_session.run(None, {self._mel_input: x.astype(np.float32, copy=False)})[0]
        return out.reshape(x.shape[0], -1, MEL_BANDS)

    def _emb(self, w: np.ndarray) -> np.ndarray:
        """`[M, 76, 32]` → `[M, 96]`."""
        out = self._emb_session.run(None, {self._emb_input: w[..., None].astype(np.float32, copy=False)})[0]
        return out.reshape(w.shape[0], EMB_DIM)

    # --- Briques ---

    def _mel_frames(self, x: np.ndarray) -> np.ndarray:
        """Mel transformé de `[B, N]` : `[B, F, 32]`, par blocs (raccord exact :
        chaque trame ne dépend que de ses 512 échantillons)."""
        n = _n_frames(x.shape[1])
        out = np.empty((x.shape[0], n, MEL_BANDS), np.float32)
        for start in range(0, n, MEL_BLOCK_FRAMES):
            count = min(MEL_BLOCK_FRAMES, n - start)
            block = x[:, start * MEL_HOP : (start + count - 1) * MEL_HOP + MEL_FRAME]
            out[:, start : start + count] = self._mel(block)[:, :count]
        return out / np.float32(10) + np.float32(2)

    def _embed_at(self, mel: np.ndarray, starts: list[int]) -> np.ndarray:
        """Embeddings des fenêtres de 76 trames commençant à `starts` : `[B, len, 96]`."""
        b = mel.shape[0]
        out = np.empty((b, len(starts), EMB_DIM), np.float32)
        flat = [(i, j, s) for i in range(b) for j, s in enumerate(starts)]
        for k in range(0, len(flat), EMB_BATCH):
            part = flat[k : k + EMB_BATCH]
            res = self._emb(np.stack([mel[i, s : s + MEL_FRAMES] for i, _, s in part]))
            for (i, j, _), e in zip(part, res):
                out[i, j] = e
        return out

    # --- API ---

    def windows(self, clips: np.ndarray) -> np.ndarray:
        """Lot `[B, total]` → `[B, 16, 96]` : les 16 derniers embeddings."""
        x = _scale(np.atleast_2d(clips))
        mel = self._mel_frames(x)
        n_emb = _n_embeddings(mel.shape[1])
        if n_emb < WINDOW:
            raise ValueError(f"clips de {x.shape[1]} échantillons : moins de 16 embeddings (≥ {window_samples()} requis)")
        starts = [MEL_STEP * (n_emb - WINDOW + j) for j in range(WINDOW)]
        return self._embed_at(mel, starts)

    def primed_window(self) -> np.ndarray:
        """`[16, 96]` : fenêtre d'embeddings au départ du flux (amorce)."""
        if self._primed is None:
            self._primed = self.windows(priming_noise()[None])[0]
        return self._primed.copy()

    def stream(self, audio: np.ndarray) -> np.ndarray:
        """`[N, 96]`, un embedding par morceau de 1280 (sémantique de référence
        en flux, voir l'en-tête du module)."""
        x = _scale(np.asarray(audio).reshape(-1))
        n = -(-len(x) // CHUNK)
        padded = np.zeros(n * CHUNK, np.float32)
        padded[: len(x)] = x
        raw = np.zeros(CHUNK + STREAM_CONTEXT, np.float32)
        mels = np.ones((MEL_FRAMES, MEL_BANDS), np.float32)
        out = np.empty((n, EMB_DIM), np.float32)
        for k in range(n):
            raw = np.concatenate([raw[CHUNK:], padded[k * CHUNK : (k + 1) * CHUNK]])
            mel = self._mel(raw[None])[0] / np.float32(10) + np.float32(2)
            mels = np.concatenate([mels, mel])[-MEL_FRAMES:]
            out[k] = self._emb(mels[None])[0]
        return out

    def embeddings_of_audio(self, audio: np.ndarray) -> np.ndarray:
        """Tous les embeddings `[M, 96]` d'un signal (sémantique du lot : mel sur
        tout le signal, un embedding toutes les 8 trames)."""
        x = _scale(np.asarray(audio).reshape(-1))
        mel = self._mel_frames(x[None])
        n_emb = _n_embeddings(mel.shape[1])
        if n_emb == 0:
            return np.zeros((0, EMB_DIM), np.float32)
        return self._embed_at(mel, list(range(0, n_emb * MEL_STEP, MEL_STEP)))[0]

    def windows_of_audio(self, audio: np.ndarray, hop: int = CHUNK) -> np.ndarray:
        """Fenêtres glissantes `[N, 16, 96]` (sémantique du lot) d'un signal."""
        stride = _stride(hop)
        emb = self.embeddings_of_audio(audio)
        if len(emb) < WINDOW:
            return np.zeros((0, WINDOW, EMB_DIM), np.float32)
        view = np.lib.stride_tricks.sliding_window_view(emb, WINDOW, axis=0)[::stride]
        return np.ascontiguousarray(view.transpose(0, 2, 1))

    def negative_windows(self, wav: Path, hop: int = CHUNK) -> np.ndarray:
        """Fenêtres glissantes `[N, 16, 96]` d'un long fichier (WAV, FLAC, Opus,
        mp3 ; rééchantillonné à 16 kHz). Un fichier trop court n'en donne aucune."""
        _stride(hop)
        return self.windows_of_audio(augment._read_audio(Path(wav)), hop)


def _stride(hop: int) -> int:
    """Pas des fenêtres de négatifs, en embeddings."""
    if hop <= 0 or hop % CHUNK:
        raise ValueError(f"hop {hop} : multiple de {CHUNK} exigé")
    return hop // CHUNK


def _n_windows(n_emb: int, stride: int) -> int:
    return 0 if n_emb < WINDOW else (n_emb - WINDOW) // stride + 1


# --- Configuration -----------------------------------------------------------------------


@dataclass(frozen=True)
class FeatureCfg:
    """Section `features:` de `configs/<modèle>.yaml`."""

    total: int = 32000  # échantillons par fenêtre de clip (16 embeddings)
    counts: dict[str, int] = field(default_factory=lambda: {"positive": 50000, "adversarial": 50000, "speech": 50000})
    sources: dict[str, float] = field(default_factory=lambda: {"tts": 1.0})  # poids des sources de clips
    negatives: dict[str, float] = field(default_factory=dict)  # heures (train + val) par jeu
    hop: int = CHUNK  # pas des fenêtres de négatifs
    val_fraction: float = 0.05
    seed: int = 0
    batch: int = 256
    n_threads: int = 0  # threads intra-op onnxruntime (0 = tous les cœurs)
    rir_openslr: int = 3000
    rir_synthetic: int = 1000
    noises: bool = True
    babble: bool = True
    echo: bool = False  # parole de la voix d'Ifa mêlée (fa_stop)

    def __post_init__(self):
        if self.total % CHUNK or self.total < 2 * SAMPLE_RATE:
            raise ValueError(f"features.total {self.total} : multiple de {CHUNK} et ≥ {2 * SAMPLE_RATE} exigé")
        if unknown := set(self.counts) - set(KINDS):
            raise ValueError(f"features.counts : genres inconnus {sorted(unknown)} (attendu : {KINDS})")
        if any(int(n) < 0 for n in self.counts.values()) or any(h < 0 for h in self.negatives.values()):
            raise ValueError("features : comptes et heures positifs exigés")
        if self.hop <= 0 or self.hop % CHUNK:
            raise ValueError(f"features.hop {self.hop} : multiple de {CHUNK} exigé")
        if not 0 < self.val_fraction < 0.5:
            raise ValueError(f"features.val_fraction {self.val_fraction} hors de ]0 ; 0,5[")
        if self.batch <= 0 or self.n_threads < 0:
            raise ValueError("features.batch > 0 et n_threads ≥ 0 exigés")


def load_feature_cfg(path: Path) -> tuple[str, FeatureCfg]:
    """Lit `model` et la section `features` d'une config YAML (les autres
    sections, entraînement et évaluation, sont lues par leurs étapes)."""
    import yaml

    doc = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    if not isinstance(doc, dict) or doc.get("model") not in MODELS:
        raise ValueError(f"{path} : `model` doit valoir l'un de {MODELS}")
    section = doc.get("features") or {}
    if not isinstance(section, dict):
        raise ValueError(f"{path} : `features` doit être une table")
    if unknown := set(section) - {f.name for f in fields(FeatureCfg)}:
        raise ValueError(f"{path} : clés inconnues dans `features` : {sorted(unknown)}")
    return doc["model"], FeatureCfg(**section)


# --- Répartition train / val ------------------------------------------------------------------


def is_val(name: str, fraction: float) -> bool:
    """Is the speaker key `name` (see `negative_speaker`, clip voice ids) on the
    validation side? Depends on the key only (not the seed or the order): a
    speaker never changes side."""
    h = int.from_bytes(hashlib.sha256(f"ifa-ww-val:{name}".encode()).digest()[:8], "big")
    return h < fraction * 2.0**64


def _order(names: list[str], seed: int) -> list[str]:
    return sorted(names, key=lambda n: hashlib.sha256(f"{seed}:{n}".encode()).hexdigest())


def negative_speaker(ds_id: str, rel: str, cv_clients: dict[str, str]) -> str:
    """Speaker key of a negative file (`rel`: path relative to the data root), so
    that no speaker is on both sides: Common Voice → hashed `client_id`, MLS /
    LibriSpeech → speaker folder; sources without speakers (noise) → the file."""
    parts = rel.split("/")
    if ds_id == "common_voice_fr":
        return augment.cv_speaker(cv_clients[parts[-1]])
    anchor = {"mls_fr": "audio", "librispeech_360": "train-clean-360"}.get(ds_id)
    if anchor in parts and parts.index(anchor) + 2 < len(parts):
        return f"{ds_id}:{parts[parts.index(anchor) + 1]}"
    return rel


def _cv_clients(root: Path) -> dict[str, str]:
    """Common Voice clip file name → `client_id` (`train.tsv`)."""
    base = augment._cv_dir(Path(root) / "raw" / "common_voice_fr")
    return {r["path"]: r["client_id"] for r in augment._read_tsv(base / "train.tsv")}


def _seed(seed: int, *keys: str) -> int:
    return int.from_bytes(hashlib.sha256(":".join([str(seed), *keys]).encode()).digest()[:8], "big")


# --- Entrées de build_features ------------------------------------------------------------------


def _clip_inputs(root: Path, model: str, kind: str, sources: dict[str, float]) -> list[tuple[str, Path, float, str]]:
    """Clips du split `train` (jamais `test`) : (nom stable, chemin, poids, voix)."""
    base = Path(root) / "clips" / model / kind / "train"
    out = []
    for row in load_clip_index(root, model, kind, "train", sources):
        if not augment._CLIP_NAME.match(str(row["file"])):
            raise ValueError(f"{base / row['source']} : nom de clip invalide {row['file']!r}")
        out.append((f"clips/{model}/{kind}/{row['path']}", base / row["path"], float(row["weight"]), str(row["voice"])))
    return out


def _test_speakers(root: Path, voices_path: Path) -> set[str]:
    """Locuteurs réels (`source_speaker`) des voix de test, Chatterbox comprises."""
    paths = [voices_path, Path(root) / "voices.chatterbox.json"]
    return {v.source_speaker for p in paths if p.is_file() for v in load_voices(p) if v.split == "test" and v.source_speaker}


def _junk(name: str) -> bool:
    """Fichiers et dossiers cachés, métadonnées macOS (`._x`, `__MACOSX/`)."""
    return name.startswith(".") or name == "__MACOSX"


def _bounded(raw: Path, pattern: str, depth: int = 3) -> list[Path]:
    for d in range(depth + 1):
        found = (p for p in raw.glob("/".join(["*"] * d + [pattern])) if p.is_dir())
        if found := sorted(p for p in found if not any(_junk(part) for part in p.relative_to(raw).parts)):
            return found
    return []


def _audio_files(base: Path) -> list[Path]:
    out = []
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = sorted(d for d in dirnames if not _junk(d))
        out += [Path(dirpath) / f for f in sorted(filenames) if not _junk(f) and f.lower().endswith(AUDIO_SUFFIXES)]
    return out


def _mls_train(raw: Path, test_speakers: set[str]) -> list[Path]:
    """MLS : `train/audio/<locuteur>/…` seulement ; locuteurs de `dev`/`test`
    et locuteurs des voix Piper de test exclus."""
    trains = _bounded(raw, "train")
    if not trains:
        raise FileNotFoundError(f"mls_fr : aucun dossier train/ sous {raw} (archive non extraite ?)")
    out = []
    for train in trains:
        test_dir = train.parent / "test" / "audio"
        if not test_dir.is_dir():
            raise FileNotFoundError(f"{test_dir} absent : impossible d'exclure les locuteurs de test de MLS")
        held = {p.name for split in ("test", "dev") for p in (train.parent / split / "audio").glob("*") if p.is_dir()}
        held |= {s.split(":", 1)[1] for s in test_speakers if s.startswith("mls:")}
        for spk in sorted(p for p in (train / "audio").glob("*") if p.is_dir() and not _junk(p.name)):
            if spk.name not in held:
                out += _audio_files(spk)
    return out


def _librispeech_360(raw: Path) -> list[Path]:
    dirs = _bounded(raw, "train-clean-360")
    if not dirs:
        raise FileNotFoundError(f"librispeech_360 : train-clean-360/ introuvable sous {raw} (archive non extraite ?)")
    return [p for d in dirs for p in _audio_files(d)]


def negative_inputs(
    ds_id: str,
    root: Path,
    manifest: Path = DEFAULT_MANIFEST,
    voices_path: Path = DEFAULT_VOICES,
) -> list[Path]:
    """Fichiers d'un jeu de négatifs admis à l'entraînement. Refuse (en le
    nommant) un jeu `use: "eval"` ou non commercial ; n'inclut jamais un split
    de test ni un locuteur de test."""
    datasets = {d.id: d for d in load_manifest(manifest)}
    check_training_sources(list(datasets.values()))
    ds = datasets.get(ds_id)
    if ds is None:
        raise ValueError(f"négatifs : jeu inconnu {ds_id!r}")
    if ds.use != "train" or not ds.commercial_ok:
        raise LicenseError(f"{ds.id} ({ds.license}, use={ds.use}) : réservé à l'évaluation, refusé comme négatif d'entraînement")
    raw = Path(root) / "raw" / ds.id
    test_speakers = _test_speakers(root, voices_path)
    if ds.id == "common_voice_fr":
        return training_babble(root, manifest, exclude_speakers=test_speakers, limit=sys.maxsize)
    if ds.id == "mls_fr":
        return _mls_train(raw, test_speakers)
    if ds.id == "librispeech_360":
        return _librispeech_360(raw)
    if ds.clip_filter is not None:
        rels = sorted(allowed_clips(ds, root))
        if ds.clip_filter == "fsd50k":  # `eval_audio` : évaluation seulement
            rels = [r for r in rels if r.startswith("FSD50K.dev_audio/")]
        return [raw / r for r in rels if (raw / r).is_file()]
    raise ValueError(f"{ds.id} n'est pas une source de négatifs (attendu : parole ou bruits longs)")


# --- Écriture des .npy -------------------------------------------------------------------------

_NPY_HEADER = 128


class _NpyWriter:
    """`.npy` float16 `[N, *row]` (fenêtres `[16, 96]` par défaut, embeddings
    `[96]` pour les négatifs) écrit par morceaux (N inconnu d'avance) : en-tête
    réservé, réécrit à la fin avec la forme finale."""

    def __init__(self, path: Path, row: tuple[int, ...] = (WINDOW, EMB_DIM)):
        self.path = Path(path)
        self.row = tuple(row)
        self.n = 0
        self._f = open(self.path, "wb")
        self._f.write(b"\0" * _NPY_HEADER)

    def append(self, rows: np.ndarray) -> None:
        if rows.shape[1:] != self.row:
            raise ValueError(f"{self.path.name} : lignes {rows.shape[1:]} au lieu de {self.row}")
        if len(rows):
            np.ascontiguousarray(rows, dtype="<f2").tofile(self._f)
            self.n += len(rows)

    def close(self) -> None:
        header = repr({"descr": "<f2", "fortran_order": False, "shape": (self.n, *self.row)}).encode("latin1")
        body = header.ljust(_NPY_HEADER - 10 - 1) + b"\n"
        self._f.seek(0)
        self._f.write(b"\x93NUMPY\x01\x00" + len(body).to_bytes(2, "little") + body)
        self._f.close()


# --- build_features -----------------------------------------------------------------------------


def _augmenter_sources(cfg: FeatureCfg, root: Path, manifest: Path, voices_path: Path) -> dict:
    rirs = load_rirs(root, cfg.rir_synthetic, cfg.seed, n_openslr=cfg.rir_openslr, manifest=manifest) if (
        cfg.rir_openslr or cfg.rir_synthetic
    ) else []
    return {
        "rirs": rirs,
        "noises": training_noises(root, manifest) if cfg.noises else [],
        "babble": training_babble(root, manifest, exclude_speakers=_test_speakers(root, voices_path), seed=cfg.seed)
        if cfg.babble
        else [],
        "echo": training_echo(root, manifest, voices_path) if cfg.echo else [],
    }


def _clip_windows(
    embedder: Embedder,
    items: list[tuple[str, Path, float, str]],
    n: int,
    cfg: FeatureCfg,
    aug: Augmenter,
    rng: np.random.Generator,
    writer: _NpyWriter,
) -> list[str]:
    """`n` fenêtres : clip tiré selon les poids, placé en fin de fenêtre, augmenté."""
    if n and not items:
        raise FileNotFoundError(f"aucun clip pour {writer.path.stem}")
    used: set[str] = set()
    p = np.array([it[2] for it in items], np.float64)
    p = p / p.sum() if n else p
    batch: list[np.ndarray] = []
    for _ in range(n):
        name, path, *_ = items[int(rng.choice(len(items), p=p))]
        used.add(name)
        clip = augment._read_audio(path)
        batch.append(aug.apply(place_in_window(clip, cfg.total, rng=rng)))
        if len(batch) == cfg.batch:
            writer.append(embedder.windows(np.stack(batch)))
            batch = []
    if batch:
        writer.append(embedder.windows(np.stack(batch)))
    return sorted(used)


def _negatives(
    embedder: Embedder,
    cfg: FeatureCfg,
    root: Path,
    inputs: dict[str, list[Path]],
    writers: dict[str, _NpyWriter],
) -> tuple[dict, dict[str, list[str]], dict[str, list[int]]]:
    """Embeddings de négatifs, jeu par jeu, jusqu'au budget d'heures de chaque
    côté (train / val, fichier par fichier). Heures = fenêtres × pas : ce que
    voit réellement le classifieur. Rend aussi les décalages par fichier."""
    stats: dict[str, dict] = {}
    files: dict[str, list[str]] = {"train": [], "val": []}
    offsets: dict[str, list[int]] = {"train": [0], "val": [0]}
    stride = _stride(cfg.hop)
    root = Path(root)
    for ds_id, paths in inputs.items():
        hours = cfg.negatives[ds_id]
        by_name = {p.relative_to(root).as_posix(): p for p in paths}
        cv_clients = _cv_clients(root) if ds_id == "common_voice_fr" and paths else {}
        budget = {"train": hours * (1 - cfg.val_fraction) * 3600, "val": hours * cfg.val_fraction * 3600}
        done = {"train": 0.0, "val": 0.0}
        count = {"train": 0, "val": 0}
        for name in _order(list(by_name), cfg.seed):
            split = "val" if is_val(negative_speaker(ds_id, name, cv_clients), cfg.val_fraction) else "train"
            if done[split] >= budget[split]:
                if all(done[s] >= budget[s] for s in SPLITS):
                    break
                continue
            emb = embedder.embeddings_of_audio(augment._read_audio(by_name[name]))
            n_win = _n_windows(len(emb), stride)
            if not n_win:
                continue
            writers[split].append(emb)
            offsets[split].append(offsets[split][-1] + len(emb))
            done[split] += n_win * cfg.hop / SAMPLE_RATE
            count[split] += n_win
            files[split].append(name)
        if not by_name:
            log.warning("%s : aucun fichier de négatifs", ds_id)
        stats[ds_id] = {f"{s}_hours": round(done[s] / 3600, 6) for s in SPLITS} | {
            f"{s}_windows": count[s] for s in SPLITS
        }
    return stats, files, offsets


def build_features(
    model: str,
    cfg: FeatureCfg,
    root: Path,
    *,
    embedder: Embedder | None = None,
    manifest: Path = DEFAULT_MANIFEST,
    voices_path: Path = DEFAULT_VOICES,
) -> Path:
    """Écrit `<root>/features/<model>/{positive,adversarial,speech}_{train,val}.npy`
    (float16 `[N, 16, 96]`, lisibles en memmap), `negative_{train,val}_emb.npy`
    (float16 `[M, 96]`, embeddings des fichiers bout à bout) avec
    `negative_{train,val}_offsets.npy` (int64 `[F + 1]`, début de chaque
    fichier), et `meta.json` ; rend le dossier. Lecture : `load_negative_set`.

    Entrées : clips `clips/<model>/<kind>/train/` (le split `test` n'est jamais
    lu), négatifs `cfg.negatives` (sources `use: "train"` seulement). Validation
    (`val_fraction`) drawn per speaker with `is_val` (clips: voice id; negatives:
    `negative_speaker`)."""
    if model not in MODELS:
        raise ValueError(f"modèle {model!r} (attendu : {MODELS})")
    root = Path(root)
    check_training_sources(load_manifest(manifest))
    # Entrées résolues d'abord : une source refusée arrête tout avant le calcul.
    negatives = {ds_id: negative_inputs(ds_id, root, manifest, voices_path) for ds_id in sorted(cfg.negatives)}
    if embedder is None:
        embedder = Embedder.from_dir(root / "raw" / MODELS_DATASET, cfg.n_threads, manifest=manifest)

    final = root / "features" / model
    work = root / "features" / f".{model}.tmp"
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    sources = _augmenter_sources(cfg, root, manifest, voices_path)
    counts: dict[str, int] = {}
    files: dict[str, list[str]] = {}
    for kind in KINDS:
        n = int(cfg.counts.get(kind, 0))
        items = _clip_inputs(root, model, kind, cfg.sources) if n else []
        n_val = round(n * cfg.val_fraction)
        for split, n_split in (("train", n - n_val), ("val", n_val)):
            chosen = [it for it in items if is_val(it[3], cfg.val_fraction) == (split == "val")]
            if n_split and not chosen:
                raise FileNotFoundError(f"{model}/{kind} : aucun clip côté {split} (trop peu de clips ?)")
            aug = Augmenter(sources["rirs"], sources["noises"], _seed(cfg.seed, kind, split), augment.AugCfg(),
                            babble=sources["babble"], echo=sources["echo"])
            rng = np.random.default_rng(_seed(cfg.seed, "draw", kind, split))
            writer = _NpyWriter(work / f"{kind}_{split}.npy")
            try:
                files[f"{kind}_{split}"] = _clip_windows(embedder, chosen, n_split, cfg, aug, rng, writer)
            finally:
                writer.close()
            counts[f"{kind}_{split}"] = writer.n

    writers = {s: _NpyWriter(work / f"negative_{s}_emb.npy", (EMB_DIM,)) for s in SPLITS}
    try:
        neg_stats, neg_files, neg_offsets = _negatives(embedder, cfg, root, negatives, writers)
    finally:
        for w in writers.values():
            w.close()
    for s in SPLITS:
        np.save(work / f"negative_{s}_offsets.npy", np.asarray(neg_offsets[s], np.int64))
        counts[f"negative_{s}"] = sum(v[f"{s}_windows"] for v in neg_stats.values())
        counts[f"negative_{s}_embeddings"] = writers[s].n
        files[f"negative_{s}"] = neg_files[s]

    meta = {
        "model": model,
        "features": FEATURES_ID,
        "priming": PRIMING,
        "models": pinned_models(manifest),
        "manifest_sha256": sha256_file(manifest),
        "config": asdict(cfg),
        "window": [WINDOW, EMB_DIM],
        "dtype": "float16",
        "counts": counts,
        "negative_hours": {s: round(counts[f"negative_{s}"] * cfg.hop / SAMPLE_RATE / 3600, 6) for s in SPLITS},
        "negatives": neg_stats,
        "files": files,
    }
    (work / "meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    shutil.rmtree(final, ignore_errors=True)
    work.replace(final)
    return final


# --- Lecture des négatifs -------------------------------------------------------------------------


class NegativeSet:
    """Fenêtres de négatifs refaites à la lecture depuis les embeddings par
    fichier : la fenêtre `i` = 16 embeddings consécutifs d'un même fichier, au
    pas `hop` (une fenêtre ne chevauche jamais deux fichiers)."""

    def __init__(self, emb: np.ndarray, offsets: np.ndarray, hop: int):
        offsets = np.asarray(offsets, np.int64)
        if offsets.ndim != 1 or offsets[0] != 0 or offsets[-1] != len(emb) or np.any(np.diff(offsets) < 0):
            raise ValueError("négatifs : décalages incohérents avec les embeddings")
        if emb.ndim != 2 or emb.shape[1] != EMB_DIM:
            raise ValueError(f"négatifs : embeddings de forme {emb.shape} au lieu de [M, {EMB_DIM}]")
        self.emb = emb
        self.offsets = offsets
        self.hop = hop
        stride = _stride(hop)
        per_file = np.array([_n_windows(int(n), stride) for n in np.diff(offsets)], np.int64)
        #: début de la fenêtre `i` dans `emb`
        self.starts = np.concatenate(
            [offsets[f] + stride * np.arange(n, dtype=np.int64) for f, n in enumerate(per_file)] or [np.zeros(0, np.int64)]
        )
        #: fenêtres du fichier `f` : `window_offsets[f]:window_offsets[f + 1]`
        self.window_offsets = np.concatenate([[0], np.cumsum(per_file)]).astype(np.int64)

    def __len__(self) -> int:
        return len(self.starts)

    @property
    def hours(self) -> float:
        """Heures couvertes : fenêtres × pas."""
        return len(self) * self.hop / SAMPLE_RATE / 3600

    def windows(self, idx: np.ndarray) -> np.ndarray:
        """Fenêtres `idx` : `[len(idx), 16, 96]` float32."""
        rows = self.starts[np.asarray(idx, np.int64)][:, None] + np.arange(WINDOW)
        order = np.argsort(rows[:, 0], kind="stable")  # lecture memmap dans l'ordre du fichier
        out = np.empty((len(rows), WINDOW, EMB_DIM), np.float32)
        out[order] = self.emb[rows[order].reshape(-1)].reshape(-1, WINDOW, EMB_DIM)
        return out


def load_negative_set(features_dir: Path, split: str) -> NegativeSet:
    """Négatifs `train` ou `val` d'un dossier `features/<model>/` (memmap)."""
    if split not in SPLITS:
        raise ValueError(f"split {split!r} (attendu : {SPLITS})")
    features_dir = Path(features_dir)
    meta = json.loads((features_dir / "meta.json").read_text(encoding="utf-8"))
    emb = np.load(features_dir / f"negative_{split}_emb.npy", mmap_mode="r")
    offsets = np.load(features_dir / f"negative_{split}_offsets.npy")
    return NegativeSet(emb, offsets, int(meta["config"]["hop"]))


# --- « Golden » -----------------------------------------------------------------------------------


def golden(wav: Path, out: Path, *, embedder: Embedder | None = None, models: Path | None = None) -> None:
    """Embeddings en flux d'un WAV 16 kHz mono 16 bits, pour le test de parité
    Rust (`OwwWake`) : JSON `{sha256_wav, priming, embeddings, …}`."""
    from scipy.io import wavfile

    wav = Path(wav)
    rate, data = wavfile.read(wav)
    if rate != SAMPLE_RATE or data.ndim != 1 or data.dtype != np.int16:
        raise ValueError(f"{wav} : WAV 16 kHz mono 16 bits exigé (lu : {rate} Hz, forme {data.shape}, {data.dtype})")
    if embedder is None:
        embedder = Embedder.from_dir(models or models_dir(), 1)
    as_list = lambda a: [[float(f"{v:.9g}") for v in row] for row in a.tolist()]  # noqa: E731 (float32 exact)
    doc = {
        "sha256_wav": sha256_file(wav),
        "priming": PRIMING,
        "features": FEATURES_ID,
        "chunk": CHUNK,
        "primed_window": as_list(embedder.primed_window()),
        "embeddings": as_list(embedder.stream(data)),
    }
    out = Path(out)
    tmp = out.with_name(out.name + ".tmp")
    tmp.write_text(json.dumps(doc) + "\n", encoding="utf-8")
    tmp.replace(out)
