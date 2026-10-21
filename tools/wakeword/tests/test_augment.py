"""Augmentation (réverbération, bruit, volume) et placement dans la fenêtre.

Tout est synthétique : sinus, bruit blanc, impulsions, RIR pyroomacoustics et
fausses archives écrites dans `tmp_path`. Aucun jeu de données téléchargé.
"""

from __future__ import annotations

import hashlib
import io
import json
import wave
import zipfile
from pathlib import Path

import numpy as np
import pytest

from ifa_ww.augment import (
    END_JITTER,
    SAMPLE_RATE,
    AugCfg,
    Augmenter,
    load_rirs,
    place_in_window,
    scale_to_snr,
    synthetic_rir,
    training_babble,
    eval_echo,
    echo_held_out,
    training_echo,
    training_noises,
)
from ifa_ww.manifest import LicenseError

TOTAL = 32_000  # 2 s, multiple de 1280
OFF = dict(p_rir=0.0, p_noise=0.0, p_bandlimit=0.0, p_babble=0.0)


def _sine(n: int = TOTAL, freq: float = 440.0, amp: float = 0.5) -> np.ndarray:
    t = np.arange(n) / SAMPLE_RATE
    return (amp * np.sin(2 * np.pi * freq * t)).astype(np.float32)


def _wav_bytes(audio: np.ndarray, rate: int = SAMPLE_RATE) -> bytes:
    pcm = np.round(np.clip(audio, -1, 1) * 32767).astype("<i2")
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())
    return buf.getvalue()


def _write_wav(path: Path, audio: np.ndarray, rate: int = SAMPLE_RATE) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(_wav_bytes(audio, rate))
    return path


def _entry(**over) -> dict:
    base = {
        "id": "jeu",
        "urls": ["https://example.org/jeu.zip"],
        "sha256": {"jeu.zip": "0" * 64},
        "md5": {},
        "license": "CC0-1.0",
        "commercial_ok": True,
        "use": "train",
        "attribution": "Jeu de test.",
        "manual": False,
        "clip_filter": None,
    }
    base.update(over)
    return base


def _manifest(path: Path, *entries: dict) -> Path:
    path.write_text(json.dumps({"version": 1, "datasets": list(entries)}), encoding="utf-8")
    return path


def _snr_db(out: np.ndarray, speech: np.ndarray) -> float:
    """SNR mesuré : projection de la sortie sur la parole connue, le reste est le bruit."""
    g = float(np.dot(out, speech) / np.dot(speech, speech))
    noise = out - g * speech
    return 10 * np.log10(np.sum((g * speech) ** 2) / np.sum(noise**2))


def _longest_zero_run(x: np.ndarray) -> int:
    best = run = 0
    for v in x == 0.0:
        run = run + 1 if v else 0
        best = max(best, run)
    return best


# --- Bruit et SNR --------------------------------------------------------------


@pytest.mark.parametrize("snr", [-5.0, 0.0, 12.5, 30.0])
def test_snr_respected(snr):
    rng = np.random.default_rng(1)
    speech = _sine()
    noise = rng.standard_normal(TOTAL).astype(np.float32)
    scaled = scale_to_snr(speech, noise, snr)
    measured = 10 * np.log10(np.mean(speech**2) / np.mean(scaled**2))
    assert abs(measured - snr) <= 0.5


@pytest.mark.parametrize("snr", [-5.0, 10.0, 30.0])
def test_snr_respected_by_augmenter(tmp_path, snr):
    rng = np.random.default_rng(2)
    noise = _write_wav(tmp_path / "blanc.wav", 0.3 * rng.standard_normal(3 * TOTAL))
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "p_pink": 0.0, "snr_db": (snr, snr), "gain_dbfs": (-20.0, -20.0)})
    speech = _sine()
    out = Augmenter([], [noise], seed=3, cfg=cfg).apply(speech)
    assert abs(_snr_db(out, speech) - snr) <= 0.5


def test_snr_ignores_leading_silence():
    """La puissance de la parole est mesurée sur ses trames actives, pas sur le silence."""
    rng = np.random.default_rng(4)
    speech = np.concatenate([np.zeros(TOTAL, np.float32), _sine()])
    scaled = scale_to_snr(speech, rng.standard_normal(2 * TOTAL).astype(np.float32), 10.0)
    active = speech[TOTAL:]
    measured = 10 * np.log10(np.mean(active**2) / np.mean(scaled[TOTAL:] ** 2))
    assert abs(measured - 10.0) <= 0.5


def test_pink_noise_used_without_files():
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "snr_db": (0.0, 0.0)})
    speech = _sine()
    out = Augmenter([], [], seed=5, cfg=cfg).apply(speech)
    assert abs(_snr_db(out, speech) - 0.0) <= 0.5


def test_babble_mixes_several_clips(tmp_path):
    rng = np.random.default_rng(6)
    babble = [_write_wav(tmp_path / f"cv{i}.wav", 0.2 * rng.standard_normal(TOTAL // 2)) for i in range(8)]
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "p_babble": 1.0, "snr_db": (5.0, 5.0)})
    speech = _sine()
    out = Augmenter([], [], seed=7, cfg=cfg, babble=babble).apply(speech)
    assert abs(_snr_db(out, speech) - 5.0) <= 0.5


def test_echo_mixed_for_fa_stop(tmp_path):
    echo = [_write_wav(tmp_path / "kokoro.wav", _sine(TOTAL, freq=1234.0, amp=0.4))]
    cfg = AugCfg(**{**OFF, "p_echo": 1.0, "echo_db": (0.0, 0.0), "gain_dbfs": (-20.0, -20.0)})
    speech = _sine()
    out = Augmenter([], [], seed=8, cfg=cfg, echo=echo).apply(speech)
    assert abs(_snr_db(out, speech) - 0.0) <= 0.5


def test_noise_files_resampled_and_downmixed(tmp_path):
    rng = np.random.default_rng(9)
    stereo = tmp_path / "stereo44k.wav"
    pcm = np.round(0.3 * rng.standard_normal((44_100, 2)) * 32767).astype("<i2")
    with wave.open(str(stereo), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(44_100)
        w.writeframes(pcm.tobytes())
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "p_pink": 0.0, "snr_db": (10.0, 10.0)})
    speech = _sine()
    out = Augmenter([], [stereo], seed=10, cfg=cfg).apply(speech)
    assert out.shape == speech.shape
    assert abs(_snr_db(out, speech) - 10.0) <= 0.5


# --- Volume et écrêtage ----------------------------------------------------------


def test_gain_in_range():
    cfg = AugCfg(**OFF)
    aug = Augmenter([], [], seed=11, cfg=cfg)
    peaks = []
    for _ in range(50):
        out = aug.apply(_sine(amp=0.8))
        peaks.append(20 * np.log10(np.max(np.abs(out))))
    lo, hi = cfg.gain_dbfs
    assert all(lo - 0.2 <= p <= hi + 0.2 for p in peaks)  # fond à −50 dB au plus
    assert max(peaks) - min(peaks) > 10  # le volume varie vraiment


def test_no_clipping_after_loud_noise():
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "snr_db": (-5.0, -5.0), "gain_dbfs": (-3.0, -3.0)})
    out = Augmenter([], [], seed=12, cfg=cfg).apply(_sine())
    assert np.max(np.abs(out)) <= 0.99 + 1e-6


def test_bandlimit_keeps_length_and_removes_highs():
    cfg = AugCfg(**{**OFF, "p_bandlimit": 1.0, "gain_dbfs": (-6.0, -6.0)})
    x = _sine(freq=440.0) + _sine(freq=7_800.0)
    out = Augmenter([], [], seed=13, cfg=cfg).apply(x)
    spec = np.abs(np.fft.rfft(out))
    freqs = np.fft.rfftfreq(len(out), 1 / SAMPLE_RATE)
    low = spec[np.argmin(np.abs(freqs - 440.0))]
    high = spec[np.argmin(np.abs(freqs - 7_800.0))]
    assert out.shape == x.shape
    assert high < 0.1 * low


# --- Placement dans la fenêtre -------------------------------------------------------


def test_place_in_window_end():
    clip = np.zeros(8_000, np.float32)
    clip[-1] = 1.0  # la phrase finit sur l'impulsion
    rng = np.random.default_rng(14)
    ends = []
    for _ in range(200):
        out = place_in_window(clip, TOTAL, END_JITTER, rng)
        assert out.shape == (TOTAL,)
        ends.append(int(np.argmax(np.abs(out))) + 1)
    assert all(TOTAL - END_JITTER <= e <= TOTAL for e in ends)
    assert min(ends) < TOTAL - END_JITTER // 2 < max(ends)  # la fin varie dans la plage


def test_place_in_window_default_jitter_is_200ms():
    assert END_JITTER == round(0.2 * SAMPLE_RATE)


def test_place_in_window_crops_long_clip_from_start():
    clip = np.linspace(-0.5, 0.5, 2 * TOTAL).astype(np.float32)
    clip[-1] = 1.0
    out = place_in_window(clip, TOTAL, 0, np.random.default_rng(15))
    assert int(np.argmax(np.abs(out))) == TOTAL - 1  # la fin est gardée, le début coupé


@pytest.mark.parametrize("total", [TOTAL + 1, 1280 * 20])
def test_place_in_window_rejects_bad_total(total):
    with pytest.raises(ValueError):
        place_in_window(_sine(1000), total, END_JITTER, np.random.default_rng(0))


def test_no_digital_silence_lead():
    clip = np.concatenate([np.zeros(6_000, np.float32), _sine(8_000), np.zeros(2_000, np.float32)])
    rng = np.random.default_rng(16)
    window = place_in_window(clip, TOTAL, END_JITTER, rng)
    assert _longest_zero_run(window) < 1280
    out = Augmenter([], [], seed=17, cfg=AugCfg(**OFF)).apply(window)
    assert _longest_zero_run(out) < 1280


def test_augmenter_fills_digital_silence():
    """Même appliqué à un clip avec des zéros exacts, aucune suite de 1280 zéros ne sort."""
    clip = np.concatenate([np.zeros(TOTAL, np.float32), _sine(8_000)])
    out = Augmenter([], [], seed=18, cfg=AugCfg(**OFF)).apply(clip)
    assert _longest_zero_run(out) < 1280


# --- RIR -------------------------------------------------------------------------


@pytest.fixture(scope="module")
def synthetic_rirs():
    return load_rirs(Path("/nonexistent"), n_synthetic=3, seed=19, n_openslr=0)


def test_synthetic_rirs_shape(synthetic_rirs):
    assert len(synthetic_rirs) == 3
    for rir in synthetic_rirs:
        assert rir.dtype == np.float32 and rir.ndim == 1
        assert 0 < len(rir) <= SAMPLE_RATE
        assert np.isclose(np.max(np.abs(rir)), 1.0)
        assert int(np.argmax(np.abs(rir))) < 100  # le son direct en tête


def test_synthetic_rirs_deterministic(synthetic_rirs):
    again = load_rirs(Path("/nonexistent"), n_synthetic=3, seed=19, n_openslr=0)
    assert all(np.array_equal(a, b) for a, b in zip(synthetic_rirs, again))


def test_rir_preserves_length(synthetic_rirs):
    cfg = AugCfg(**{**OFF, "p_rir": 1.0})
    aug = Augmenter(synthetic_rirs, [], seed=20, cfg=cfg)
    for n in (5_000, TOTAL, 3 * TOTAL + 7):
        clip = _sine(n)
        out = aug.apply(clip)
        assert out.shape == clip.shape
        assert not np.allclose(out / np.max(np.abs(out)), clip / np.max(np.abs(clip)), atol=1e-2)


def test_rir_keeps_phrase_end_in_place(synthetic_rirs):
    """La réverbération ne retarde pas la phrase (son direct aligné)."""
    clip = np.zeros(TOTAL, np.float32)
    clip[20_000] = 1.0
    out = Augmenter(synthetic_rirs, [], seed=21, cfg=AugCfg(**{**OFF, "p_rir": 1.0})).apply(clip)
    assert abs(int(np.argmax(np.abs(out))) - 20_000) <= 2


def _t20(rir: np.ndarray) -> float:
    """RT60 estimé : intégration inverse de Schroeder, pente entre −5 et −25 dB × 3."""
    edc = np.cumsum((rir.astype(np.float64) ** 2)[::-1])[::-1]
    db = 10 * np.log10(edc / edc[0])
    return 3 * (int(np.argmax(db <= -25)) - int(np.argmax(db <= -5))) / SAMPLE_RATE


@pytest.mark.parametrize(
    "dims, rt60",
    [
        ((3.0, 3.0, 2.4), 0.9),  # petite pièce très réverbérante : ordre des images borné
        ((8.0, 7.0, 3.0), 0.9),
        ((5.0, 4.0, 2.7), 0.5),
        ((4.0, 6.0, 3.0), 0.7),
        ((3.0, 4.0, 2.5), 0.3),
    ],
)
def test_synthetic_rir_reaches_target_rt60(dims, rt60):
    rir = synthetic_rir(dims, rt60, src=(1.0, 1.0, 1.2), mic=(2.2, 2.1, 1.5), rng=np.random.default_rng(30))
    assert abs(_t20(rir) - rt60) <= 0.2 * rt60


def test_drawn_synthetic_rirs_reach_their_rt60():
    """Les RIR tirées par `load_rirs` suivent la décroissance visée (RT60 rendu par le tirage)."""
    from ifa_ww.augment import _draw_room

    rng = np.random.default_rng(31)
    for _ in range(4):
        dims, rt60, src, mic = _draw_room(rng)
        rir = synthetic_rir(dims, rt60, src, mic, rng)
        assert abs(_t20(rir) - rt60) <= 0.2 * rt60


def _rir_zip(path: Path, rirs: dict[str, bytes]) -> str:
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as z:
        for name, data in rirs.items():
            z.writestr(name, data)
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _openslr(tmp_path: Path, n: int = 5, **over) -> Path:
    decay = np.exp(-np.arange(4_000) / 400.0)
    rng = np.random.default_rng(22)
    members = {
        f"simulated_rirs_16k/smallroom/Room001/Room001-{i:05d}.wav": _wav_bytes(
            np.concatenate([np.zeros(30), 0.9 * decay * rng.standard_normal(4_000)])
        )
        for i in range(n)
    }
    members["simulated_rirs_16k/smallroom/rir_list"] = b"liste\n"
    sha = _rir_zip(tmp_path / "raw" / "openslr26_sim_rir" / "sim_rir_16k.zip", members)
    entry = _entry(
        id="openslr26_sim_rir",
        urls=["https://www.openslr.org/resources/26/sim_rir_16k.zip"],
        sha256={"sim_rir_16k.zip": sha},
        license="Apache-2.0",
    )
    entry.update(over)
    return _manifest(tmp_path / "datasets.json", entry)


def test_load_rirs_reads_openslr_zip(tmp_path):
    manifest = _openslr(tmp_path)
    rirs = load_rirs(tmp_path, n_synthetic=0, seed=23, n_openslr=3, manifest=manifest)
    assert len(rirs) == 3
    assert all(np.isclose(np.max(np.abs(r)), 1.0) and int(np.argmax(np.abs(r))) < 100 for r in rirs)
    again = load_rirs(tmp_path, n_synthetic=0, seed=23, n_openslr=3, manifest=manifest)
    assert all(np.array_equal(a, b) for a, b in zip(rirs, again))


def test_load_rirs_rejects_unverified_zip(tmp_path):
    manifest = _openslr(tmp_path, sha256={"sim_rir_16k.zip": "f" * 64})
    with pytest.raises(Exception, match="SHA-256"):
        load_rirs(tmp_path, n_synthetic=0, seed=0, n_openslr=2, manifest=manifest)


def test_load_rirs_license_gate(tmp_path):
    manifest = _openslr(tmp_path, commercial_ok=False, license="CC-BY-NC-4.0")
    with pytest.raises(LicenseError, match="openslr26_sim_rir"):
        load_rirs(tmp_path, n_synthetic=0, seed=0, n_openslr=2, manifest=manifest)


def test_load_rirs_refuses_eval_source(tmp_path):
    manifest = _openslr(tmp_path, use="eval")
    with pytest.raises(LicenseError, match="openslr26_sim_rir"):
        load_rirs(tmp_path, n_synthetic=0, seed=0, n_openslr=2, manifest=manifest)


def test_load_rirs_skips_oversized_member(tmp_path):
    """Un membre plus gros que la limite n'est jamais décompressé en entier."""
    members = {
        "simulated_rirs_16k/a/Room001-00001.wav": _wav_bytes(np.r_[1.0, np.zeros(100)]),
        "simulated_rirs_16k/a/Room001-00002.wav": _wav_bytes(np.zeros(9 * SAMPLE_RATE * 10)),
    }
    path = tmp_path / "raw" / "openslr26_sim_rir" / "sim_rir_16k.zip"
    sha = _rir_zip(path, members)
    manifest = _manifest(
        tmp_path / "datasets.json",
        _entry(id="openslr26_sim_rir", urls=["https://x.org/sim_rir_16k.zip"], sha256={"sim_rir_16k.zip": sha}),
    )
    rirs = load_rirs(tmp_path, n_synthetic=0, seed=0, n_openslr=5, manifest=manifest)
    assert len(rirs) == 1


def test_load_rirs_missing_zip(tmp_path):
    manifest = _openslr(tmp_path)
    (tmp_path / "raw" / "openslr26_sim_rir" / "sim_rir_16k.zip").unlink()
    with pytest.raises(FileNotFoundError, match="fetch openslr26_sim_rir"):
        load_rirs(tmp_path, n_synthetic=0, seed=0, n_openslr=2, manifest=manifest)


# --- Bruits d'entraînement : licence et filtres par clip ------------------------


def _fake_noise_sources(root: Path) -> Path:
    fsd = root / "raw" / "fsd50k"
    meta = fsd / "FSD50K.metadata"
    meta.mkdir(parents=True)
    dev = {
        "1001": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"},
        "1002": {"license": "http://creativecommons.org/licenses/by/3.0/"},
        "1003": {"license": "http://creativecommons.org/licenses/by-nc/3.0/"},
    }
    (meta / "dev_clips_info_FSD50K.json").write_text(json.dumps(dev), encoding="utf-8")
    ev = {"2001": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"}}
    (meta / "eval_clips_info_FSD50K.json").write_text(json.dumps(ev), encoding="utf-8")
    tone = _sine(1600)
    for rel in ("FSD50K.dev_audio/1001.wav", "FSD50K.dev_audio/1002.wav", "FSD50K.dev_audio/1003.wav",
                "FSD50K.eval_audio/2001.wav"):
        _write_wav(fsd / rel, tone)

    musan = root / "raw" / "musan" / "musan"
    (musan / "noise/free-sound").mkdir(parents=True)
    (musan / "noise/free-sound/LICENSE").write_text("All recordings are in the Public Domain\n", encoding="utf-8")
    _write_wav(musan / "noise/free-sound/noise-free-sound-0000.wav", tone)
    (musan / "speech/librivox").mkdir(parents=True)
    (musan / "speech/librivox/LICENSE").write_text("All in the Public Domain.\n", encoding="utf-8")
    _write_wav(musan / "speech/librivox/speech-librivox-0000.wav", tone)
    (musan / "music/fma").mkdir(parents=True)
    (musan / "music/fma/LICENSE").write_text("Public Domain\n", encoding="utf-8")
    _write_wav(musan / "music/fma/music-fma-0000.wav", tone)

    return _manifest(
        root / "datasets.json",
        _entry(id="fsd50k", urls=["https://x.org/FSD50K.dev_audio.zip"], sha256={}, clip_filter="fsd50k",
               license="CC0-1.0 / CC-BY-3.0 par clip"),
        _entry(id="musan", urls=["https://x.org/musan.tar.gz"], sha256={}, clip_filter="musan",
               license="CC-BY-4.0"),
    )


def test_training_noises_go_through_clip_filters(tmp_path):
    manifest = _fake_noise_sources(tmp_path)
    noises = training_noises(tmp_path, manifest=manifest)
    rel = sorted(p.relative_to(tmp_path / "raw").as_posix() for p in noises)
    # CC BY-NC écarté, FSD50K eval réservé à l'évaluation, MUSAN speech et music exclus.
    assert rel == [
        "fsd50k/FSD50K.dev_audio/1001.wav",
        "fsd50k/FSD50K.dev_audio/1002.wav",
        "musan/musan/noise/free-sound/noise-free-sound-0000.wav",
    ]


def test_training_noises_license_gate(tmp_path):
    manifest = _fake_noise_sources(tmp_path)
    doc = json.loads(manifest.read_text(encoding="utf-8"))
    doc["datasets"][1].update(commercial_ok=False, license="CC-BY-NC-4.0")
    manifest.write_text(json.dumps(doc), encoding="utf-8")
    with pytest.raises(LicenseError, match="musan"):
        training_noises(tmp_path, manifest=manifest)


def test_training_noises_not_extracted(tmp_path):
    manifest = _fake_noise_sources(tmp_path)
    for wav in (tmp_path / "raw" / "fsd50k").rglob("*.wav"):
        wav.unlink()
    with pytest.raises(FileNotFoundError, match="fsd50k"):
        training_noises(tmp_path, manifest=manifest)


# --- Babble (Common Voice FR) et écho (voix d'Ifa) -------------------------------


def _mp3(path: Path, audio: np.ndarray) -> Path:
    import soundfile as sf

    path.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(path), audio, SAMPLE_RATE, format="MP3")
    return path


def _tsv(path: Path, rows: list[tuple[str, str]]) -> None:
    lines = ["client_id\tpath\tsentence"] + [f"{c}\t{p}\tUne phrase." for c, p in rows]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _fake_common_voice(root: Path, **over) -> Path:
    cv = root / "raw" / "common_voice_fr" / "cv-corpus-25.0" / "fr"
    clips = cv / "clips"
    for name in ("a1.mp3", "a2.mp3", "b1.mp3", "t1.mp3", "c1.mp3"):
        _mp3(clips / name, _sine(4_000, freq=300.0))
    _tsv(cv / "train.tsv", [("aaa", "a1.mp3"), ("aaa", "a2.mp3"), ("bbb", "b1.mp3"), ("ttt", "t1.mp3"),
                            ("ccc", "c1.mp3"), ("ddd", "absent.mp3"), ("eee", "../evil.mp3")])
    _tsv(cv / "test.tsv", [("ttt", "t2.mp3")])
    entry = _entry(id="common_voice_fr", urls=["https://example.org/cv"], sha256={}, manual=True)
    entry.update(over)
    return _manifest(root / "datasets.json", entry)


def _cv_digest(client: str) -> str:
    return "cv:" + hashlib.sha256(f"ifa-ww:{client}".encode()).hexdigest()[:12]


def test_training_babble_excludes_test_speakers(tmp_path):
    manifest = _fake_common_voice(tmp_path)
    babble = training_babble(tmp_path, manifest=manifest, exclude_speakers={_cv_digest("ccc")})
    # `ttt` est un locuteur du split test, `ccc` une voix de test Chatterbox ;
    # les chemins absents ou hors de `clips/` sont écartés.
    assert sorted(p.name for p in babble) == ["a1.mp3", "a2.mp3", "b1.mp3"]
    assert all(p.parent.name == "clips" for p in babble)


def test_training_babble_limit_is_deterministic(tmp_path):
    manifest = _fake_common_voice(tmp_path)
    a = training_babble(tmp_path, manifest=manifest, limit=2, seed=1)
    assert len(a) == 2
    assert a == training_babble(tmp_path, manifest=manifest, limit=2, seed=1)


def test_training_babble_license_gate(tmp_path):
    manifest = _fake_common_voice(tmp_path, commercial_ok=False, license="CC-BY-NC-4.0")
    with pytest.raises(LicenseError, match="common_voice_fr"):
        training_babble(tmp_path, manifest=manifest)


def test_training_babble_refuses_eval_source(tmp_path):
    manifest = _fake_common_voice(tmp_path, use="eval")
    with pytest.raises(LicenseError, match="common_voice_fr"):
        training_babble(tmp_path, manifest=manifest)


def test_training_babble_requires_test_split(tmp_path):
    manifest = _fake_common_voice(tmp_path)
    next((tmp_path / "raw" / "common_voice_fr").rglob("test.tsv")).unlink()
    with pytest.raises(FileNotFoundError, match="test.tsv"):
        training_babble(tmp_path, manifest=manifest)


def test_babble_mp3_decoded_by_augmenter(tmp_path):
    manifest = _fake_common_voice(tmp_path)
    babble = training_babble(tmp_path, manifest=manifest)
    cfg = AugCfg(**{**OFF, "p_noise": 1.0, "p_babble": 1.0, "snr_db": (5.0, 5.0)})
    speech = _sine(freq=1500.0)
    out = Augmenter([], [], seed=32, cfg=cfg, babble=babble).apply(speech)
    assert abs(_snr_db(out, speech) - 5.0) <= 0.5


def _voice(vid: str, backend: str, model: str, speaker, split: str = "train") -> dict:
    return {"id": vid, "backend": backend, "model": model, "speaker": speaker, "license": "CC-BY-4.0",
            "split": split, "source_speaker": vid}


def _fake_echo(tmp_path: Path, **over) -> tuple[Path, Path, Path]:
    voices = tmp_path / "voices.json"
    voices.write_text(json.dumps({"version": 1, "voices": [
        _voice("kokoro-ff_siwis", "kokoro", "kokoro_v1", "ff_siwis"),
        _voice("kokoro-autre", "kokoro", "kokoro_v1", "ff_autre"),
        _voice("piper-x", "piper", "piper_fr_fr_mls_medium", 3),
    ]}), encoding="utf-8")
    entry = _entry(id="kokoro_v1", urls=["https://example.org/kokoro-v1.0.onnx"], sha256={},
                   license="Apache-2.0 ; voix ff_siwis : CC-BY-4.0")
    entry.update(over)
    manifest = _manifest(tmp_path / "datasets.json", entry)
    rows = [("000000.wav", "kokoro-ff_siwis"), ("000001.wav", "piper-x"), ("000002.wav", "kokoro-autre"),
            ("000003.wav", "kokoro-ff_siwis"), ("000004.wav", "kokoro-ff_siwis"), ("../x.wav", "kokoro-ff_siwis"),
            ("000009.wav", "kokoro-ff_siwis")]
    held, kept = _echo_texts()
    texts = [kept[0], kept[1], held[0], held[1], kept[2], kept[3], kept[4]]
    for split in ("train", "test"):
        dest = tmp_path / "clips" / "fa_stop" / "speech" / split / "tts"  # une source par dossier
        dest.mkdir(parents=True)
        for name, _ in rows[:5]:
            _write_wav(dest / name, _sine(4_000))
        (dest / "index.jsonl").write_text(
            "".join(json.dumps({"file": f, "text": t, "voice": v}) + "\n" for (f, v), t in zip(rows, texts)),
            encoding="utf-8")
    return tmp_path, manifest, voices


def _echo_texts() -> tuple[list[str], list[str]]:
    """Phrases tenues à l'écart (sha256 du texte normalisé % 10 == 0) et les autres."""
    held, kept = [], []
    for k in range(400):
        text = f"Voici la phrase numéro {k}."
        norm = f"voici la phrase numero {k}"
        (held if int(hashlib.sha256(norm.encode()).hexdigest(), 16) % 10 == 0 else kept).append(text)
    return held, kept


def test_training_echo_only_kokoro_siwis(tmp_path):
    out, manifest, voices = _fake_echo(tmp_path)
    echo = training_echo(out, manifest=manifest, voices_path=voices)
    rel = sorted(p.relative_to(out).as_posix() for p in echo)
    assert rel == ["clips/fa_stop/speech/train/tts/000000.wav", "clips/fa_stop/speech/train/tts/000004.wav"]


def test_echo_held_out_sentences_never_in_training(tmp_path):
    out, manifest, voices = _fake_echo(tmp_path)
    train = set(training_echo(out, manifest=manifest, voices_path=voices))
    held = set(eval_echo(out, manifest=manifest, voices_path=voices))
    assert [p.relative_to(out).as_posix() for p in sorted(held)] == ["clips/fa_stop/speech/train/tts/000003.wav"]
    assert train and held and not train & held
    held_texts, kept_texts = _echo_texts()
    assert all(echo_held_out(t) for t in held_texts) and not any(echo_held_out(t) for t in kept_texts)
    # Même phrase, autre ponctuation ou casse : même côté.
    assert echo_held_out(held_texts[0].upper().rstrip(".") + " !")
    assert 0.05 < len(held_texts) / 400 < 0.15


def test_training_echo_license_gate(tmp_path):
    out, manifest, voices = _fake_echo(tmp_path, commercial_ok=False, license="CC-BY-NC-4.0")
    with pytest.raises(LicenseError, match="kokoro_v1"):
        training_echo(out, manifest=manifest, voices_path=voices)


def test_training_echo_requires_clips(tmp_path):
    out, manifest, voices = _fake_echo(tmp_path)
    for idx in (out / "clips").rglob("index.jsonl"):
        idx.unlink()
    with pytest.raises(FileNotFoundError, match="ff_siwis"):
        training_echo(out, manifest=manifest, voices_path=voices)


# --- Déterminisme ---------------------------------------------------------------


def test_augment_deterministic(tmp_path, synthetic_rirs):
    rng = np.random.default_rng(24)
    noises = [_write_wav(tmp_path / f"n{i}.wav", 0.2 * rng.standard_normal(TOTAL)) for i in range(3)]
    babble = [_write_wav(tmp_path / f"b{i}.wav", 0.2 * rng.standard_normal(TOTAL)) for i in range(6)]
    cfg = AugCfg(p_bandlimit=0.5, p_babble=0.3)
    clips = [_sine(TOTAL, freq=f) for f in (220.0, 330.0, 550.0, 880.0)]

    def run(seed: int) -> list[np.ndarray]:
        aug = Augmenter(synthetic_rirs, noises, seed=seed, cfg=cfg, babble=babble)
        return [aug.apply(c) for c in clips]

    a, b, c = run(25), run(25), run(26)
    assert all(np.array_equal(x, y) for x, y in zip(a, b))
    assert not all(np.array_equal(x, y) for x, y in zip(a, c))
    assert all(x.dtype == np.float32 for x in a)


def test_default_cfg_values():
    cfg = AugCfg()
    assert (cfg.p_rir, cfg.snr_db, cfg.p_noise, cfg.gain_dbfs, cfg.p_bandlimit, cfg.p_babble) == (
        0.6, (-5.0, 30.0), 0.8, (-35.0, -3.0), 0.3, 0.2
    )
