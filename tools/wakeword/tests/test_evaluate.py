"""Évaluation : FA/h, faux rejets, règle de pause, flux continu du moteur.

Tout tourne sur un faux embedder et un faux classifieur (numpy) : ni torch, ni
modèles, ni téléchargement. Le test `silero_matches_rust_pin` exige le
modèle Silero (`IFA_MODELS_DIR` ou paquet `silero-vad`) ; il est ignoré sinon.
"""

from __future__ import annotations

import json
import zlib
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from scipy.io import wavfile

from ifa_ww import evaluate as ev
from ifa_ww.evaluate import (
    CHUNK,
    LEAD_MIN,
    TAIL_SAMPLES,
    EvalCfg,
    SegmenterCfg,
    counted_chunks,
    false_accepts_per_hour,
    false_reject_rate,
    pause_rule,
    positive_stream,
    scores_stream,
    segment_stream,
)
from ifa_ww.features import WINDOW, window_samples
from test_features import FakeEmbedder, _speech

SR = 16000
HERE = Path(__file__).resolve().parent.parent
REPO_MANIFEST = HERE / "datasets.json"


class FakeModel:
    """Classifieur factice : sigmoïde d'une projection fixe de la fenêtre."""

    def __init__(self, seed: int = 3, bias: float = 0.0):
        self._w = np.random.default_rng(seed).standard_normal(WINDOW * 96).astype(np.float32) / 8
        self.bias = bias

    def __call__(self, x: np.ndarray) -> np.ndarray:
        z = x.reshape(len(x), -1) @ self._w + self.bias
        return (1 / (1 + np.exp(-z)))[:, None]


class ConstModel:
    def __init__(self, value: float):
        self.value = value

    def __call__(self, x: np.ndarray) -> np.ndarray:
        return np.full((len(x), 1), self.value, np.float32)


# --- FA/h et faux rejets ------------------------------------------------------------


def _peaks(at_s: list[float], total_s: float) -> np.ndarray:
    scores = np.zeros(int(total_s * SR / CHUNK), np.float32)
    for t in at_s:
        scores[int(t * SR / CHUNK)] = 0.9
    return scores


def test_fa_per_hour_counts_refractory():
    close = _peaks([10.0, 10.5, 11.0], 60.0)  # 3 pics à 0,5 s : 1 détection
    assert false_accepts_per_hour(close, 0.5, hours=0.5) == pytest.approx(2.0)
    apart = _peaks([10.0, 15.0, 20.0], 60.0)  # 3 pics à 5 s : 3 détections
    assert false_accepts_per_hour(apart, 0.5, hours=0.5) == pytest.approx(6.0)
    assert false_accepts_per_hour(apart, 0.95, hours=0.5) == 0.0
    # Réfractaire mesurée depuis la dernière détection, pas depuis le dernier pic.
    chain = _peaks([10.0, 11.5, 13.0], 60.0)
    assert ev.count_detections(chain, 0.5) == 2
    with pytest.raises(ValueError):
        false_accepts_per_hour(apart, 0.5, hours=0.0)


def test_frr_counts_missed_clips():
    clips = [np.array([0.1, 0.7, 0.2]), np.array([0.1, 0.3]), np.array([0.6]), np.array([], np.float32)]
    assert false_reject_rate(clips, 0.5) == pytest.approx(0.5)  # le clip vide est un rejet
    assert false_reject_rate(clips, 0.65) == pytest.approx(0.75)
    assert false_reject_rate(clips, 0.05) == pytest.approx(0.25)
    with pytest.raises(ValueError):
        false_reject_rate([], 0.5)


# --- Règle de pause ------------------------------------------------------------------


def _peak_at(end_sample: int, n: int = 40) -> np.ndarray:
    scores = np.full(n, 0.05, np.float32)
    k = end_sample // CHUNK - 1  # le morceau qui finit à `end_sample`
    scores[k] = 0.95
    scores[k - 1] = 0.6
    return scores


def test_pause_rule_accepts_isolated():
    start = 2560
    end = start + int(0.6 * SR)  # parole de 600 ms, pic à la fin de la parole
    end = end // CHUNK * CHUNK
    assert pause_rule(_peak_at(end), start, end, 0.5)
    # Pic un peu après la fin de la parole (retard du classifieur) : accepté.
    assert pause_rule(_peak_at(end + 2 * CHUNK), start, end, 0.5)
    # Sous le seuil : jamais.
    assert not pause_rule(_peak_at(end), start, end, 0.99)


def test_pause_rule_rejects_continuation():
    start, peak_end = 2560, 2560 + 7680
    speech_end = peak_end + int(0.5 * SR)  # la parole continue 500 ms après le pic
    assert not pause_rule(_peak_at(peak_end), start, speech_end, 0.5)
    assert pause_rule(_peak_at(peak_end), start, peak_end + 3840, 0.5)  # 240 ms : la limite


def test_pause_rule_rejects_long_lead():
    start = 1280
    peak_end = start + int(1.4 * SR)  # pic 1,4 s après le début de la parole
    peak_end = -(-peak_end // CHUNK) * CHUNK
    assert not pause_rule(_peak_at(peak_end), start, peak_end, 0.5)
    ok_end = start + SR  # 1 s : la limite
    assert pause_rule(_peak_at(ok_end, 40), ok_end - SR, ok_end, 0.5)


def test_pause_rule_uses_chunk_ends_in_segment():
    """Grille du flux décalée par rapport au segment : `chunk_ends` donne la fin
    de chaque morceau retenu en échantillons du segment (règle commune)."""
    scores = np.array([0.1, 0.9, 0.2], np.float32)
    ends = np.array([700, 1980, 3260])
    assert pause_rule(scores, 0, 1980 + 3840, 0.5, chunk_ends=ends)
    assert not pause_rule(scores, 0, 1980 + 3841, 0.5, chunk_ends=ends)
    with pytest.raises(ValueError):
        pause_rule(scores, 0, 100, 0.5, chunk_ends=ends[:2])


# --- Règle commune morceaux ↔ segment ------------------------------------------------------


def test_counted_chunks_rule():
    # Portée [a, b) : morceaux dont la fin e vérifie a < e ≤ b + 240 ms.
    sl = counted_chunks(1280, 2560, 100)
    assert (sl.start, sl.stop) == (1, 1 + 1 + 3)  # fins 2560, 3840, 5120, 6400
    sl = counted_chunks(1281, 2561, 100)
    ends = (np.arange(sl.start, sl.stop) + 1) * CHUNK
    assert ends.min() > 1281 and ends.max() <= 2561 + TAIL_SAMPLES
    assert ((sl.start) * CHUNK <= 1281) and ((sl.stop + 1) * CHUNK > 2561 + TAIL_SAMPLES)
    assert counted_chunks(0, 1000, 3).stop == 3  # borné par la longueur du flux


# --- Flux ------------------------------------------------------------------------------


def test_first_five_scores_zeroed():
    emb = FakeEmbedder()
    audio = _speech(1.5)
    scores = scores_stream(ConstModel(1.0), emb, audio)
    assert len(scores) == -(-len(audio) // CHUNK)
    assert scores[:5].tolist() == [0.0] * 5
    assert np.all(scores[5:] == 1.0)


def test_scores_stream_window_semantics():
    """Score du morceau k = classifieur(16 derniers embeddings, amorce comprise)."""
    emb, model = FakeEmbedder(), FakeModel()
    audio = _speech(1.2, seed=4)
    scores = scores_stream(model, emb, audio)
    window = emb.primed_window()
    for k, e in enumerate(emb.stream(audio)):
        window = np.concatenate([window[1:], e[None]])
        if k >= 5:
            assert scores[k] == pytest.approx(float(model(window[None])[0, 0]), abs=1e-6)


def test_frr_clip_scored_in_continuous_stream():
    emb, model = FakeEmbedder(), FakeModel()
    rng = np.random.default_rng(0)
    clip = _speech(0.6, seed=9) * 0.5
    case = positive_stream(clip, "clean", rng, ev.ConditionSources())
    assert case.start >= LEAD_MIN == window_samples() == 31712
    assert len(case.audio) - case.end >= CHUNK + TAIL_SAMPLES
    np.testing.assert_allclose(case.audio[case.start : case.end], (case.speech + case.background)[case.start : case.end])

    full = scores_stream(model, emb, case.audio)
    kept = ev.clip_scores(model, emb, case)
    sl = counted_chunks(case.start, case.end, len(full))
    np.testing.assert_array_equal(kept, full[sl])
    assert sl.start >= 5  # aucun des 5 scores forcés à 0 dans le clip
    assert np.all(kept > 0)
    # Le même clip seul, état remis à zéro, donne d'autres scores (grille alignée
    # pour comparer morceau à morceau).
    aligned_start = -(-LEAD_MIN // CHUNK) * CHUNK
    audio = np.concatenate([case.background[:aligned_start], clip, case.background[: CHUNK + TAIL_SAMPLES]])
    s_full = scores_stream(model, emb, audio)[aligned_start // CHUNK :]
    s_alone = scores_stream(model, emb, audio[aligned_start:])
    assert not np.allclose(s_full[: len(s_alone)], s_alone, atol=1e-4)


def _noise_file(path: Path, seconds: float = 12.0, seed: int = 5) -> np.ndarray:
    x = (np.random.default_rng(seed).standard_normal(int(seconds * SR)) * 0.1).astype(np.float32)
    path.parent.mkdir(parents=True, exist_ok=True)
    wavfile.write(path, SR, x)
    return x


def test_positive_stream_background_is_one_continuous_signal(tmp_path):
    """Bruit mêlé sur amorce + clip + queue en un seul signal : une tranche
    contiguë du fichier, sans couture aux bords du clip."""
    noise = _noise_file(tmp_path / "n.wav").astype(np.float64)
    sources = ev.ConditionSources(noises=[tmp_path / "n.wav"])
    clip = _speech(0.5, seed=2) * 0.5
    for cond, snr in (("noise_0db", 0.0), ("noise_10db", 10.0)):
        case = positive_stream(clip, cond, np.random.default_rng(1), sources)
        n = len(case.audio)
        assert case.start >= LEAD_MIN and n - case.end >= CHUNK + TAIL_SAMPLES
        np.testing.assert_allclose(case.audio, case.speech + case.background, atol=1e-6)
        assert not np.any(case.speech[: case.start]) and not np.any(case.speech[case.end :])
        corr = np.correlate(noise, case.background, mode="valid")
        off = int(np.argmax(np.abs(corr)))
        ref = noise[off : off + n]
        g = float(np.dot(case.background, ref) / np.dot(ref, ref))
        resid = case.background - g * ref
        assert np.sqrt(np.mean(resid**2)) < 0.05 * np.sqrt(np.mean(case.background**2))  # reste : le fond très faible
        p_s = ev._active_power(case.speech[case.start : case.end])
        p_n = float(np.mean((g * ref) ** 2))
        assert 10 * np.log10(p_s / p_n) == pytest.approx(snr, abs=0.5)


def test_positive_stream_echo_and_far_field(tmp_path):
    echo = [tmp_path / f"e{i}.wav" for i in range(3)]
    for i, p in enumerate(echo):
        wavfile.write(p, SR, (_speech(1.3, seed=20 + i) * 0.4).astype(np.float32))
    rir = np.zeros(4000, np.float32)
    rir[0], rir[1500] = 1.0, 0.5
    sources = ev.ConditionSources(echo=echo, rirs=[rir])
    clip = _speech(0.5, seed=3) * 0.5
    for cond in ("echo_0db", "echo_-6db"):
        case = positive_stream(clip, cond, np.random.default_rng(2), sources)
        # La voix d'Ifa couvre aussi l'amorce et la queue.
        assert np.sqrt(np.mean(case.background[: case.start] ** 2)) > 1e-3
        assert np.sqrt(np.mean(case.background[case.end :] ** 2)) > 1e-3
    far = positive_stream(clip, "far_field", np.random.default_rng(2), sources)
    assert far.end - far.start == len(clip)  # portée = clip sec
    assert np.abs(far.speech[far.end : far.end + 1500]).max() > 0  # la réverbération déborde dans la queue
    assert len(far.audio) - far.end >= ev.TAIL_MIN
    dry = positive_stream(clip, "clean", np.random.default_rng(2), sources)
    assert not np.allclose(far.speech[far.start : far.end] / np.abs(far.speech).max(),
                           dry.speech[dry.start : dry.end] / np.abs(dry.speech).max(), atol=1e-3)
    with pytest.raises(ValueError, match="condition"):
        positive_stream(clip, "underwater", np.random.default_rng(0), sources)
    with pytest.raises(FileNotFoundError):
        positive_stream(clip, "noise_0db", np.random.default_rng(0), ev.ConditionSources())


def test_far_field_rir_distance():
    rng = np.random.default_rng(0)
    dims, rt60, src, mic = ev.far_field_room(rng)
    assert 3.0 <= float(np.linalg.norm(src - mic)) <= 5.0
    assert np.all(src > 0) and np.all(src < dims) and 0.2 <= rt60 <= 0.9


# --- Segmenteur (même règles que `Segmenter` en Rust) ------------------------------------------


def test_segmenter_speech_bounds():
    probs = np.array([0.0] * 10 + [0.9] * 20 + [0.0] * 12, np.float32)
    segs = segment_stream(probs, len(probs) * 512)
    assert len(segs) == 1
    s = segs[0]
    assert s.start == 0  # pré-roll : 10 trames (5120 échantillons, 300 ms arrondis à la trame)
    assert s.speech_start == 5120 and s.speech_end == 5120 + 20 * 512
    assert s.length == (10 + 20 + 8) * 512  # clos après 8 trames (≥ 250 ms) sous 0,35
    assert not s.truncated


def test_segmenter_rules():
    # Parole trop courte (< 250 ms) : jetée.
    assert segment_stream(np.array([0.0] * 5 + [0.9] * 5 + [0.0] * 12, np.float32), 22 * 512) == []
    # Ouverture et parole à ≥ 0,5 (comme `Segmenter::push`) ; hystérésis 0,35.
    probs = np.array([0.0] * 20 + [0.5] + [0.9] * 10 + [0.4] * 9 + [0.9] * 2 + [0.0] * 8, np.float32)
    [s] = segment_stream(probs, len(probs) * 512)
    assert s.start == (20 - 10) * 512  # la trame à 0,5 ouvre ; pré-roll de 10 trames avant elle
    assert s.speech_start == 10 * 512
    assert s.speech_end == (10 + 1 + 10 + 9 + 2) * 512
    # Juste sous 0,5 : n'ouvre pas, reste dans le pré-roll.
    probs[20] = 0.4999
    [s] = segment_stream(probs, len(probs) * 512)
    assert s.start == (21 - 10) * 512 and s.speech_start == 10 * 512
    # Fin de flux pendant la parole : segment rendu (jamais d'acceptation perdue).
    [s] = segment_stream(np.array([0.9] * 20, np.float32), 20 * 512)
    assert s.length == 20 * 512 and not s.truncated
    # Segment trop long : coupé (`truncated`).
    cfg = SegmenterCfg(max_segment_ms=640)
    segs = segment_stream(np.array([0.9] * 50 + [0.0] * 10, np.float32), 60 * 512, cfg)
    assert segs[0].truncated and segs[0].length == 20 * 512


def test_segment_wakes_with_stream_grid():
    """Décision d'un segment : morceaux retenus par la règle commune, pic en
    échantillons du segment, segment tronqué refusé."""
    n_chunks = 60
    scores = np.full(n_chunks, 0.05, np.float32)
    seg = ev.Segment(start=20 * CHUNK + 300, length=30000, speech_start=4800, speech_end=4800 + 8000, truncated=False)
    peak_k = (seg.start + seg.speech_end) // CHUNK  # fin du morceau juste après la fin de la parole
    scores[peak_k] = 0.9
    assert ev.segment_wakes(scores, seg, 0.5)
    assert ev.segment_any(scores, seg, 0.5)
    import dataclasses

    assert not ev.segment_wakes(scores, dataclasses.replace(seg, truncated=True), 0.5)
    late = scores.copy()
    late[peak_k] = 0.05
    late[peak_k + 4] = 0.9  # fin du morceau > fin de parole + 240 ms : hors du segment
    assert not ev.segment_any(late, seg, 0.5)


# --- Choix du seuil ----------------------------------------------------------------------------


def test_select_is_machine_independent(tmp_path):
    """Même tirage de fichiers quel que soit le dossier de données."""
    picks = []
    for root in (tmp_path / "a" / "data", tmp_path / "ailleurs"):
        files = [_wav(root / "raw" / "voxpopuli_fr" / f"s{i}" / f"{i}.wav", np.full(1600, 0.1)) for i in range(12)]
        picks.append([p.relative_to(root).as_posix() for p in ev._select(files, 0.4 / 3600, 0, root)])
    assert picks[0] == picks[1] and 0 < len(picks[0]) < 12


def test_poisson_upper_bound():
    assert ev.poisson_upper(0) == pytest.approx(2.9957, abs=1e-3)
    assert ev.poisson_upper(5) == pytest.approx(10.513, abs=1e-2)


def test_recommended_threshold_is_smallest_meeting_target():
    curve = [
        {"threshold": 0.3, "fa_per_hour": {"fr": 2.0, "en": 0.1, "noise": 0.0}},
        {"threshold": 0.5, "fa_per_hour": {"fr": 0.4, "en": 0.9, "noise": 0.0}},
        {"threshold": 0.6, "fa_per_hour": {"fr": 0.3, "en": 0.4, "noise": 0.2}},
        {"threshold": 0.9, "fa_per_hour": {"fr": 0.0, "en": 0.0, "noise": 0.0}},
    ]
    assert ev.recommend_threshold(curve, 0.5) == (0.6, True)
    assert ev.recommend_threshold(curve[:2], 0.05) == (0.5, False)  # aucun : le moins de FA/h


# --- Silero ------------------------------------------------------------------------------------


def test_silero_model_pinned_like_the_app():
    assert ev.SILERO_SHA256 == "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3"


def test_silero_rejects_wrong_model(tmp_path):
    bad = tmp_path / "silero_vad.onnx"
    bad.write_bytes(b"not a model")
    with pytest.raises(ev.ChecksumError):
        ev.SileroVad(bad)


@pytest.mark.skipif(ev.silero_path(required=False) is None, reason="modèle Silero absent (IFA_MODELS_DIR, extra train)")
def test_silero_detects_speech():
    vad = ev.SileroVad()
    audio = np.concatenate([np.zeros(SR), _speech(1.0) * 0.5, np.zeros(SR)]).astype(np.float32)
    probs = vad.probs(audio)
    assert len(probs) == len(audio) // 512
    assert probs[: SR // 512 - 2].max() < 0.5
    assert probs[SR // 512 + 2 : 2 * SR // 512 - 2].max() > 0.5
    [seg] = segment_stream(probs, len(audio))
    assert abs(seg.start + seg.speech_start - SR) < 0.1 * SR
    assert abs(seg.start + seg.speech_end - 2 * SR) < 0.15 * SR


# --- Bout à bout ------------------------------------------------------------------------------


def _wav(path: Path, x: np.ndarray) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    wavfile.write(path, SR, np.asarray(x, np.float32))
    return path


def _fake_eval_tree(root: Path) -> None:
    raw = root / "raw"
    long = lambda s, seed: _speech(s, seed=seed) * 0.5  # noqa: E731
    _wav(raw / "voxpopuli_fr" / "fr" / "2020" / "a.wav", long(9.0, 1))
    _wav(raw / "voxpopuli_fr" / "fr" / "2020" / "b.wav", long(9.0, 2))
    mls = raw / "mls_fr" / "mls_french_opus"
    _wav(mls / "test/audio/10/1/10_1_000001.wav", long(3.0, 3))
    _wav(mls / "test/audio/10/1/10_1_000002.wav", long(3.0, 4))
    _wav(mls / "train/audio/11/1/11_1_000001.wav", long(3.0, 5))  # jamais lu
    ls = raw / "librispeech_test_clean" / "LibriSpeech" / "test-clean" / "1" / "2"
    ls.mkdir(parents=True)
    sf.write(ls / "1-2-0000.flac", long(4.0, 6), SR)
    fsd = raw / "fsd50k"
    meta = fsd / "FSD50K.metadata" / "collection"
    meta.mkdir(parents=True)
    (meta / "eval_clips_info_FSD50K.json").write_text(
        json.dumps({"7": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"},
                    "8": {"license": "http://creativecommons.org/licenses/by-nc/3.0/"}}), encoding="utf-8")
    (meta / "dev_clips_info_FSD50K.json").write_text(
        json.dumps({"1": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"}}), encoding="utf-8")
    _noise_file(fsd / "FSD50K.eval_audio" / "7.wav", 8.0, 7)
    _noise_file(fsd / "FSD50K.eval_audio" / "8.wav", 8.0, 8)  # CC BY-NC : écarté
    _noise_file(fsd / "FSD50K.dev_audio" / "1.wav", 8.0, 9)  # vu à l'entraînement : écarté
    dest = root / "clips" / "ifa" / "positive" / "test" / "tts"
    rows = []
    for i in range(6):
        _wav(dest / f"{i:06d}.wav", _speech(0.5, seed=zlib.crc32(f"p{i}".encode())) * 0.6)
        rows.append(json.dumps({"file": f"{i:06d}.wav", "text": "Ifa", "voice": "t", "speed": 1.0, "pitch": 0.0}))
    (dest / "index.jsonl").write_text("\n".join(rows) + "\n", encoding="utf-8")
    real = root / "real" / "ifa"
    _wav(real / "take1.wav", np.concatenate([np.zeros(8000), _speech(0.5, seed=50) * 0.3, np.zeros(8000)]))


def _fake_voices(path: Path) -> Path:
    voices = [
        {"id": f"t{i}", "backend": "fake", "model": "fake", "speaker": f"s{i}", "license": "CC0-1.0",
         "split": "test", "source_speaker": f"fake:t{i}"}
        for i in range(2)
    ] + [{"id": "tr", "backend": "fake", "model": "fake", "speaker": "x", "license": "CC0-1.0",
          "split": "train", "source_speaker": "fake:tr"}]
    path.write_text(json.dumps({"version": 1, "voices": voices}), encoding="utf-8")
    return path


class FakeVad:
    """Probabilité de parole = énergie de la trame."""

    def probs(self, audio: np.ndarray) -> np.ndarray:
        n = len(audio) // 512
        e = np.sqrt(np.mean(np.asarray(audio[: n * 512]).reshape(n, 512) ** 2, axis=1))
        return np.clip(e / 0.02, 0, 1).astype(np.float32)


def _cfg(**kw) -> EvalCfg:
    base = dict(
        model="ifa",
        fa_hours={"voxpopuli_fr": 9.0 / 3600, "mls_fr_test": None, "librispeech_test_clean": None, "fsd50k_eval": None},
        max_positives=4,
        vodun_voices=1,
        far_rirs=2,
        target_fa_per_hour=1e9,
        thresholds=[0.2, 0.5, 0.8],
    )
    base.update(kw)
    return EvalCfg(**base)


def test_evaluate_writes_report(tmp_path, monkeypatch):
    _fake_eval_tree(tmp_path)
    voices = _fake_voices(tmp_path / "voices.json")
    seen: list[Path] = []
    real_read = ev.augment._read_audio
    monkeypatch.setattr(ev.augment, "_read_audio", lambda p: seen.append(Path(p)) or real_read(p))
    monkeypatch.setattr(ev, "VODUN_EVAL", ev.VODUN_EVAL[:3])
    ckpt = tmp_path / "runs" / "ifa" / "v1" / "step_10.pt"
    ckpt.parent.mkdir(parents=True)
    ckpt.write_bytes(b"ckpt")
    report = ev.evaluate(
        ckpt, _cfg(), tmp_path, model=FakeModel(bias=-1.0), embedder=FakeEmbedder(), vad=FakeVad(),
        voices_path=voices, manifest=REPO_MANIFEST,
    )
    out = json.loads((ckpt.parent / "report.json").read_text(encoding="utf-8"))
    assert out == json.loads(json.dumps(report))
    assert report["model"] == "ifa" and report["run"] == "v1" and report["checkpoint"] == "step_10.pt"
    assert set(report["fa_per_hour"]) == {"fr", "en", "noise"}
    assert report["hours"]["fr"] == pytest.approx((9.0 + 6.0) / 3600, rel=0.01)  # 1 fichier VoxPopuli + MLS test
    assert report["hours"]["noise"] == pytest.approx(8.0 / 3600, rel=0.01)
    assert set(report["frr"]) == {"clean", "noise_10db", "noise_0db", "far_field"}
    assert all(0.0 <= v <= 1.0 for v in report["frr"].values())
    assert report["n_positives"] == 4
    va = report["vodun_accept_rate"]
    assert va["n"] == 3 and 0 <= va["with_pause_rule"] <= va["without_pause_rule"] <= 1
    assert report["real_frr"]["n"] == 1 and 0 <= report["real_frr"]["frr_pause_rule"] <= 1
    assert set(report["frr_pause_rule"]) == {"clean", "noise_10db", "noise_0db"}
    for row in report["frr_pause_rule"].values():
        assert 0 <= row["rule_only"] <= row["frr"] <= 1
    assert "sans porte d'énergie" in report["conditions"]["vad"]
    assert set(report["fa_detections"]) == {"fr", "en", "noise"}
    for k, n in report["fa_detections"].items():
        assert report["fa_per_hour"][k] == pytest.approx(n / report["hours"][k])
        assert report["fa_per_hour_upper95"][k] == pytest.approx(ev.poisson_upper(n) / report["hours"][k])
    assert [r["threshold"] for r in report["curve"]] == [0.2, 0.5, 0.8]
    assert report["threshold"] == 0.2 and report["meets_target"]
    names = {p.name for p in seen}
    assert "11_1_000001.wav" not in names and "8.wav" not in names and "1.wav" not in names
    assert "7.wav" in names and "10_1_000002.wav" in names


def test_evaluate_fa_stop_has_echo_conditions_and_no_vodun(tmp_path):
    _fake_eval_tree(tmp_path)
    voices = _fake_voices(tmp_path / "voices.json")
    src = tmp_path / "clips" / "ifa" / "positive" / "test"
    dst = tmp_path / "clips" / "fa_stop" / "positive" / "test"
    dst.parent.mkdir(parents=True)
    src.rename(dst)
    echo = [_wav(tmp_path / "echo" / f"{i}.wav", _speech(1.5, seed=60 + i) * 0.4) for i in range(2)]
    ckpt = tmp_path / "runs" / "fa_stop" / "v1" / "step_1.pt"
    ckpt.parent.mkdir(parents=True)
    ckpt.write_bytes(b"x")
    report = ev.evaluate(
        ckpt, _cfg(model="fa_stop"), tmp_path, model=FakeModel(), embedder=FakeEmbedder(), vad=FakeVad(),
        voices_path=voices, manifest=REPO_MANIFEST, echo=echo,
    )
    assert set(report["frr"]) == {"clean", "noise_10db", "noise_0db", "far_field", "echo_0db", "echo_-6db"}
    assert report["vodun_accept_rate"] is None
    assert report["real_frr"] is None


def test_evaluate_requires_eval_data(tmp_path):
    ckpt = tmp_path / "step_1.pt"
    ckpt.write_bytes(b"x")
    with pytest.raises(FileNotFoundError, match="voxpopuli_fr"):
        ev.evaluate(ckpt, _cfg(), tmp_path, model=FakeModel(), embedder=FakeEmbedder(), vad=FakeVad(),
                    voices_path=_fake_voices(tmp_path / "v.json"), manifest=REPO_MANIFEST)


def test_load_eval_cfg_from_repo_configs():
    for m, target in (("ifa", 0.5), ("he_fa", 0.5), ("fa_stop", 1.0)):
        cfg = ev.load_eval_cfg(HERE / "configs" / f"{m}.yaml")
        assert cfg.model == m and cfg.target_fa_per_hour == target
        assert cfg.fa_hours["voxpopuli_fr"] >= 20 and cfg.fa_hours["fsd50k_eval"] == 2.0


def test_load_eval_cfg_rejects_unknown_keys(tmp_path):
    p = tmp_path / "c.yaml"
    p.write_text("model: ifa\neval:\n  bogus: 1\n", encoding="utf-8")
    with pytest.raises(ValueError, match="bogus"):
        ev.load_eval_cfg(p)


def test_eval_cli_resolves_best_checkpoint(tmp_path, monkeypatch):
    from ifa_ww import cli

    run = tmp_path / "runs" / "ifa" / "v2"
    run.mkdir(parents=True)
    (run / "best.json").write_text(json.dumps({"step": 3000}), encoding="utf-8")
    (run / "step_3000.pt").write_bytes(b"x")
    seen = {}

    def fake_evaluate(ckpt, cfg, root, **kw):
        seen.update(ckpt=ckpt, cfg=cfg, root=root)
        return {"threshold": 0.5, "fa_per_hour": {}, "frr": {}}

    monkeypatch.setattr(ev, "evaluate", fake_evaluate)
    assert cli.main(["eval", "--config", str(HERE / "configs" / "ifa.yaml"), "--run", "v2", "--data", str(tmp_path)]) == 0
    assert seen["ckpt"] == run / "step_3000.pt" and seen["cfg"].model == "ifa"
    assert cli.main(["eval", "--config", str(HERE / "configs" / "ifa.yaml"), "--run", "nope", "--data", str(tmp_path)]) == 1


def test_evaluate_loads_wakenet_checkpoint(tmp_path):
    torch = pytest.importorskip("torch", reason="torch absent : extra `train`")
    from ifa_ww.model import WakeNet

    _fake_eval_tree(tmp_path)
    ckpt = tmp_path / "runs" / "ifa" / "v1" / "step_5.pt"
    ckpt.parent.mkdir(parents=True)
    torch.manual_seed(0)
    net = WakeNet(8, 1)
    torch.save({"model": net.state_dict(), "config": {"model": "ifa", "layer_dim": 8, "n_blocks": 1}}, ckpt)
    report = ev.evaluate(ckpt, _cfg(), tmp_path, embedder=FakeEmbedder(), vad=FakeVad(),
                         voices_path=_fake_voices(tmp_path / "v.json"), manifest=REPO_MANIFEST)
    assert report["n_positives"] == 4 and report["checkpoint"] == "step_5.pt"
    import shutil

    shutil.copytree(tmp_path / "clips" / "ifa", tmp_path / "clips" / "fa_stop")
    with pytest.raises(ValueError, match="fa_stop"):  # point de contrôle d'un autre modèle
        ev.evaluate(ckpt, _cfg(model="fa_stop"), tmp_path, embedder=FakeEmbedder(), vad=FakeVad(), echo=[],
                    voices_path=_fake_voices(tmp_path / "v.json"), manifest=REPO_MANIFEST)


def test_fa_stream_embeddings_cached_across_models(tmp_path, monkeypatch):
    _fake_eval_tree(tmp_path)
    voices = _fake_voices(tmp_path / "voices.json")
    monkeypatch.setattr(ev, "VODUN_EVAL", ev.VODUN_EVAL[:1])
    ckpt = tmp_path / "runs" / "ifa" / "v1" / "step_1.pt"
    ckpt.parent.mkdir(parents=True)
    ckpt.write_bytes(b"x")
    cache = tmp_path / "cache"
    kw = dict(embedder=FakeEmbedder(), vad=FakeVad(), voices_path=voices, manifest=REPO_MANIFEST)
    first = ev.evaluate(ckpt, _cfg(), tmp_path, model=FakeModel(bias=-1.0), cache_dir=cache, **kw)
    assert list(cache.glob("*.npy"))
    seen: list[str] = []
    real_read = ev.augment._read_audio
    monkeypatch.setattr(ev.augment, "_read_audio", lambda p: seen.append(Path(p).name) or real_read(p))
    again = ev.evaluate(ckpt, _cfg(), tmp_path, model=FakeModel(bias=-1.0), cache_dir=cache, **kw)
    assert again["fa_per_hour"] == first["fa_per_hour"] and again["hours"] == first["hours"]
    assert "a.wav" not in seen and "10_1_000001.wav" not in seen  # flux de FA/h relus depuis le cache
    no_cache = ev.evaluate(ckpt, _cfg(), tmp_path, model=FakeModel(bias=-1.0), **kw)
    assert no_cache["fa_per_hour"] == first["fa_per_hour"]
    other = ev.evaluate(ckpt, _cfg(), tmp_path, model=FakeModel(seed=9), cache_dir=cache, **kw)
    assert other["curve"] != first["curve"]  # autre classifieur, mêmes embeddings


def test_stream_cache_versioned_and_robust(tmp_path, monkeypatch):
    files = [_wav(tmp_path / "raw" / "s" / f"{i}.wav", _speech(1.0, seed=i) * 0.3) for i in range(2)]
    cache, emb = tmp_path / "cache", FakeEmbedder()
    first, n = ev._stream_embeddings(emb, files, tmp_path, cache, REPO_MANIFEST)
    [npy] = list(cache.glob("*.npy"))
    reads: list[str] = []
    real_read = ev.augment._read_audio
    monkeypatch.setattr(ev.augment, "_read_audio", lambda p: reads.append(Path(p).name) or real_read(p))
    again, _ = ev._stream_embeddings(emb, files, tmp_path, cache, REPO_MANIFEST)
    assert not reads and np.array_equal(again, first)
    npy.write_bytes(b"not a npy")  # damaged entry: recomputed, no error
    fixed, n2 = ev._stream_embeddings(emb, files, tmp_path, cache, REPO_MANIFEST)
    assert reads and np.array_equal(fixed, first) and n2 == n
    reads.clear()
    monkeypatch.setattr(ev, "STREAM_VERSION", ev.STREAM_VERSION + 1)  # other semantics: other entry
    ev._stream_embeddings(emb, files, tmp_path, cache, REPO_MANIFEST)
    assert reads and len(list(cache.glob("*.npy"))) == 2
    assert not list(cache.glob("*.tmp*"))
