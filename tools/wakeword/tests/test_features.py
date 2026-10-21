"""Caractéristiques openWakeWord : lot, flux, négatifs, jeu de caractéristiques, « golden ».

Les tests marqués `models` exigent les modèles mel / embedding d'openWakeWord
v0.5.1 dans `IFA_MODELS_DIR` (et, pour la parité, l'extra `parity`) ; ils sont
ignorés sinon. Les autres tournent sur un faux embedder (numpy pur).
"""

from __future__ import annotations

import hashlib
import json
import os
import zlib
from pathlib import Path
from unittest import mock

import numpy as np
import pytest
import soundfile as sf
from scipy.io import wavfile

from ifa_ww import augment, features
from ifa_ww.features import CHUNK, EMB_DIM, WINDOW, Embedder, FeatureCfg, priming_noise
from ifa_ww.manifest import LicenseError, load_manifest

HERE = Path(__file__).resolve().parent.parent
REPO_MANIFEST = HERE / "datasets.json"
MODELS_DIR = os.environ.get("IFA_MODELS_DIR")
needs_models = pytest.mark.skipif(not MODELS_DIR, reason="IFA_MODELS_DIR absent (modèles mel / embedding)")
SR = 16000


# --- Faux embedder -------------------------------------------------------------------


class FakeEmbedder(Embedder):
    """Mêmes formes que les vrais modèles, calcul numpy déterministe :
    mel « trame par trame » (512 échantillons, pas de 160), embedding = projection
    fixe d'une fenêtre de 76 trames."""

    def __init__(self):  # pas de session ONNX
        self.n_threads = 1
        self._primed = None
        self.mel_calls: list[tuple[int, ...]] = []
        rng = np.random.default_rng(7)
        self._w = rng.standard_normal((76 * 32, EMB_DIM)).astype(np.float32) / 50

    def _mel(self, x: np.ndarray) -> np.ndarray:
        self.mel_calls.append(x.shape)
        n = (x.shape[1] - 512) // 160 + 1
        idx = np.arange(n)[:, None] * 160 + np.arange(512)[None, :]
        frames = np.abs(x[:, idx]).reshape(x.shape[0], n, 32, 16).mean(axis=-1)
        return (np.log1p(frames) * 3 - 20).astype(np.float32)

    def _emb(self, w: np.ndarray) -> np.ndarray:
        return np.tanh(w.reshape(w.shape[0], -1) @ self._w).astype(np.float32)


def _ref_stream(emb: FakeEmbedder, audio_i16scale: np.ndarray) -> np.ndarray:
    """Référence écrite à la main : tampon brut 1760 zéros, tampon mel 76 × 1."""
    n = -(-len(audio_i16scale) // CHUNK) * CHUNK
    a = np.zeros(n, np.float32)
    a[: len(audio_i16scale)] = audio_i16scale
    raw = np.zeros(CHUNK + 480, np.float32)
    mels = np.ones((76, 32), np.float32)
    out = []
    for k in range(0, n, CHUNK):
        raw = np.concatenate([raw[CHUNK:], a[k : k + CHUNK]])
        m = emb._mel(raw[None])[0] / 10 + 2
        mels = np.vstack([mels, m])[-76:]
        out.append(emb._emb(mels[None])[0])
    return np.array(out)


def _speech(seconds: float, seed: int = 1) -> np.ndarray:
    """« Parole » synthétique : voyelles à F0 modulée, enveloppe syllabique, souffle."""
    rng = np.random.default_rng(seed)
    t = np.arange(int(seconds * SR)) / SR
    f0 = 140 + 40 * np.sin(2 * np.pi * 1.5 * t)
    phase = 2 * np.pi * np.cumsum(f0) / SR
    voiced = sum(np.sin(k * phase) / k for k in range(1, 12))
    env = np.clip(np.sin(2 * np.pi * 3.2 * t), 0, None) ** 0.7
    return (0.25 * voiced * env + 0.01 * rng.standard_normal(len(t))).astype(np.float32)


# --- Amorce ---------------------------------------------------------------------------


def test_priming_noise_is_pinned():
    p = priming_noise()
    assert p.dtype == np.int16 and p.shape == (64000,)
    assert p[:5].tolist() == [-179, 226, -748, -598, 710]
    assert int(p.astype(np.int64).sum()) == -6896
    assert p.min() == -1000 and p.max() == 999
    assert features.PRIMING == "xorshift32:0x1FA"


def test_primed_window_is_last_16_embeddings_of_priming_noise():
    emb = FakeEmbedder()
    expected = emb.windows(priming_noise()[None])[0]
    np.testing.assert_array_equal(emb.primed_window(), expected)
    assert emb.primed_window().shape == (WINDOW, EMB_DIM)


# --- Lot --------------------------------------------------------------------------------


def test_windows_shape():
    emb = FakeEmbedder()
    rng = np.random.default_rng(0)
    for total in (32000, 40960):
        clips = rng.uniform(-0.5, 0.5, (3, total)).astype(np.float32)
        out = emb.windows(clips)
        assert out.shape == (3, WINDOW, EMB_DIM) and out.dtype == np.float32
    with pytest.raises(ValueError, match="16 embeddings"):
        emb.windows(np.zeros((1, 31000), np.float32))


def test_windows_are_last_16_embeddings_at_int16_scale():
    emb = FakeEmbedder()
    clip = np.random.default_rng(1).uniform(-0.3, 0.3, 40960).astype(np.float32)
    mel = emb._mel((clip * 32768)[None])[0] / 10 + 2
    starts = list(range(0, mel.shape[0] - 76 + 1, 8))[-WINDOW:]
    expected = np.stack([emb._emb(mel[s : s + 76][None])[0] for s in starts])
    np.testing.assert_allclose(emb.windows(clip[None])[0], expected, rtol=0, atol=1e-5)
    # Audio int16 : pris tel quel, sans mise à l'échelle.
    as_int = np.round(clip * 32767).astype(np.int16)
    np.testing.assert_allclose(
        emb.windows(as_int[None]), emb.windows((as_int / 32768).astype(np.float32)[None]), atol=1e-6
    )


# --- Flux --------------------------------------------------------------------------------


def test_stream_semantics():
    emb = FakeEmbedder()
    audio = _speech(1.0)
    np.testing.assert_allclose(emb.stream(audio), _ref_stream(emb, audio * 32768), rtol=0, atol=1e-5)


def test_trailing_chunk_padded():
    emb = FakeEmbedder()
    audio = _speech(1.0)[: CHUNK * 3 + 100]
    out = emb.stream(audio)
    assert out.shape == (4, EMB_DIM)
    padded = np.zeros(CHUNK * 4, np.float32)
    padded[: len(audio)] = audio
    np.testing.assert_array_equal(out, emb.stream(padded))
    assert emb.stream(np.zeros(0, np.float32)).shape == (0, EMB_DIM)


# --- Négatifs : fenêtres glissantes d'un long fichier --------------------------------------


def _write_wav(path: Path, audio: np.ndarray, rate: int = SR) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    wavfile.write(path, rate, (np.clip(audio, -1, 1) * 32767).astype(np.int16))
    return path


def test_negative_windows_slide_over_file(tmp_path, monkeypatch):
    emb = FakeEmbedder()
    audio = _speech(6.0, seed=3)
    wav = _write_wav(tmp_path / "long.wav", audio)
    x = wavfile.read(wav)[1].astype(np.float32) / 32768
    monkeypatch.setattr(features, "MEL_BLOCK_FRAMES", 50)  # plusieurs blocs : raccord exact
    out = emb.negative_windows(wav)
    span = features.window_samples()
    n = (len(x) - span) // CHUNK + 1
    assert out.shape == (n, WINDOW, EMB_DIM)
    for w in (0, 1, n // 2, n - 1):
        seg = x[w * CHUNK : w * CHUNK + 32000]
        if len(seg) < 32000:
            continue
        np.testing.assert_allclose(out[w], emb.windows(seg[None])[0], rtol=0, atol=1e-5)
    hop2 = emb.negative_windows(wav, hop=2 * CHUNK)
    np.testing.assert_allclose(hop2, out[::2], atol=1e-6)
    with pytest.raises(ValueError, match="multiple"):
        emb.negative_windows(wav, hop=1000)


def test_negative_windows_short_file_gives_none(tmp_path):
    wav = _write_wav(tmp_path / "short.wav", _speech(1.0))
    assert FakeEmbedder().negative_windows(wav).shape == (0, WINDOW, EMB_DIM)


def test_negative_windows_resamples(tmp_path):
    emb = FakeEmbedder()
    audio = _speech(3.0)
    up = augment.resample(audio.astype(np.float64), SR, 22050)
    a = emb.negative_windows(_write_wav(tmp_path / "a.wav", up, 22050))
    assert a.shape[1:] == (WINDOW, EMB_DIM) and len(a) > 0


# --- Modèles épinglés -------------------------------------------------------------------------


def test_embedder_rejects_unpinned_models(tmp_path):
    mel, emb = tmp_path / "melspectrogram.onnx", tmp_path / "embedding_model.onnx"
    mel.write_bytes(b"pas un modele")
    emb.write_bytes(b"pas un modele")
    with pytest.raises(features.ChecksumError, match="melspectrogram.onnx"):
        Embedder(mel, emb)


def test_feature_models_pinned_in_manifest():
    pins = features.pinned_models(REPO_MANIFEST)
    assert pins == {
        "melspectrogram.onnx": "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f",
        "embedding_model.onnx": "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f",
    }
    app = HERE.parent.parent / "scripts" / "models.json"
    if app.is_file():  # après fusion de 2a : mêmes fichiers que ceux livrés avec l'app
        entries = {e["file"]: e["sha256"] for e in json.loads(app.read_text(encoding="utf-8"))}
        assert {name: entries[name] for name in pins} == pins


# --- Jeu de caractéristiques -----------------------------------------------------------------


def _clips(root: Path, model: str, kind: str, split: str, n: int, source: str = "tts") -> list[Path]:
    dest = root / "clips" / model / kind / split / source
    rows, paths = [], []
    for i in range(n):
        name = f"{i:06d}.wav"
        paths.append(_write_wav(dest / name, _speech(0.6, seed=zlib.crc32(f"{model}{kind}{split}{i}".encode())) * 0.8))
        rows.append(json.dumps({"file": name, "text": "Ifa", "voice": f"fake{i // 2}", "speed": 1.0, "pitch": 0.0}))
    (dest / "index.jsonl").write_text("\n".join(rows) + "\n", encoding="utf-8")
    return paths


def _fake_tree(root: Path) -> dict[str, list[Path]]:
    """Données factices : sources d'entraînement, et tout ce qui ne doit jamais être lu."""
    long = lambda seed: _speech(2.6, seed=seed)  # noqa: E731
    forbidden: list[Path] = []
    for kind in ("positive", "adversarial", "speech"):
        _clips(root, "ifa", kind, "train", 12)
        forbidden += _clips(root, "ifa", kind, "test", 3)
    forbidden += _clips(root, "he_fa", "positive", "train", 2)  # autre modèle

    raw = root / "raw"
    cv = raw / "common_voice_fr" / "cv-corpus" / "fr"
    for name, seed in (("a1.wav", 1), ("a2.wav", 2), ("b1.wav", 3)):
        _write_wav(cv / "clips" / name, long(seed))
    forbidden += [_write_wav(cv / "clips" / "t1.wav", long(4)), _write_wav(cv / "clips" / "t_test.wav", long(5))]
    head = "client_id\tpath\tsentence\n"
    (cv / "train.tsv").write_text(head + "ca\ta1.wav\tx\nca\ta2.wav\tx\ncb\tb1.wav\tx\nct\tt1.wav\tx\n", encoding="utf-8")
    (cv / "test.tsv").write_text(head + "ct\tt_test.wav\tx\n", encoding="utf-8")

    mls = raw / "mls_fr" / "mls_french_opus"
    _write_wav(mls / "train/audio/2000/1/2000_1_000001.wav", long(6))
    _write_wav(mls / "train/audio/2001/1/2001_1_000001.wav", long(7))
    forbidden += [
        _write_wav(mls / "train/audio/1840/1/1840_1_000001.wav", long(8)),  # voix Piper de test
        _write_wav(mls / "train/audio/3000/1/3000_1_000001.wav", long(9)),  # locuteur aussi en test
        _write_wav(mls / "test/audio/3000/2/3000_2_000001.wav", long(10)),
        _write_wav(mls / "dev/audio/3100/2/3100_2_000001.wav", long(11)),
    ]

    ls = raw / "librispeech_360" / "LibriSpeech" / "train-clean-360" / "100" / "10"
    ls.mkdir(parents=True)
    for i in range(2):
        sf.write(ls / f"100-10-000{i}.flac", long(12 + i), SR)

    fsd = raw / "fsd50k"
    meta = fsd / "FSD50K.metadata" / "collection"
    meta.mkdir(parents=True)
    (meta / "dev_clips_info_FSD50K.json").write_text(
        json.dumps({"1": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"},
                    "2": {"license": "http://creativecommons.org/licenses/by-nc/3.0/"}}),
        encoding="utf-8",
    )
    (meta / "eval_clips_info_FSD50K.json").write_text(
        json.dumps({"9": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"}}), encoding="utf-8"
    )
    _write_wav(fsd / "FSD50K.dev_audio" / "1.wav", long(14))
    forbidden += [_write_wav(fsd / "FSD50K.dev_audio" / "2.wav", long(15)),
                  _write_wav(fsd / "FSD50K.eval_audio" / "9.wav", long(16))]

    musan = raw / "musan" / "musan"
    for sub in ("noise/free-sound", "speech/librivox", "music/fma"):
        (musan / sub).mkdir(parents=True)
        (musan / sub / "LICENSE").write_text("All files are released into the public domain.\n", encoding="utf-8")
    _write_wav(musan / "noise/free-sound/noise-free-sound-0001.wav", long(17))
    _write_wav(musan / "speech/librivox/speech-librivox-0001.wav", long(18))
    forbidden.append(_write_wav(musan / "music/fma/music-fma-0001.wav", long(19)))

    forbidden.append(_write_wav(raw / "voxpopuli_fr" / "fr" / "2020" / "x.wav", long(20)))
    forbidden.append(_write_wav(raw / "librispeech_test_clean" / "LibriSpeech" / "test-clean" / "1" / "1.wav", long(21)))
    return {"forbidden": forbidden}


def _cfg(**kw) -> FeatureCfg:
    base = dict(
        total=32000,
        counts={"positive": 8, "adversarial": 4, "speech": 4},
        sources={"tts": 1.0},
        negatives={"common_voice_fr": 1.0, "mls_fr": 1.0, "librispeech_360": 1.0, "fsd50k": 1.0, "musan": 1.0},
        val_fraction=0.3,
        seed=0,
        batch=8,
        rir_openslr=0,
        rir_synthetic=0,
        noises=True,
        babble=True,
        echo=False,
    )
    base.update(kw)
    return FeatureCfg(**base)


@pytest.fixture
def read_log(monkeypatch):
    """Tout fichier audio lu par la chaîne (clips, négatifs, bruits, babble)."""
    seen: list[Path] = []
    real = augment._read_audio

    def spy(path):
        seen.append(Path(path).resolve())
        return real(path)

    monkeypatch.setattr(augment, "_read_audio", spy)
    return seen


def test_eval_sets_disjoint(tmp_path, read_log):
    tree = _fake_tree(tmp_path)
    out = features.build_features("ifa", _cfg(), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    assert read_log, "rien n'a été lu"
    forbidden = {p.resolve() for p in tree["forbidden"]}
    assert not forbidden & set(read_log), sorted(str(p) for p in forbidden & set(read_log))
    meta = json.loads((out / "meta.json").read_text(encoding="utf-8"))
    for ds in load_manifest(REPO_MANIFEST):
        if ds.use == "eval":
            assert ds.id not in json.dumps(meta["negatives"])
    # Une source d'évaluation demandée comme négatif : refusée, en la nommant.
    with pytest.raises(LicenseError, match="voxpopuli_fr"):
        features.build_features(
            "ifa", _cfg(negatives={"voxpopuli_fr": 1.0}), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST
        )


def test_build_features_layout(tmp_path, read_log):
    _fake_tree(tmp_path)
    cfg = _cfg()
    out = features.build_features("ifa", cfg, tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    assert out == tmp_path / "features" / "ifa"
    meta = json.loads((out / "meta.json").read_text(encoding="utf-8"))
    for kind in ("positive", "adversarial", "speech"):
        for split in ("train", "val"):
            arr = np.load(out / f"{kind}_{split}.npy", mmap_mode="r")
            assert arr.dtype == np.float16 and arr.shape[1:] == (WINDOW, EMB_DIM)
            assert meta["counts"][f"{kind}_{split}"] == arr.shape[0]
    # Négatifs : embeddings par fichier [M, 96] + décalages, fenêtrés à la lecture.
    for split in ("train", "val"):
        emb = np.load(out / f"negative_{split}_emb.npy", mmap_mode="r")
        offsets = np.load(out / f"negative_{split}_offsets.npy")
        assert emb.dtype == np.float16 and emb.shape[1:] == (EMB_DIM,)
        assert offsets[0] == 0 and offsets[-1] == emb.shape[0] and np.all(np.diff(offsets) >= WINDOW)
        assert len(offsets) - 1 == len(meta["files"][f"negative_{split}"])
        neg = features.load_negative_set(out, split)
        assert len(neg) == meta["counts"][f"negative_{split}"]
        assert meta["counts"][f"negative_{split}_embeddings"] == emb.shape[0]
        # Heures = fenêtres × pas (et non durée des fichiers).
        assert neg.hours == pytest.approx(len(neg) * cfg.hop / SR / 3600)
        assert meta["negative_hours"][split] == pytest.approx(neg.hours, abs=1e-6)
    assert meta["counts"]["positive_train"] + meta["counts"]["positive_val"] == 8
    assert meta["counts"]["negative_train"] > 0
    assert meta["negative_hours"]["train"] > 0
    assert meta["manifest_sha256"] == hashlib.sha256(REPO_MANIFEST.read_bytes()).hexdigest()
    assert meta["priming"] == "xorshift32:0x1FA"
    assert meta["features"] == "openwakeword-0.5.1-mel+embedding"


def test_negative_set_windows_match_windows_of_audio(tmp_path, read_log):
    """Les fenêtres reconstituées à la lecture = `windows_of_audio` de chaque fichier."""
    _fake_tree(tmp_path)
    emb = FakeEmbedder()
    for hop in (CHUNK, 2 * CHUNK):
        out = features.build_features("ifa", _cfg(hop=hop), tmp_path, embedder=emb, manifest=REPO_MANIFEST)
        meta = json.loads((out / "meta.json").read_text(encoding="utf-8"))
        neg = features.load_negative_set(out, "train")
        assert neg.hop == hop
        expected = [emb.windows_of_audio(augment._read_audio(tmp_path / f), hop) for f in meta["files"]["negative_train"]]
        expected = np.concatenate(expected).astype(np.float16).astype(np.float32)
        got = neg.windows(np.arange(len(neg)))
        assert got.dtype == np.float32 and got.shape == expected.shape
        np.testing.assert_array_equal(got, expected)
        # Fenêtres d'un fichier contiguës : bornes par fichier.
        sizes = np.diff(neg.window_offsets)
        assert sizes.sum() == len(neg) and np.all(sizes > 0)
        order = np.array([5, 0, len(neg) - 1])
        np.testing.assert_array_equal(neg.windows(order), expected[order])


def test_audio_files_skip_hidden_and_macosx(tmp_path):
    base = tmp_path / "d"
    keep = [_write_wav(base / "a" / "1.wav", _speech(0.1)), _write_wav(base / "b.wav", _speech(0.1))]
    for junk in ("._b.wav", ".hidden.wav", "__MACOSX/a/._1.wav", "__MACOSX/x.wav", ".cache/c.wav", "a/.DS_Store"):
        path = base / junk
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"\0" * 64)
    assert sorted(features._audio_files(base)) == sorted(keep)


def test_features_cli_honours_ifa_models_dir(tmp_path, monkeypatch):
    from ifa_ww import cli

    seen = {}

    def fake_from_dir(directory, n_threads=1, *, manifest=None):
        seen["dir"] = Path(directory)
        raise RuntimeError("stop")

    monkeypatch.setattr(features.Embedder, "from_dir", staticmethod(fake_from_dir))
    monkeypatch.setenv("IFA_MODELS_DIR", str(tmp_path / "models"))
    cfg = tmp_path / "c.yaml"
    cfg.write_text("model: ifa\nfeatures:\n  counts: {positive: 0, adversarial: 0, speech: 0}\n", encoding="utf-8")
    assert cli.main(["features", "--config", str(cfg), "--data", str(tmp_path / "data")]) == 1
    assert seen["dir"] == tmp_path / "models"
    monkeypatch.delenv("IFA_MODELS_DIR")
    assert cli.main(["features", "--config", str(cfg), "--data", str(tmp_path / "data")]) == 1
    assert seen["dir"] == tmp_path / "data" / "raw" / "openwakeword_features"
    assert cli.main(["features", "--config", str(cfg), "--data", str(tmp_path / "data"), "--models", str(tmp_path / "m2")]) == 1
    assert seen["dir"] == tmp_path / "m2"


def _speaker_of(name: str, root: Path) -> str:
    """Speaker key of a file listed in meta.json (clip: voice of its index row)."""
    if name.startswith("clips/"):
        _, model, kind, source, file = name.split("/")
        rows = (root / "clips" / model / kind / "train" / source / "index.jsonl").read_text(encoding="utf-8")
        return next(row["voice"] for row in map(json.loads, rows.splitlines()) if row["file"] == file)
    ds_id = name.split("/")[1]
    return features.negative_speaker(ds_id, name, features._cv_clients(root) if ds_id == "common_voice_fr" else {})


def test_negative_speaker_keys():
    clients = {"a1.wav": "ca", "a2.wav": "ca", "b1.wav": "cb"}
    cv = lambda f: features.negative_speaker("common_voice_fr", f"raw/common_voice_fr/fr/clips/{f}", clients)  # noqa: E731
    assert cv("a1.wav") == cv("a2.wav") == augment.cv_speaker("ca") != cv("b1.wav")
    mls = "raw/mls_fr/mls_french_opus/train/audio/2000/1/2000_1_000001.wav"
    assert features.negative_speaker("mls_fr", mls, {}) == "mls_fr:2000"
    ls = "raw/librispeech_360/LibriSpeech/train-clean-360/100/10/100-10-0000.flac"
    assert features.negative_speaker("librispeech_360", ls, {}) == "librispeech_360:100"
    noise = "raw/fsd50k/FSD50K.dev_audio/1.wav"
    assert features.negative_speaker("fsd50k", noise, {}) == noise


def test_validation_split_is_by_speaker(tmp_path, read_log):
    _fake_tree(tmp_path)
    out = features.build_features("ifa", _cfg(), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    meta = json.loads((out / "meta.json").read_text(encoding="utf-8"))
    files = meta["files"]
    for kind in ("positive", "adversarial", "speech", "negative"):
        train = {_speaker_of(f, tmp_path) for f in files[f"{kind}_train"]}
        val = {_speaker_of(f, tmp_path) for f in files[f"{kind}_val"]}
        assert not train & val, kind
        assert all(features.is_val(k, 0.3) for k in val) and not any(features.is_val(k, 0.3) for k in train)
    # Le tirage ne dépend que du locuteur, pas de la graine.
    out2 = features.build_features("ifa", _cfg(seed=5), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    meta2 = json.loads((out2 / "meta.json").read_text(encoding="utf-8"))
    for kind in ("positive", "negative"):
        assert not set(meta2["files"][f"{kind}_val"]) & set(meta["files"][f"{kind}_train"])


def test_build_features_deterministic(tmp_path, read_log):
    _fake_tree(tmp_path)
    a = features.build_features("ifa", _cfg(), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    first = {p.name: p.read_bytes() for p in a.glob("*.npy")}
    features.build_features("ifa", _cfg(), tmp_path, embedder=FakeEmbedder(), manifest=REPO_MANIFEST)
    assert {p.name: p.read_bytes() for p in a.glob("*.npy")} == first


def test_load_feature_cfg_from_repo_configs():
    for model in ("ifa", "he_fa", "fa_stop"):
        name, cfg = features.load_feature_cfg(HERE / "configs" / f"{model}.yaml")
        assert name == model
        assert cfg.total % CHUNK == 0 and cfg.total >= 32000
        assert cfg.val_fraction == 0.05
        assert cfg.echo is (model == "fa_stop")
        datasets = {d.id: d for d in load_manifest(REPO_MANIFEST)}
        assert all(datasets[s].use == "train" for s in cfg.negatives)


def test_load_feature_cfg_rejects_unknown_keys(tmp_path):
    p = tmp_path / "x.yaml"
    p.write_text("model: ifa\nfeatures:\n  totl: 32000\n", encoding="utf-8")
    with pytest.raises(ValueError, match="totl"):
        features.load_feature_cfg(p)


# --- « Golden » pour le test de parité Rust ---------------------------------------------------


def test_golden_roundtrip(tmp_path):
    emb = FakeEmbedder()
    audio = _speech(1.3)
    wav = _write_wav(tmp_path / "g.wav", audio)
    out = tmp_path / "g.json"
    features.golden(wav, out, embedder=emb)
    doc = json.loads(out.read_text(encoding="utf-8"))
    assert doc["sha256_wav"] == hashlib.sha256(wav.read_bytes()).hexdigest()
    assert doc["priming"] == "xorshift32:0x1FA"
    x = wavfile.read(wav)[1].astype(np.float32) / 32768
    got = np.array(doc["embeddings"], np.float32)
    assert got.shape == (-(-len(x) // CHUNK), EMB_DIM)
    np.testing.assert_array_equal(got, emb.stream(x))
    np.testing.assert_array_equal(np.array(doc["primed_window"], np.float32), emb.primed_window())


def test_golden_requires_16k_mono(tmp_path):
    wav = _write_wav(tmp_path / "g.wav", _speech(1.0), rate=22050)
    with pytest.raises(ValueError, match="16 kHz"):
        features.golden(wav, tmp_path / "g.json", embedder=FakeEmbedder())


# --- Vrais modèles (IFA_MODELS_DIR) -----------------------------------------------------------


@pytest.fixture(scope="module")
def real():
    d = Path(MODELS_DIR)
    return Embedder(d / "melspectrogram.onnx", d / "embedding_model.onnx", n_threads=1)


def _oww(models: Path, prebuffer: int):
    utils = pytest.importorskip("openwakeword.utils", reason="extra `parity` requis (openwakeword)")
    with mock.patch.object(np.random, "randint", lambda *a, **k: priming_noise()):
        f = utils.AudioFeatures(
            melspec_model_path=str(models / "melspectrogram.onnx"),
            embedding_model_path=str(models / "embedding_model.onnx"),
            inference_framework="onnx",
            ncpu=1,
        )
    f.raw_data_buffer.extend([0] * prebuffer)
    return f


@pytest.mark.models
@needs_models
def test_stream_matches_openwakeword(real):
    """Notre flux = `AudioFeatures` d'openWakeWord, morceaux de 1280, amorce
    `priming_noise` au lieu de `np.random.randint`.

    - Tampon brut d'openWakeWord préchargé de 480 zéros (notre tampon brut à 0) :
      identique dès le 1er morceau, amorce comprise.
    - openWakeWord tel quel (tampon brut vide) : son 1er morceau ne donne que 5
      trames mel au lieu de 8 ; l'écart disparaît dès que ces trames sortent de la
      fenêtre de 76 trames (à partir du 10e morceau)."""
    models = Path(MODELS_DIR)
    x = np.round(_speech(3.0, seed=11) * 32767).astype(np.int16)
    ours = real.stream(x)
    assert ours.shape == (-(-len(x) // CHUNK), EMB_DIM)
    full = len(x) // CHUNK
    for prebuffer, first in ((480, 0), (0, 9)):
        f = _oww(models, prebuffer)
        np.testing.assert_allclose(f.feature_buffer[-WINDOW:], real.primed_window(), rtol=0, atol=1e-5)
        n0 = f.feature_buffer.shape[0]
        for k in range(0, len(x), CHUNK):
            f._streaming_features(x[k : k + CHUNK])
        ref = f.feature_buffer[n0:]
        assert ref.shape == (full, EMB_DIM)
        np.testing.assert_allclose(ours[first:full], ref[first:], rtol=0, atol=1e-5)
        if first:
            assert np.abs(ours[:first] - ref[:first]).max() > 1e-3  # l'écart documenté existe


@pytest.mark.models
@needs_models
def test_windows_match_openwakeword_embed_clips(real):
    utils = pytest.importorskip("openwakeword.utils", reason="extra `parity` requis (openwakeword)")
    models = Path(MODELS_DIR)
    clips = np.stack([np.round(_speech(2.56, seed=s) * 32767).astype(np.int16) for s in (1, 2)])
    with mock.patch.object(np.random, "randint", lambda *a, **k: priming_noise()):
        f = utils.AudioFeatures(str(models / "melspectrogram.onnx"), str(models / "embedding_model.onnx"),
                                inference_framework="onnx")
    ref = f.embed_clips(clips, batch_size=2, ncpu=1)[:, -WINDOW:]
    np.testing.assert_allclose(real.windows(clips), ref, rtol=0, atol=1e-5)


@pytest.mark.models
@needs_models
def test_real_negative_windows_blocks_match(real, tmp_path, monkeypatch):
    wav = _write_wav(tmp_path / "n.wav", _speech(5.0, seed=4))
    whole = real.negative_windows(wav)
    monkeypatch.setattr(features, "MEL_BLOCK_FRAMES", 60)
    # Embeddings jusqu'à ~40 en valeur absolue : écart relatif de l'ordre du flottant 32 bits.
    np.testing.assert_allclose(real.negative_windows(wav), whole, rtol=1e-5, atol=1e-4)
    x = wavfile.read(wav)[1].astype(np.float32) / 32768
    np.testing.assert_allclose(
        whole[3], real.windows(x[3 * CHUNK : 3 * CHUNK + 32000][None])[0], rtol=1e-5, atol=1e-4
    )


@pytest.mark.models
@needs_models
def test_golden_cli(tmp_path):
    from ifa_ww.cli import main

    wav = _write_wav(tmp_path / "g.wav", _speech(1.0))
    assert main(["golden", str(wav), str(tmp_path / "g.json"), "--models", MODELS_DIR]) == 0
    doc = json.loads((tmp_path / "g.json").read_text(encoding="utf-8"))
    assert len(doc["embeddings"]) == -(-SR // CHUNK)
