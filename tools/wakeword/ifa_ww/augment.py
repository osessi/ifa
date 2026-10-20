"""Augmentation des clips : réverbération, bruit, volume, champ lointain, et
placement dans la fenêtre du modèle.

Ordre d'emploi : `place_in_window` sur le clip propre (la fin de la phrase
tombe juste avant la fin de la fenêtre), puis `Augmenter.apply` sur la fenêtre.

Sources, toutes sous le contrôle de licence de `datasets.json` :
- RIR : OpenSLR 26 (Apache-2.0), lues directement dans l'archive vérifiée
  (aucune extraction sur disque), et RIR synthétiques `pyroomacoustics` (MIT).
- Bruits : FSD50K (clips CC0 / CC BY du split `dev` ; `eval` reste réservé à
  l'évaluation) et MUSAN `noise/`, toujours via `allowed_clips`
  (`training_noises`) ; bruit rose généré ; babble (3 à 6 clips de Common
  Voice FR mélangés) ; pour `fa_stop`, parole Kokoro mêlée en écho résiduel.

Déterministe : un même `seed` et la même suite d'appels donnent les mêmes
octets.
"""

from __future__ import annotations

import csv
import hashlib
import io
import json
import logging
import re
import zipfile
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

import numpy as np
from scipy.io import wavfile
from scipy.signal import butter, fftconvolve, sosfiltfilt

from .fetch import ChecksumError, sha256_file
from .filters import allowed_clips
from .manifest import Dataset, LicenseError, check_training_sources, load_manifest
from .phrases import normalize
from .synth import SAMPLE_RATE, load_voices, resample

log = logging.getLogger(__name__)

_HERE = Path(__file__).resolve().parent.parent
DEFAULT_MANIFEST = _HERE / "datasets.json"
DEFAULT_VOICES = _HERE / "voices.json"

CHUNK = 1280  # 80 ms : pas des caractéristiques openWakeWord
MIN_WINDOW = 2 * SAMPLE_RATE
END_JITTER = round(0.2 * SAMPLE_RATE)

RIR_DATASET = "openslr26_sim_rir"
RIR_ARCHIVE = "sim_rir_16k.zip"
N_OPENSLR = 3000
MAX_RIR = SAMPLE_RATE  # RIR tronquées à 1 s après le son direct
RIR_LEAD = 32  # échantillons gardés avant le son direct (filtre de retard fractionnaire)
MAX_RIR_MEMBER_BYTES = 1 << 20  # un membre plus gros n'est jamais décompressé
# Pièces synthétiques.
ROOM_SIDE_M = (3.0, 8.0)
ROOM_HEIGHT_M = (2.4, 3.5)
RT60_S = (0.2, 0.9)
SOURCE_MIC_M = (0.5, 5.0)
WALL_MARGIN_M = 0.3
MAX_IMAGE_ORDER = 30  # borne le temps de calcul ; la queue est alors prolongée
SPEED_OF_SOUND = 343.0
TAIL_MIN_MATCH_S = 0.03
TAIL_FADE = SAMPLE_RATE // 50  # 20 ms

# Fond sonore (jamais de zéros numériques) : niveau RMS relatif à la crête de la parole.
FLOOR_DB = (-65.0, -50.0)
BACKGROUND_DB = (-60.0, -45.0)
SILENT_RMS = 1e-4
_ACTIVE_FRAME = SAMPLE_RATE // 50  # 20 ms
_ACTIVE_DB = -40.0
_PEAK_MAX = 0.99
_LOAD_CACHE = 512


@dataclass(frozen=True)
class AugCfg:
    p_rir: float = 0.6
    snr_db: tuple[float, float] = (-5.0, 30.0)
    p_noise: float = 0.8
    # Crête de la parole (dBFS) après augmentation.
    gain_dbfs: tuple[float, float] = (-35.0, -3.0)
    # Micro bon marché ou lointain : passe-haut 60–300 Hz, passe-bas 3,4–6 kHz.
    p_bandlimit: float = 0.3
    p_babble: float = 0.2
    # Part des bruits tirés en bruit rose plutôt que dans les fichiers.
    p_pink: float = 0.15
    # `fa_stop` : écho résiduel de la voix d'Ifa (rapport parole / écho en dB).
    p_echo: float = 0.5
    echo_db: tuple[float, float] = (-6.0, 6.0)


# --- Signal --------------------------------------------------------------------


def _active_power(x: np.ndarray) -> float:
    """Puissance moyenne des trames de 20 ms à moins de 40 dB de la plus forte."""
    n = len(x) // _ACTIVE_FRAME
    if n == 0:
        return float(np.mean(x**2)) if len(x) else 0.0
    energy = np.mean(x[: n * _ACTIVE_FRAME].reshape(n, _ACTIVE_FRAME) ** 2, axis=1)
    top = energy.max()
    if top == 0:
        return 0.0
    return float(energy[energy >= top * 10 ** (_ACTIVE_DB / 10)].mean())


def scale_to_snr(speech: np.ndarray, noise: np.ndarray, snr_db: float) -> np.ndarray:
    """Rend `noise` mis à l'échelle pour que parole / bruit = `snr_db` (puissance
    active de la parole, puissance moyenne du bruit)."""
    p_s = _active_power(np.asarray(speech, np.float64))
    noise = np.asarray(noise, np.float64)
    p_n = float(np.mean(noise**2)) if len(noise) else 0.0
    if p_s == 0 or p_n == 0:
        return np.zeros_like(noise)
    return noise * np.sqrt(p_s / (p_n * 10 ** (snr_db / 10)))


def pink_noise(n: int, rng: np.random.Generator) -> np.ndarray:
    """Bruit rose (1/f) de RMS 1."""
    if n == 0:
        return np.zeros(0)
    spec = np.fft.rfft(rng.standard_normal(n))
    f = np.arange(len(spec), dtype=np.float64)
    f[0] = 1.0
    x = np.fft.irfft(spec / np.sqrt(f), n)
    rms = np.sqrt(np.mean(x**2))
    return x / rms if rms > 0 else x


def _peak(x: np.ndarray) -> float:
    return float(np.max(np.abs(x))) if len(x) else 0.0


def _bandlimit_filters(rng: np.random.Generator) -> tuple[np.ndarray, np.ndarray]:
    hp = butter(2, rng.uniform(60.0, 300.0), btype="highpass", fs=SAMPLE_RATE, output="sos")
    lp = butter(6, rng.uniform(3400.0, 6000.0), btype="lowpass", fs=SAMPLE_RATE, output="sos")
    return hp, lp


def _filter(x: np.ndarray, sos: tuple[np.ndarray, np.ndarray]) -> np.ndarray:
    # Filtrage aller-retour : phase nulle, la fin de la phrase ne bouge pas.
    if len(x) < 200:
        return x
    for s in sos:
        x = sosfiltfilt(s, x)
    return x


def _reverb(x: np.ndarray, rir: np.ndarray) -> np.ndarray:
    """Convolution alignée sur le son direct, même longueur que `x`."""
    lead = int(np.argmax(np.abs(rir)))
    return fftconvolve(x, rir)[lead : lead + len(x)]


# --- Placement dans la fenêtre ---------------------------------------------------


def place_in_window(
    clip: np.ndarray,
    total: int,
    end_jitter: int = END_JITTER,
    rng: np.random.Generator | None = None,
) -> np.ndarray:
    """Place `clip` dans une fenêtre de `total` échantillons : sa fin tombe entre
    0 et `end_jitter` échantillons avant la fin (comme l'entraînement
    openWakeWord). Un clip trop long perd son début. Toute la fenêtre reçoit un
    fond de bruit rose faible : jamais de zéros numériques."""
    if rng is None:
        raise ValueError("place_in_window : `rng` est requis (déterminisme)")
    if total % CHUNK or total < MIN_WINDOW:
        raise ValueError(f"fenêtre de {total} échantillons : multiple de {CHUNK} et ≥ {MIN_WINDOW} exigé")
    if not 0 <= end_jitter < total:
        raise ValueError(f"end_jitter {end_jitter} hors de [0, {total})")
    clip = np.asarray(clip, np.float64)
    end = total - int(rng.integers(0, end_jitter + 1))
    part = clip[-end:] if len(clip) > end else clip
    peak = _peak(part)
    level = (peak if peak > 0 else 1.0) * 10 ** (rng.uniform(*BACKGROUND_DB) / 20)
    out = level * pink_noise(total, rng)
    out[end - len(part) : end] += part
    return out.astype(np.float32)


# --- Lecture des fichiers ------------------------------------------------------------


def _to_float(data: np.ndarray) -> np.ndarray:
    if data.dtype == np.uint8:
        x = (data.astype(np.float64) - 128) / 128
    elif np.issubdtype(data.dtype, np.integer):
        x = data.astype(np.float64) / -float(np.iinfo(data.dtype).min)
    else:
        x = data.astype(np.float64)
    return x.mean(axis=1) if x.ndim == 2 else x


def _read_wav(source) -> np.ndarray:
    rate, data = wavfile.read(source)
    return resample(_to_float(data), rate).astype(np.float64)


def _read_audio(path: Path) -> np.ndarray:
    """WAV (scipy) ou mp3 de Common Voice (soundfile / libsndfile ≥ 1.1)."""
    if path.suffix.lower() == ".wav":
        return _read_wav(path)
    import soundfile as sf

    data, rate = sf.read(str(path), dtype="float64", always_2d=True)
    return resample(data.mean(axis=1), rate).astype(np.float64)


# --- RIR ---------------------------------------------------------------------------


def _normalize_rir(rir: np.ndarray) -> np.ndarray | None:
    rir = np.asarray(rir, np.float64)
    if _peak(rir) == 0:
        return None
    start = max(0, int(np.argmax(np.abs(rir))) - RIR_LEAD)
    rir = rir[start : start + MAX_RIR]
    return (rir / _peak(rir)).astype(np.float32)


def _draw_room(rng: np.random.Generator) -> tuple[np.ndarray, float, np.ndarray, np.ndarray]:
    """Tire une pièce (dimensions, RT60, source, micro) réalisable."""
    import pyroomacoustics as pra

    for _ in range(1000):
        dims = np.array([rng.uniform(*ROOM_SIDE_M), rng.uniform(*ROOM_SIDE_M), rng.uniform(*ROOM_HEIGHT_M)])
        rt60 = float(rng.uniform(*RT60_S))
        dist = rng.uniform(*SOURCE_MIC_M)
        mic = WALL_MARGIN_M + rng.uniform(0, 1, 3) * (dims - 2 * WALL_MARGIN_M)
        az, el = rng.uniform(0, 2 * np.pi), rng.uniform(-0.3, 0.3)
        src = mic + dist * np.array([np.cos(el) * np.cos(az), np.cos(el) * np.sin(az), np.sin(el)])
        if np.any(src < WALL_MARGIN_M) or np.any(src > dims - WALL_MARGIN_M):
            continue
        try:
            pra.inverse_sabine(rt60, dims)
        except ValueError:
            continue  # RT60 inatteignable pour cette pièce
        return dims, rt60, src, mic
    raise RuntimeError("aucune pièce synthétique valide après 1000 tirages")


def _extend_tail(rir: np.ndarray, rt60: float, t_match: int, rng: np.random.Generator) -> np.ndarray:
    """Prolonge une RIR dont l'ordre des images a été borné : à partir de
    `t_match` échantillons après le son direct (zone où la méthode des images
    est encore complète), fondu enchaîné de 20 ms vers un bruit gaussien
    décroissant à la pente du RT60 visé (−60 dB en `rt60`), de même niveau."""
    direct = int(np.argmax(np.abs(rir)))
    rir = np.pad(rir, (0, max(0, direct + MAX_RIR - len(rir))))[: direct + MAX_RIR]
    center, half = direct + t_match, TAIL_FADE // 2
    level = np.sqrt(np.mean(rir[center - half : center + half] ** 2))
    t = np.arange(len(rir), dtype=np.float64) - center
    tail = rng.standard_normal(len(rir)) * level * np.exp(-np.log(1000.0) * t / (rt60 * SAMPLE_RATE))
    ramp = np.clip((t + half) / TAIL_FADE, 0.0, 1.0)
    return rir * (1 - ramp) + tail * ramp


def synthetic_rir(dims, rt60: float, src, mic, rng: np.random.Generator) -> np.ndarray:
    """RIR `pyroomacoustics` (méthode des images, absorption de Sabine pour
    `rt60`). Si l'ordre des images doit être borné (`MAX_IMAGE_ORDER`), la
    queue est prolongée par `_extend_tail` pour garder le RT60 visé."""
    import pyroomacoustics as pra

    dims = np.asarray(dims, np.float64)
    absorption, full_order = pra.inverse_sabine(rt60, dims)
    order = min(full_order, MAX_IMAGE_ORDER)
    room = pra.ShoeBox(dims, fs=SAMPLE_RATE, materials=pra.Material(absorption), max_order=order)
    room.add_source(np.asarray(src, np.float64))
    room.add_microphone(np.asarray(mic, np.float64))
    room.compute_rir()
    rir = np.asarray(room.rir[0][0], np.float64)
    if order < full_order:
        # Les images d'ordre ≤ `order` couvrent au moins `order × plus petit côté` de trajet.
        complete_s = order * float(dims.min()) / SPEED_OF_SOUND
        t_match = max(round(TAIL_MIN_MATCH_S * SAMPLE_RATE), round(0.5 * complete_s * SAMPLE_RATE))
        rir = _extend_tail(rir, rt60, t_match, rng)
    out = _normalize_rir(rir)
    if out is None:
        raise RuntimeError("RIR synthétique nulle")
    return out


def _synthetic_rir(rng: np.random.Generator) -> np.ndarray:
    dims, rt60, src, mic = _draw_room(rng)
    return synthetic_rir(dims, rt60, src, mic, rng)


def _rir_source(datasets: list[Dataset], root: Path) -> Path:
    """Archive OpenSLR 26 après contrôle de licence et de l'empreinte épinglée."""
    ds = _training_source(datasets, RIR_DATASET)
    path = Path(root) / "raw" / ds.id / RIR_ARCHIVE
    if not path.is_file():
        raise FileNotFoundError(f"{path} absent : `python -m ifa_ww fetch {RIR_DATASET}`")
    expected = ds.sha256.get(RIR_ARCHIVE)
    if expected is None:
        raise ChecksumError(f"{ds.id}/{RIR_ARCHIVE} : aucun SHA-256 épinglé")
    if (actual := sha256_file(path)) != expected:
        raise ChecksumError(f"{ds.id}/{RIR_ARCHIVE} : SHA-256 {actual} au lieu de {expected}")
    return path


def _openslr_rirs(archive: Path, n: int, rng: np.random.Generator) -> list[np.ndarray]:
    """Lit `n` RIR tirées au hasard dans l'archive, en mémoire : rien n'est écrit
    sur disque, et la taille décompressée de chaque membre est bornée."""
    rirs: list[np.ndarray] = []
    with zipfile.ZipFile(archive) as z:
        members = sorted(
            (i for i in z.infolist() if not i.is_dir() and i.filename.lower().endswith(".wav")),
            key=lambda i: i.filename,
        )
        for k in rng.permutation(len(members)):
            if len(rirs) == n:
                break
            info = members[k]
            if info.file_size > MAX_RIR_MEMBER_BYTES:
                log.warning("%s : membre trop gros (%d octets), ignoré", info.filename, info.file_size)
                continue
            with z.open(info) as f:
                data = f.read(MAX_RIR_MEMBER_BYTES + 1)
            if len(data) > MAX_RIR_MEMBER_BYTES:
                log.warning("%s : membre trop gros une fois décompressé, ignoré", info.filename)
                continue
            try:
                rir = _normalize_rir(_read_wav(io.BytesIO(data)))
            except ValueError as e:
                log.warning("%s : WAV illisible (%s), ignoré", info.filename, e)
                continue
            if rir is not None:
                rirs.append(rir)
    if len(rirs) < n:
        log.warning("%s : %d RIR lues sur %d demandées", archive.name, len(rirs), n)
    return rirs


def load_rirs(
    root: Path,
    n_synthetic: int,
    seed: int,
    *,
    n_openslr: int = N_OPENSLR,
    manifest: Path = DEFAULT_MANIFEST,
) -> list[np.ndarray]:
    """`n_openslr` RIR d'OpenSLR 26 (`<root>/raw/openslr26_sim_rir/`, licence et
    SHA-256 contrôlés) puis `n_synthetic` RIR `pyroomacoustics` (pièces 3–8 m,
    RT60 0,2–0,9 s, source à 0,5–5 m du micro). Chaque RIR commence au son
    direct (à `RIR_LEAD` échantillons près), dure au plus 1 s, crête 1."""
    rng = np.random.default_rng(seed)
    rirs: list[np.ndarray] = []
    if n_openslr > 0:
        archive = _rir_source(load_manifest(manifest), Path(root))
        rirs += _openslr_rirs(archive, n_openslr, rng)
    rirs += [_synthetic_rir(rng) for _ in range(n_synthetic)]
    return rirs


# --- Bruits d'entraînement -------------------------------------------------------------


def _is_training_noise(clip_filter: str, rel: str) -> bool:
    parts = PurePosixPath(rel).parts
    if clip_filter == "fsd50k":
        return parts[0] == "FSD50K.dev_audio"  # `eval_audio` : évaluation seulement
    if clip_filter == "musan":
        return "noise" in parts[:2]  # `speech/` et `music/` ne sont pas des bruits
    return False


def training_noises(root: Path, manifest: Path = DEFAULT_MANIFEST) -> list[Path]:
    """Fichiers de bruit admis à l'entraînement : contrôle de licence du
    manifeste, puis filtre par clip (`allowed_clips`) de FSD50K et MUSAN."""
    datasets = load_manifest(manifest)
    check_training_sources(datasets)
    out: list[Path] = []
    for ds in datasets:
        if ds.use != "train" or ds.clip_filter is None:
            continue
        raw = Path(root) / "raw" / ds.id
        rels = sorted(r for r in allowed_clips(ds, root) if _is_training_noise(ds.clip_filter, r))
        present = [raw / r for r in rels if (raw / r).is_file()]
        if rels and not present:
            raise FileNotFoundError(f"{ds.id} : aucun des {len(rels)} clips admis sous {raw} (archive non extraite ?)")
        if len(present) < len(rels):
            log.warning("%s : %d clips admis absents du disque", ds.id, len(rels) - len(present))
        out += present
    return out


def _training_source(datasets: list[Dataset], ds_id: str) -> Dataset:
    """Contrôle de licence du manifeste, puis `ds_id` admis à l'entraînement."""
    check_training_sources(datasets)
    ds = next((d for d in datasets if d.id == ds_id), None)
    if ds is None:
        raise LicenseError(f"{ds_id} absent du manifeste")
    if ds.use != "train" or not ds.commercial_ok:
        raise LicenseError(f"{ds.id} ({ds.license}, use={ds.use}) : non admis à l'entraînement")
    return ds


# Nom de clip Common Voice / clip généré : un simple nom de fichier, jamais un chemin.
_CLIP_NAME = re.compile(r"^[A-Za-z0-9_][A-Za-z0-9_.-]*\.(mp3|wav)$")
BABBLE_DATASET = "common_voice_fr"
BABBLE_LIMIT = 20_000
ECHO_DATASET = "kokoro_v1"
ECHO_SPEAKER = "ff_siwis"


def _cv_dir(raw: Path) -> Path:
    # Profondeur bornée : ne jamais parcourir les millions de clips.
    for depth in range(5):
        if found := sorted(raw.glob("/".join(["*"] * depth + ["train.tsv"]))):
            return found[0].parent
    raise FileNotFoundError(
        f"aucun train.tsv sous {raw} : télécharger puis extraire Common Voice FR "
        f"(`python -m ifa_ww fetch {BABBLE_DATASET} --manual <archive>`)"
    )


def _read_tsv(path: Path) -> list[dict[str, str]]:
    with open(path, encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f, delimiter="\t", quoting=csv.QUOTE_NONE))


def cv_speaker(client_id: str) -> str:
    """Identifiant haché d'un locuteur Common Voice (même forme que
    `Voice.source_speaker` des voix Chatterbox clonées)."""
    return "cv:" + hashlib.sha256(f"ifa-ww:{client_id}".encode()).hexdigest()[:12]


def training_babble(
    root: Path,
    manifest: Path = DEFAULT_MANIFEST,
    *,
    exclude_speakers: Iterable[str] = (),
    limit: int = BABBLE_LIMIT,
    seed: int = 0,
) -> list[Path]:
    """Clips mp3 de Common Voice FR pour le babble : contrôle de licence, split
    `train.tsv` seulement, locuteurs de `test.tsv` exclus (exigé), ainsi que
    `exclude_speakers` (identifiants hachés `cv:…`, p. ex. les voix de test
    Chatterbox). Au plus `limit` clips, tirés de façon déterministe."""
    ds = _training_source(load_manifest(manifest), BABBLE_DATASET)
    base = _cv_dir(Path(root) / "raw" / ds.id)
    test_tsv = base / "test.tsv"
    if not test_tsv.is_file():
        raise FileNotFoundError(f"{test_tsv} absent : impossible d'exclure les locuteurs de test")
    test_clients = {r.get("client_id", "") for r in _read_tsv(test_tsv)}
    excluded = set(exclude_speakers)
    names = sorted(
        {
            r["path"]
            for r in _read_tsv(base / "train.tsv")
            if r.get("client_id")
            and r["client_id"] not in test_clients
            and cv_speaker(r["client_id"]) not in excluded
            and _CLIP_NAME.match(r.get("path") or "")
        }
    )
    names.sort(key=lambda n: hashlib.sha256(f"{seed}:{n}".encode()).hexdigest())
    clips = base / "clips"
    out: list[Path] = []
    for name in names:
        if len(out) == limit:
            break
        if (clips / name).is_file():
            out.append(clips / name)
    if not out:
        raise FileNotFoundError(f"{ds.id} : aucun clip de train.tsv présent sous {clips}")
    return out


ECHO_EVAL_MODULO = 10  # une phrase sur dix (par empreinte du texte) réservée à l'évaluation


def echo_held_out(text: str) -> bool:
    """La phrase `text` de la voix d'Ifa est-elle réservée à l'évaluation ?
    `sha256(texte normalisé) % 10 == 0` : ne dépend que du texte (ponctuation
    et casse comprises dans la normalisation), jamais de la graine."""
    digest = hashlib.sha256(normalize(text).encode("utf-8")).hexdigest()
    return int(digest, 16) % ECHO_EVAL_MODULO == 0


def _echo_clips(out: Path, manifest: Path, voices_path: Path, held_out: bool) -> list[Path]:
    _training_source(load_manifest(manifest), ECHO_DATASET)
    allowed = {
        v.id
        for v in load_voices(voices_path)
        if v.backend == "kokoro" and v.model == ECHO_DATASET and v.speaker == ECHO_SPEAKER and v.split == "train"
    }
    if not allowed:
        raise LicenseError(f"aucune voix {ECHO_DATASET}/{ECHO_SPEAKER} du split train dans {voices_path}")
    found: list[Path] = []
    # Index d'un split (ancienne forme) ou d'une source du split (`<split>/<source>/`).
    indexes = [*Path(out).glob("clips/*/speech/train/index.jsonl"), *Path(out).glob("clips/*/speech/train/*/index.jsonl")]
    for index in sorted(indexes):
        for line in index.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            name = str(row.get("file", ""))
            if (
                row.get("voice") in allowed
                and _CLIP_NAME.match(name)
                and echo_held_out(str(row.get("text", ""))) == held_out
                and (index.parent / name).is_file()
            ):
                found.append(index.parent / name)
    if not found:
        side = "réservés à l'évaluation" if held_out else "d'entraînement"
        raise FileNotFoundError(
            f"aucun clip `speech` {side} de la voix {ECHO_SPEAKER} sous {Path(out) / 'clips'} : "
            "générer d'abord la parole (`synth --kind speech`)"
        )
    return sorted(found)


def training_echo(
    out: Path,
    manifest: Path = DEFAULT_MANIFEST,
    voices_path: Path = DEFAULT_VOICES,
) -> list[Path]:
    """Parole de la voix d'Ifa pour l'écho de `fa_stop` : clips `speech` du
    split `train` générés (`<out>/clips/*/speech/train/[<source>/]`) par la
    seule voix Kokoro `ff_siwis`, après contrôle de licence de `kokoro_v1`.
    Les phrases réservées à l'évaluation (`echo_held_out`) sont exclues."""
    return _echo_clips(out, manifest, voices_path, held_out=False)


def eval_echo(
    out: Path,
    manifest: Path = DEFAULT_MANIFEST,
    voices_path: Path = DEFAULT_VOICES,
) -> list[Path]:
    """Les seuls clips de la voix d'Ifa réservés à l'évaluation (`echo_held_out`),
    jamais rendus par `training_echo`."""
    return _echo_clips(out, manifest, voices_path, held_out=True)


# --- Augmentation ------------------------------------------------------------------------


class Augmenter:
    """`rirs` : sortie de `load_rirs` ; `noises` : sortie de `training_noises` ;
    `babble` : clips de parole Common Voice FR (WAV) ; `echo` : parole de la voix
    d'Ifa (Kokoro), pour `fa_stop`."""

    def __init__(
        self,
        rirs: Sequence[np.ndarray],
        noises: Sequence[Path],
        seed: int,
        cfg: AugCfg = AugCfg(),
        *,
        babble: Sequence[Path] = (),
        echo: Sequence[Path] = (),
    ):
        self.rirs = [np.asarray(r, np.float64) for r in rirs]
        self.noises = [Path(p) for p in noises]
        self.babble = [Path(p) for p in babble]
        self.echo = [Path(p) for p in echo]
        self.cfg = cfg
        self.rng = np.random.default_rng(seed)
        self._cache: dict[Path, np.ndarray] = {}

    def _load(self, path: Path) -> np.ndarray:
        audio = self._cache.get(path)
        if audio is None:
            audio = _read_audio(path)
            if len(self._cache) >= _LOAD_CACHE:
                self._cache.pop(next(iter(self._cache)))
            self._cache[path] = audio
        return audio

    def _segment(self, path: Path, n: int) -> np.ndarray:
        """Extrait `n` échantillons à une position tirée (en boucle si le fichier
        est court) ; bruit rose si le passage est silencieux."""
        audio = self._load(path)
        if len(audio) == 0:
            return pink_noise(n, self.rng)
        start = int(self.rng.integers(0, max(1, len(audio) - n + 1)))
        seg = audio[start : start + n] if len(audio) >= n else np.resize(np.roll(audio, -start), n)
        if np.sqrt(np.mean(seg**2)) < SILENT_RMS:
            return pink_noise(n, self.rng)
        return seg

    def _babble(self, n: int) -> np.ndarray:
        k = min(int(self.rng.integers(3, 7)), len(self.babble))
        mix = np.zeros(n)
        for i in self.rng.choice(len(self.babble), size=k, replace=False):
            seg = self._segment(self.babble[i], n)
            mix += seg / np.sqrt(np.mean(seg**2))
        return mix

    def _noise(self, n: int) -> np.ndarray:
        cfg, rng = self.cfg, self.rng
        if self.babble and rng.random() < cfg.p_babble:
            return self._babble(n)
        if not self.noises or rng.random() < cfg.p_pink:
            return pink_noise(n, rng)
        return self._segment(self.noises[int(rng.integers(len(self.noises)))], n)

    def apply(self, clip: np.ndarray) -> np.ndarray:
        cfg, rng = self.cfg, self.rng
        speech = np.asarray(clip, np.float64)
        if speech.ndim != 1:
            raise ValueError(f"clip mono attendu, forme {speech.shape}")
        n = len(speech)
        if n == 0:
            return speech.astype(np.float32)

        if self.rirs and rng.random() < cfg.p_rir:
            speech = _reverb(speech, self.rirs[int(rng.integers(len(self.rirs)))])
        others = np.zeros(n)
        if self.echo and rng.random() < cfg.p_echo:
            voice = self._segment(self.echo[int(rng.integers(len(self.echo)))], n)
            others += scale_to_snr(speech, voice, rng.uniform(*cfg.echo_db))
        if rng.random() < cfg.p_noise:
            others += scale_to_snr(speech, self._noise(n), rng.uniform(*cfg.snr_db))
        peak = _peak(speech)
        floor = (peak if peak > 0 else 1.0) * 10 ** (rng.uniform(*FLOOR_DB) / 20)
        others += floor * pink_noise(n, rng)  # jamais de zéros numériques
        if rng.random() < cfg.p_bandlimit:
            sos = _bandlimit_filters(rng)
            speech, others = _filter(speech, sos), _filter(others, sos)

        peak = _peak(speech)
        target = 10 ** (rng.uniform(*cfg.gain_dbfs) / 20)
        out = (speech + others) * (target / peak if peak > 0 else 1.0)
        if (top := _peak(out)) > _PEAK_MAX:
            out *= _PEAK_MAX / top  # écrêtage interdit
        return out.astype(np.float32)
