"""Phrases, voix et génération des clips.

Les tests par défaut utilisent le moteur factice `tts/fake` (sinus modulé) :
aucun modèle n'est téléchargé. Les tests `-m tts` utilisent les vrais modèles
(Piper, Kokoro) déjà téléchargés dans `$IFA_WW_DATA`.
"""

from __future__ import annotations

import json
import logging
import os
import wave
from pathlib import Path

import numpy as np
import pytest

from ifa_ww.manifest import LicenseError, load_manifest
from ifa_ww.phrases import ADVERSARIAL, MODELS, POSITIVES, VODUN_EVAL, mentions_wake_word, normalize
from ifa_ww.synth import (
    CARRIERS,
    Voice,
    extract_target,
    extracted_max_seconds,
    listening_sheet,
    load_clip_index,
    word_spans,
    chatterbox_voices,
    check_voice_licenses,
    generate,
    load_voices,
    max_seconds,
    pitch_shift,
    synthesize,
    time_stretch,
)
from ifa_ww.tts import chatterbox as chatterbox_backend
from ifa_ww.tts import fake

HERE = Path(__file__).resolve().parent.parent
REPO_VOICES = HERE / "voices.json"
REPO_MANIFEST = HERE / "datasets.json"


def _write_voices(path: Path, *voices: dict) -> Path:
    path.write_text(json.dumps({"version": 1, "voices": list(voices)}), encoding="utf-8")
    return path


def _fake_voice(vid: str, split: str = "train", speaker="a", **over) -> dict:
    v = {
        "id": vid,
        "backend": "fake",
        "model": "fake",
        "speaker": speaker,
        "license": "CC0-1.0",
        "split": split,
        "source_speaker": f"fake:{vid}",
    }
    v.update(over)
    return v


@pytest.fixture
def fake_voices(tmp_path) -> Path:
    return _write_voices(
        tmp_path / "voices.json",
        _fake_voice("f1"),
        _fake_voice("f2", speaker="b"),
        _fake_voice("f3", split="test", speaker="c"),
    )


def _read_wav(path: Path) -> tuple[np.ndarray, int, int]:
    with wave.open(str(path), "rb") as w:
        frames = w.readframes(w.getnframes())
        return np.frombuffer(frames, dtype="<i2"), w.getframerate(), w.getnchannels()


def _index(directory: Path) -> list[dict]:
    return [json.loads(line) for line in (directory / "index.jsonl").read_text(encoding="utf-8").splitlines()]


# --- Phrases ---------------------------------------------------------------


def test_phrases_have_no_overlap():
    assert set(MODELS) == {"ifa", "he_fa", "fa_stop"}
    for m in MODELS:
        positives = {normalize(p) for p in POSITIVES[m]}
        for phrase in [*ADVERSARIAL[m], *VODUN_EVAL]:
            assert normalize(phrase) not in positives, (m, phrase)


def test_ifa_and_he_fa_are_mutual_adversarials():
    assert "Hé Fa" in ADVERSARIAL["ifa"]
    assert "Ifa" in ADVERSARIAL["he_fa"]


def test_wake_words_are_stop_adversarials():
    # The stop model must not fire on a wake word or on « Ifa, <command> ».
    negatives = ADVERSARIAL["fa_stop"]
    assert {"Ifa", "Hé Fa"} <= set(negatives)
    openings = [p for p in negatives if normalize(p).startswith("ifa ")]
    assert len(openings) >= 3 and all("stop" not in normalize(p) for p in openings)


def test_vodun_eval_sentences():
    assert len(VODUN_EVAL) >= 30
    assert len(set(VODUN_EVAL)) == len(VODUN_EVAL)
    for s in VODUN_EVAL:
        n = normalize(s)
        assert n.startswith(("ifa ", "et fa ", "le fa ")) or n.endswith((" ifa", " le fa")), s
        assert len(n.split()) >= 3, s  # une phrase, pas un mot d'éveil isolé


def test_normalize_and_wake_word_detection():
    assert normalize("Hé, Fa !") == "he fa"
    assert normalize("Fâ") == "fa"
    assert mentions_wake_word("Il faut consulter le Fa.")
    assert mentions_wake_word("C'est ce que dit Ifa")
    assert not mentions_wake_word("Il fait beau et le café est facile à faire.")


# --- Voix ------------------------------------------------------------------


def test_voices_never_in_train():
    voices = load_voices(REPO_VOICES)
    by_id = {v.id: v for v in voices}
    train = {v.source_speaker for v in voices if v.split == "train"}
    test = {v.source_speaker for v in voices if v.split == "test"}
    assert train and test
    assert train.isdisjoint(test)

    # Kokoro ff_siwis (voix « owner » des fixtures Rust) : entraînement seulement.
    assert by_id["kokoro-ff_siwis"].split == "train"
    assert by_id["kokoro-ff_siwis"].in_rust_fixtures
    # Piper upmc (voix « other » des fixtures) : CC BY-SA, donc jamais en entraînement.
    upmc = [v for v in voices if v.model == "piper_fr_fr_upmc_medium"]
    assert upmc and all(v.split == "test" for v in upmc)

    # Au moins 20 % des locuteurs de fr_FR-mls-medium en test, plus une voix Piper entière.
    mls = [v for v in voices if v.model == "piper_fr_fr_mls_medium"]
    assert len(mls) == 125
    assert sum(v.split == "test" for v in mls) >= 0.2 * len(mls)
    whole = {v.model for v in voices if v.backend == "piper"} - {v.model for v in voices if v.split == "train"}
    assert whole, "aucune voix Piper entière réservée au test"


def test_repo_voices_match_manifest_licenses():
    datasets = {d.id: d for d in load_manifest(REPO_MANIFEST)}
    voices = load_voices(REPO_VOICES)
    for v in voices:
        assert v.model in datasets, v.id
        assert v.license == datasets[v.model].license, v.id
    check_voice_licenses([v for v in voices if v.split == "train"], list(datasets.values()))


def test_train_voice_with_restricted_license_rejected():
    datasets = load_manifest(REPO_MANIFEST)
    upmc = next(v for v in load_voices(REPO_VOICES) if v.model == "piper_fr_fr_upmc_medium")
    as_train = Voice(**{**upmc.__dict__, "split": "train"})
    with pytest.raises(LicenseError, match="piper_fr_fr_upmc_medium"):
        check_voice_licenses([as_train], datasets)


def test_load_voices_rejects_unknown_backend(tmp_path):
    with pytest.raises(ValueError, match="moteur"):
        load_voices(_write_voices(tmp_path / "v.json", _fake_voice("x", backend="say")))


def test_load_voices_rejects_duplicate_ids(tmp_path):
    with pytest.raises(ValueError, match="x"):
        load_voices(_write_voices(tmp_path / "v.json", _fake_voice("x"), _fake_voice("x")))


# --- Synthèse et génération -------------------------------------------------


def test_synthesize_returns_16k_float(fake_voices):
    [v, *_] = load_voices(fake_voices)
    audio = synthesize(v, "Ifa", 1.0)
    assert audio.dtype == np.float32
    assert audio.ndim == 1
    assert len(audio) == round(fake.seconds("Ifa") * 16_000)
    assert np.abs(audio).max() <= 1.0


def test_generate_writes_index(tmp_path, fake_voices):
    out = generate("positive", "ifa", 6, "train", tmp_path / "data", seed=1, voices_path=fake_voices)
    assert out == tmp_path / "data" / "clips" / "ifa" / "positive" / "train" / "tts"
    wavs = sorted(out.glob("*.wav"))
    rows = _index(out)
    assert len(wavs) == 6 and len(rows) == 6
    assert {r["file"] for r in rows} == {w.name for w in wavs}
    for r in rows:
        assert set(r) == {"file", "text", "voice", "speed", "pitch"}
        assert r["text"] in POSITIVES["ifa"]
        assert r["voice"] in {"f1", "f2"}  # jamais la voix de test
        samples, rate, channels = _read_wav(out / r["file"])
        assert rate == 16_000 and channels == 1 and len(samples) > 0


def test_generate_uses_only_split_voices(tmp_path, fake_voices):
    out = generate("adversarial", "ifa", 5, "test", tmp_path, seed=0, voices_path=fake_voices)
    assert {r["voice"] for r in _index(out)} == {"f3"}
    base = {normalize(p) for p in ADVERSARIAL["ifa"]}
    assert all(normalize(r["text"]) in base for r in _index(out))


def test_generate_is_deterministic(tmp_path, fake_voices):
    a = generate("adversarial", "fa_stop", 5, "train", tmp_path / "a", seed=7, voices_path=fake_voices)
    b = generate("adversarial", "fa_stop", 5, "train", tmp_path / "b", seed=7, voices_path=fake_voices)
    names = sorted(p.name for p in a.iterdir())
    assert names == sorted(p.name for p in b.iterdir())
    for name in names:
        assert (a / name).read_bytes() == (b / name).read_bytes(), name
    c = generate("adversarial", "fa_stop", 5, "train", tmp_path / "c", seed=8, voices_path=fake_voices)
    assert (c / "index.jsonl").read_bytes() != (a / "index.jsonl").read_bytes()


def test_speed_and_pitch_ranges(tmp_path, fake_voices):
    out = generate("positive", "he_fa", 40, "train", tmp_path, seed=3, voices_path=fake_voices)
    rows = _index(out)
    for r in rows:
        assert 0.75 <= r["speed"] <= 1.35
        assert -3.0 <= r["pitch"] <= 3.0
        base = fake.seconds(r["text"]) * 16_000
        n = len(_read_wav(out / r["file"])[0])
        assert base / 1.35 - 1 <= n <= base / 0.75 + 1, r
        assert abs(n - base / r["speed"]) <= 3, r  # la hauteur ne change pas la durée (arrondis par segment)
    speeds = [r["speed"] for r in rows]
    pitches = [r["pitch"] for r in rows]
    assert max(speeds) - min(speeds) > 0.3 and max(pitches) - min(pitches) > 3.0


def test_generate_replaces_previous_run(tmp_path, fake_voices):
    generate("positive", "ifa", 5, "train", tmp_path, seed=0, voices_path=fake_voices)
    out = generate("positive", "ifa", 2, "train", tmp_path, seed=0, voices_path=fake_voices)
    assert len(list(out.glob("*.wav"))) == 2 and len(_index(out)) == 2


def test_failing_voice_is_skipped(tmp_path, caplog):
    voices = _write_voices(tmp_path / "v.json", _fake_voice("ok"), _fake_voice("ko", speaker="fail"))
    with caplog.at_level(logging.WARNING, logger="ifa_ww.synth"):
        out = generate("positive", "ifa", 8, "train", tmp_path, seed=0, voices_path=voices)
    assert {r["voice"] for r in _index(out)} == {"ok"}
    assert any("ko" in rec.getMessage() for rec in caplog.records)


def test_overlong_clip_is_redone(tmp_path, monkeypatch, caplog):
    """Un moteur qui « bafouille » (clip bien trop long pour la phrase) : le clip
    est refait ; aucun clip gardé ne dépasse la durée plausible."""
    calls = {"n": 0}
    real = fake.synth

    def stutter(voice, text, speed, root, seed=None):
        calls["n"] += 1
        audio, sr = real(voice, text, speed, root, seed)
        return (np.tile(audio, 8) if calls["n"] % 2 else audio), sr

    monkeypatch.setattr(fake, "synth", stutter)
    voices = _write_voices(tmp_path / "v.json", _fake_voice("f1"))
    with caplog.at_level(logging.INFO, logger="ifa_ww.synth"):
        out = generate("positive", "ifa", 4, "train", tmp_path, seed=0, voices_path=voices)
    for r in _index(out):
        assert len(_read_wav(out / r["file"])[0]) / 16_000 <= max_seconds(r["text"], r["speed"])
    assert any("trop long" in rec.getMessage() for rec in caplog.records)


def test_voice_mostly_overlong_is_dropped(tmp_path, monkeypatch, caplog):
    real = fake.synth

    def babbler(voice, text, speed, root, seed=None):
        audio, sr = real(voice, text, speed, root, seed)
        return (np.tile(audio, 8) if voice.id == "bavard" else audio), sr

    monkeypatch.setattr(fake, "synth", babbler)
    voices = _write_voices(tmp_path / "v.json", _fake_voice("net"), _fake_voice("bavard", speaker="b"))
    with caplog.at_level(logging.WARNING, logger="ifa_ww.synth"):
        out = generate("positive", "ifa", 30, "train", tmp_path, seed=0, voices_path=voices)
    assert {r["voice"] for r in _index(out)} == {"net"}
    assert any("bavard" in rec.getMessage() and "écartée" in rec.getMessage() for rec in caplog.records)


def test_all_voices_failing_raises(tmp_path):
    voices = _write_voices(tmp_path / "v.json", _fake_voice("ko", speaker="fail"))
    with pytest.raises(RuntimeError, match="aucune voix"):
        generate("positive", "ifa", 2, "train", tmp_path, seed=0, voices_path=voices)


def test_speech_texts_exclude_wake_words(tmp_path, fake_voices):
    texts = ["Il fait beau aujourd'hui.", "Nous irons consulter le Fa.", "Ifa sait tout.", "Le train part à midi."]
    out = generate("speech", "ifa", 10, "train", tmp_path, seed=0, voices_path=fake_voices, texts=texts)
    used = {r["text"].rstrip(" .!?…") for r in _index(out)}
    assert used <= {"Il fait beau aujourd'hui", "Le train part à midi"}


def test_speech_texts_from_common_voice(tmp_path, fake_voices):
    cv = tmp_path / "raw" / "common_voice_fr" / "cv-corpus-25.0" / "fr"
    cv.mkdir(parents=True)
    (cv / "validated_sentences.tsv").write_text(
        "sentence_id\tsentence\tsentence_domain\tsource\tis_used\tclip_count\n"
        "1\tLa mer est calme ce soir.\t\tx\t1\t1\n"
        "2\tLe Fa a parlé.\t\tx\t1\t1\n",
        encoding="utf-8",
    )
    out = generate("speech", "ifa", 3, "train", tmp_path, seed=0, voices_path=fake_voices)
    assert {r["text"].rstrip(" .!?…") for r in _index(out)} == {"La mer est calme ce soir"}


# --- Traitement du signal ---------------------------------------------------


def _f0(x: np.ndarray, sr: int = 16_000) -> float:
    spectrum = np.abs(np.fft.rfft(x * np.hanning(len(x))))
    return np.argmax(spectrum) * sr / len(x)


def test_pitch_shift_keeps_length_and_moves_frequency():
    t = np.arange(16_000) / 16_000
    x = (0.5 * np.sin(2 * np.pi * 220.0 * t)).astype(np.float32)
    for semitones in (-3.0, 3.0):
        y = pitch_shift(x, semitones)
        assert len(y) == len(x)
        assert _f0(y) == pytest.approx(220.0 * 2 ** (semitones / 12), rel=0.02)


def test_time_stretch_keeps_frequency():
    t = np.arange(16_000) / 16_000
    x = (0.5 * np.sin(2 * np.pi * 300.0 * t)).astype(np.float32)
    for n in (12_000, 21_000):
        y = time_stretch(x, n)
        assert len(y) == n
        assert _f0(y) == pytest.approx(300.0, rel=0.02)


# --- Chatterbox (facultatif) -------------------------------------------------


def test_chatterbox_disabled_by_default():
    doc = json.loads(REPO_VOICES.read_text(encoding="utf-8"))
    assert doc["chatterbox"]["enabled"] is False
    assert not [v for v in load_voices(REPO_VOICES) if v.backend == "chatterbox"]


# --- Vrais moteurs (manuel : `uv run --extra tts pytest -m tts`) -------------


# --- Revue, tour 1 : homophones, phrases porteuses, sources, Chatterbox ------


def test_adversarials_exclude_homophones():
    assert "Iffa" not in ADVERSARIAL["ifa"]
    assert "if a" not in ADVERSARIAL["ifa"]
    assert "et fat" not in ADVERSARIAL["he_fa"]  # /efa/ = « Hé Fa » sans l'accent tonique


@pytest.mark.tts
def test_adversarials_never_sound_like_positives():
    """Phonèmes espeak-ng (accent tonique ignoré) : aucun négatif d'un modèle
    ne se prononce comme un de ses positifs."""
    tokenizer = pytest.importorskip("kokoro_onnx.tokenizer").Tokenizer()

    def phones(text: str) -> str:
        return "".join(c for c in tokenizer.phonemize(text, "fr-fr") if c not in "ˈˌ ,.!?;:…-")

    for m in MODELS:
        positives = {phones(p) for p in POSITIVES[m]}
        for phrase in ADVERSARIAL[m]:
            assert phones(phrase) not in positives, (m, phrase, phones(phrase))


def test_carriers_hold_every_target():
    for m in MODELS:
        assert len(CARRIERS[m]) >= 4
        for template in CARRIERS[m]:
            prefix, suffix = template.split("{}")
            assert prefix.strip() and suffix.strip(), template
            # Les phrases porteuses ne coupent pas en plusieurs phrases (Piper
            # synthétiserait la cible seule) : pas de . ! ? avant la fin.
            assert not any(c in template[:-1] for c in ".!?"), template


def _tones(parts_s: list[float], gap_s: float = 0.2, sr: int = 16_000) -> np.ndarray:
    chunks = []
    for i, d in enumerate(parts_s):
        t = np.arange(round(d * sr)) / sr
        chunks.append((0.4 * np.sin(2 * np.pi * 200 * t)).astype(np.float32))
        if i < len(parts_s) - 1:
            chunks.append(np.zeros(round(gap_s * sr), dtype=np.float32))
    return np.concatenate(chunks)


def test_extract_target_by_pauses():
    # « Alors, Ifa, écoute. » : 2 + 2 + 3 syllabes, cible entre deux pauses.
    audio = _tones([0.6, 0.6, 0.9])
    cut = extract_target(audio, "Alors, {}, écoute.", "Ifa", speed=1.0)
    assert cut is not None
    voiced = np.flatnonzero(np.abs(cut) > 0.01)
    assert abs((voiced[-1] - voiced[0]) / 16_000 - 0.6) < 0.02


def test_extract_target_with_inner_pause():
    # « Alors, Hé, Fa, écoute. » : la pause interne de la cible est conservée.
    audio = _tones([0.6, 0.3, 0.3, 0.9])
    cut = extract_target(audio, "Alors, {}, écoute.", "Hé, Fa", speed=1.0)
    voiced = np.flatnonzero(np.abs(cut) > 0.01)
    assert abs((voiced[-1] - voiced[0]) / 16_000 - 0.8) < 0.02


def test_extract_target_rejects_unplausible_cut():
    # Aucune pause : impossible de situer la cible.
    assert extract_target(_tones([2.0]), "Alors, {}, écoute.", "Ifa", speed=1.0) is None
    # Pauses très loin des positions attendues (cible bien trop longue).
    assert extract_target(_tones([0.2, 3.0, 0.2]), "Alors, {}, écoute.", "Ifa", speed=1.0) is None


def test_extract_target_uses_word_spans():
    audio = _tones([0.6, 0.6, 0.9])
    spans = [(0, 9_600), (12_800, 22_400), (25_600, 40_000)]  # mots, en échantillons
    cut = extract_target(audio, "Alors, {}, écoute.", "Ifa", speed=1.0, spans=spans)
    voiced = np.flatnonzero(np.abs(cut) > 0.01)
    assert abs((voiced[-1] - voiced[0]) / 16_000 - 0.6) < 0.02


def test_word_spans_from_piper_alignments():
    chunk = [("^", 100), ("a", 50), ("l", 40), (",", 30), (" ", 20), ("i", 60), ("f", 30), ("ˈ", 0), ("a", 70), ("$", 10)]
    assert word_spans([chunk]) == [(100, 190), (240, 400)]  # ponctuation et pause hors du mot


def test_extracted_positives(tmp_path, fake_voices):
    out = generate("positive", "he_fa", 12, "train", tmp_path, seed=0, voices_path=fake_voices, extract=True)
    for r in _index(out):
        assert r["text"] in {"Hé Fa", "Hé, Fa"}
        n = len(_read_wav(out / r["file"])[0]) / 16_000
        target = fake.seconds(r["text"]) / r["speed"]
        assert target <= n <= target + 0.15, r  # la cible, plus des marges
        assert n <= extracted_max_seconds(r["text"], r["speed"]), r


def test_clean_isolated_backend_skips_carrier(tmp_path, fake_voices, monkeypatch):
    """Moteur propre sur un mot isolé (Kokoro) : la cible est dite seule."""
    said = []
    real = fake.synth

    def spy(voice, text, speed, root, seed=None):
        said.append(text)
        return real(voice, text, speed, root, seed)

    monkeypatch.setattr(fake, "synth", spy)
    monkeypatch.setattr(fake, "CLEAN_ISOLATED", True, raising=False)
    generate("positive", "ifa", 3, "train", tmp_path, seed=0, voices_path=fake_voices, extract=True)
    assert said == ["Ifa"] * 3


def test_extract_only_for_positives(tmp_path, fake_voices):
    with pytest.raises(ValueError, match="positi"):
        generate("adversarial", "ifa", 1, "train", tmp_path, seed=0, voices_path=fake_voices, extract=True)


def test_clip_seed_reaches_backend(tmp_path, fake_voices, monkeypatch):
    seen = []
    real = fake.synth

    def spy(voice, text, speed, root, seed=None):
        seen.append(seed)
        return real(voice, text, speed, root, seed)

    monkeypatch.setattr(fake, "synth", spy)
    generate("positive", "ifa", 5, "train", tmp_path, seed=0, voices_path=fake_voices)
    assert len(seen) == 5 and len(set(seen)) == 5 and all(isinstance(s, int) for s in seen)


def test_listening_sheet(tmp_path, fake_voices):
    sheet = listening_sheet(tmp_path, n_per_voice=2, seed=0, voices_path=fake_voices, models=("ifa", "fa_stop"))
    html = (sheet / "index.html").read_text(encoding="utf-8")
    rows = _index(sheet)
    assert len(rows) == 2 * 3 * 2  # 2 modèles × 3 voix × 2 clips
    for r in rows:
        assert (sheet / r["file"]).is_file()
        assert r["file"] in html
    assert html.count("<audio") == len(rows)


def test_per_source_dirs_are_independent(tmp_path, fake_voices):
    a = generate("positive", "ifa", 3, "train", tmp_path, seed=0, voices_path=fake_voices, source="chatterbox")
    b = generate("positive", "ifa", 2, "train", tmp_path, seed=0, voices_path=fake_voices)
    assert a.name == "chatterbox" and b.name == "tts" and a.parent == b.parent
    generate("positive", "ifa", 4, "train", tmp_path, seed=1, voices_path=fake_voices)  # refait tts seulement
    assert len(_index(a)) == 3 and len(list(a.glob("*.wav"))) == 3


def test_load_clip_index_merges_sources_with_weights(tmp_path, fake_voices):
    generate("positive", "ifa", 4, "train", tmp_path, seed=0, voices_path=fake_voices)
    generate("positive", "ifa", 2, "train", tmp_path, seed=0, voices_path=fake_voices, source="chatterbox")
    rows = load_clip_index(tmp_path, "ifa", "positive", "train", weights={"tts": 1.0, "chatterbox": 0.5})
    assert len(rows) == 6
    base = tmp_path / "clips" / "ifa" / "positive" / "train"
    assert all((base / r["path"]).is_file() for r in rows)
    total = {s: sum(r["weight"] for r in rows if r["source"] == s) for s in ("tts", "chatterbox")}
    assert total == pytest.approx({"tts": 1.0, "chatterbox": 0.5})
    with pytest.raises(ValueError, match="chatterbox"):
        load_clip_index(tmp_path, "ifa", "positive", "train", weights={"tts": 1.0})


def _fake_common_voice(root: Path, n_speakers: int = 120) -> Path:
    cv = root / "raw" / "common_voice_fr" / "cv-corpus" / "fr"
    cv.mkdir(parents=True)
    rows = ["client_id\tpath\tsentence_id\tsentence\tup_votes\tdown_votes\tage\tgender\taccents"]
    durations = ["clip\tduration[ms]"]
    for spk in range(n_speakers):
        gender = ("male_masculine", "female_feminine")[spk % 2]
        accent = ("France", "Afrique de l'Ouest", "Québec", "")[spk % 4]
        for clip in range(5):
            name = f"cv_{spk}_{clip}.mp3"
            votes = 2 + clip  # le clip 4 est le mieux voté
            rows.append(f"client{spk:03d}\t{name}\t{clip}\tPhrase {clip}.\t{votes}\t0\t\t{gender}\t{accent}")
            durations.append(f"{name}\t{2500 if spk % 7 else 1000}")  # 1 locuteur sur 7 : clips trop courts
    (cv / "validated.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    (cv / "clip_durations.tsv").write_text("\n".join(durations) + "\n", encoding="utf-8")
    return cv


def test_chatterbox_voices_references_and_split(tmp_path):
    cv = _fake_common_voice(tmp_path)
    audit = tmp_path / "audit.json"
    voices = chatterbox_voices(tmp_path, n_train=12, n_test=3, seed=0, audit_path=audit)
    train = [v for v in voices if v.split == "train"]
    test = [v for v in voices if v.split == "test"]
    assert len(train) == 12 and len(test) == 3
    assert {v.source_speaker for v in train}.isdisjoint({v.source_speaker for v in test})
    for v in voices:
        assert v.backend == "chatterbox" and v.model == "chatterbox_mtl"
        refs = v.speaker.split("|")
        assert 2 <= len(refs) <= 3  # 3 × 2,5 s ≥ 6 s ; les clips de 1 s ne suffisent pas
        assert refs[0].endswith("_4.mp3")  # meilleur vote d'abord
        assert all((tmp_path / "raw" / "common_voice_fr" / r).parent == cv / "clips" for r in refs)
        assert "client" not in v.id and "client" not in v.source_speaker
    # Strates : les deux genres et plusieurs accents en entraînement.
    report = json.loads(audit.read_text(encoding="utf-8"))
    assert report["train"]["count"] == 12 and report["test"]["count"] == 3
    assert set(report["train"]["gender"]) == {"male_masculine", "female_feminine"}
    assert len(report["train"]["accents"]) >= 3
    assert "client" not in audit.read_text(encoding="utf-8") and ".mp3" not in audit.read_text(encoding="utf-8")


def test_chatterbox_split_is_seed_independent(tmp_path):
    _fake_common_voice(tmp_path)
    side = {}
    for seed in (0, 1, 2):
        for v in chatterbox_voices(tmp_path, n_train=10, n_test=3, seed=seed):
            assert side.setdefault(v.source_speaker, v.split) == v.split, v.source_speaker


def test_chatterbox_params_vary_per_seed():
    a, b = chatterbox_backend.params(1), chatterbox_backend.params(2)
    assert a == chatterbox_backend.params(1) and a != b
    for p in (a, b):
        assert 0.3 <= p["exaggeration"] <= 0.8
        assert 0.3 <= p["cfg_weight"] <= 0.7
        assert 0.6 <= p["temperature"] <= 1.0


_REAL_CASES = {
    "kokoro": lambda v: v.id == "kokoro-ff_siwis",
    "piper-mls": lambda v: v.model == "piper_fr_fr_mls_medium" and v.split == "train",
    "piper-upmc": lambda v: v.id == "piper-upmc-medium-jessica",
    "piper-gilles": lambda v: v.id == "piper-gilles-low",
}


@pytest.mark.tts
@pytest.mark.parametrize(
    "case",
    [
        "kokoro",
        "piper-mls",
        "piper-upmc",
        # CSS10 : « babille » après un mot isolé ; la garde de durée écarte la voix.
        pytest.param("piper-gilles", marks=pytest.mark.xfail(reason="Piper gilles-low : clips trop longs")),
    ],
)
def test_real_backend_says_ifa(tmp_path, case):
    """10 clips « Ifa » par vrai moteur (à écouter ensuite : /i.fa/)."""
    root = os.environ.get("IFA_WW_DATA")
    if not root:
        pytest.skip("IFA_WW_DATA non défini")
    selected = [v for v in load_voices(REPO_VOICES) if _REAL_CASES[case](v)]
    [split] = {v.split for v in selected}
    voices = _write_voices(tmp_path / "v.json", *(v.__dict__ for v in selected))
    out = generate("positive", "ifa", 10, split, tmp_path, seed=0, voices_path=voices, root=Path(root))
    for r in _index(out):
        samples, rate, _ = _read_wav(out / r["file"])
        assert rate == 16_000
        assert 0.15 < len(samples) / rate <= max_seconds(r["text"], r["speed"]), r
        assert np.abs(samples).max() > 3000, r


@pytest.mark.tts
@pytest.mark.parametrize(
    "case",
    [
        "kokoro",
        "piper-upmc",
        "piper-mls",
        # Sans le paquet `onnx`, pas d'alignements Piper : le découpage par les
        # pauses échoue trop souvent pour cette voix, qui est alors écartée.
        pytest.param("piper-gilles", marks=pytest.mark.xfail(reason="gilles-low sans alignements Piper")),
    ],
)
def test_real_backend_extracts_ifa(tmp_path, case):
    """Positifs découpés dans les phrases porteuses, par vrai moteur."""
    root = os.environ.get("IFA_WW_DATA")
    if not root:
        pytest.skip("IFA_WW_DATA non défini")
    selected = [v for v in load_voices(REPO_VOICES) if _REAL_CASES[case](v)]
    [split] = {v.split for v in selected}
    voices = _write_voices(tmp_path / "v.json", *(v.__dict__ for v in selected))
    out = generate("positive", "ifa", 10, split, tmp_path, seed=0, voices_path=voices, root=Path(root), extract=True)
    for r in _index(out):
        samples, rate, _ = _read_wav(out / r["file"])
        assert 0.15 < len(samples) / rate <= extracted_max_seconds(r["text"], r["speed"]), r
        assert np.abs(samples).max() > 1000, r  # la cible peut être plus faible que sa phrase
