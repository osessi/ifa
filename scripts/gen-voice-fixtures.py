#!/usr/bin/env python3
"""Génère les fixtures audio de crates/ifa-voice/tests/fixtures (16 kHz, mono, 16 bits).

Outil de développement uniquement (rien de ceci n'est livré dans l'application).
Prérequis : un environnement Python avec kokoro-onnx (phonémiseur espeak-ng embarqué), piper-tts, numpy et
soundfile (le venv de spikes/voice/.venv convient) et les modèles déjà téléchargés
(kokoro-v1.0.onnx, voices-v1.0.bin, fr_FR-upmc-medium.onnx).

    spikes/voice/.venv/bin/python scripts/gen-voice-fixtures.py \
        --models spikes/voice/models --out crates/ifa-voice/tests/fixtures

Voix A « owner » : Kokoro ff_siwis. Voix B « other » : Piper fr_FR-upmc-medium.
Aucune voix du système (Apple `say`) n'est utilisée.
"""
import argparse
import json
import wave
from pathlib import Path

import numpy as np
import soundfile as sf
from kokoro_onnx import Kokoro
from piper import PiperVoice

SR = 16_000

ENROLL_TEXT = [
    "Bonjour, je m'appelle Ifa et je suis ton assistant personnel.",
    "Aujourd'hui, le ciel est dégagé et il fait plutôt doux pour la saison.",
    "Je peux t'aider à retrouver un document, à écrire un message ou à préparer ta journée.",
    "Le matin, j'aime commencer par un café noir et quelques minutes de lecture.",
    "Dans le jardin, les enfants jouent avec un ballon rouge près du grand arbre.",
    "Peux-tu me rappeler d'appeler le médecin demain, vers dix heures ?",
    "Hier soir, nous avons dîné chez des amis qui habitent près de la rivière.",
    "Le train pour Lyon part à huit heures quinze depuis le quai numéro trois.",
]

OWNER_CMDS = {
    "owner_ifa_cmd_1": "Ifa, ouvre mes documents",
    "owner_ifa_cmd_2": "Ifa, quelle heure est-il ?",
    "owner_ifa_cmd_3": "Hé Fa, mets de la musique",
    "owner_ifa_cmd_4": "Ifa, quel temps fait-il demain ?",
    "owner_fa_stop": "Fa, stop",
}
# Step 2b (pause rule): an ordinary sentence about Fa / vodun never wakes; « Ifa » followed
# by a pause then the command does.
OWNER_VODUN = {
    "owner_vodun_1": "Ifa est un système de divination",
    "owner_vodun_2": "Et Fa dit que la route est ouverte",
    "owner_vodun_3": "Je suis allé consulter Ifa",
}
PAUSE_CMD = ("owner_ifa_pause_cmd", "Ifa", "ouvre mes documents")
PAUSE_S = 0.5

OTHER_CMDS = {
    "other_ifa_cmd_1": "Ifa, ouvre mes documents",
    "other_ifa_cmd_2": "Ifa, envoie un message à Paul",
}
IFA_REF = "Il est quinze heures trente. Tu as rendez-vous avec le client dans une demi-heure."


def resample(x, sr_in, sr_out=SR):
    """Rééchantillonnage par FFT (sans scipy) ; suffisant pour des fixtures."""
    n_out = int(round(len(x) * sr_out / sr_in))
    spec = np.fft.rfft(x)
    out = np.zeros(n_out // 2 + 1, dtype=complex)
    m = min(len(spec), len(out))
    out[:m] = spec[:m]
    return np.fft.irfft(out, n_out) * (n_out / len(x))


def finish(x, lead=0.2, tail=0.3, peak=0.7):
    x = np.asarray(x, dtype=np.float64)
    x = x / max(1e-9, np.max(np.abs(x))) * peak
    return np.concatenate([np.zeros(int(lead * SR)), x, np.zeros(int(tail * SR))])


def write(path, x):
    sf.write(path, np.clip(x, -1, 1), SR, subtype="PCM_16")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--models", required=True, type=Path)
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--only", nargs="+", metavar="NAME",
                    help="only (re)write these fixtures (names without .wav) and update their manifest entries")
    a = ap.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)

    kok = Kokoro(str(a.models / "kokoro-v1.0.onnx"), str(a.models / "voices-v1.0.bin"))
    piper = PiperVoice.load(str(a.models / "fr_FR-upmc-medium.onnx"))

    def voice_a(text, speed=1.0):
        x, sr = kok.create(text, voice="ff_siwis", lang="fr-fr", speed=speed)
        return resample(np.asarray(x), sr)

    def voice_b(text):
        tmp = a.out / "_tmp.wav"
        with wave.open(str(tmp), "wb") as w:
            piper.synthesize_wav(text, w)
        x, sr = sf.read(tmp)
        tmp.unlink()
        return resample(x, sr)

    manifest = []

    def add(name, speaker, text, x):
        if a.only and name not in a.only:
            return
        write(a.out / f"{name}.wav", x)
        manifest.append({"file": f"{name}.wav", "speaker": speaker, "text": text,
                         "duration_s": round(len(x) / SR, 2)})

    gap = np.zeros(int(0.5 * SR))
    parts = []
    for s in ENROLL_TEXT:
        parts += [voice_a(s), gap]
    enroll = finish(np.concatenate(parts), lead=0.3, tail=0.3)
    assert len(enroll) / SR >= 30, len(enroll) / SR
    add("owner_enroll_30s", "owner", " ".join(ENROLL_TEXT), enroll)

    for name, text in OWNER_CMDS.items():
        add(name, "owner", text, finish(voice_a(text, speed=0.85)))
    # Normal speed and a short lead: the four step 2b fixtures stay under 300 KB.
    for name, text in OWNER_VODUN.items():
        add(name, "owner", text, finish(voice_a(text), lead=0.1))
    name, wake, command = PAUSE_CMD
    pause = np.concatenate([voice_a(wake), np.zeros(int(PAUSE_S * SR)), voice_a(command)])
    add(name, "owner", f"{wake}… {command}", finish(pause, lead=0.1))
    for name, text in OTHER_CMDS.items():
        add(name, "other", text, finish(voice_b(text)))

    add("ifa_speech_ref", "owner", IFA_REF, finish(voice_a(IFA_REF)))

    # Bruit de ventilateur : bruit brun + rose + ronflement basse fréquence (50 Hz et harmoniques).
    rng = np.random.default_rng(42)
    n = 10 * SR
    white = rng.standard_normal(n)
    brown = np.cumsum(white)
    brown -= np.convolve(brown, np.ones(4000) / 4000, mode="same")  # retire la dérive
    brown /= np.max(np.abs(brown))
    f = np.fft.rfft(white)
    f[1:] /= np.sqrt(np.arange(1, len(f)))
    pink = np.fft.irfft(f, n)
    pink /= np.max(np.abs(pink))
    t = np.arange(n) / SR
    hum = sum(np.sin(2 * np.pi * h * 50 * t) / h for h in (1, 2, 3))
    noise = 0.5 * brown + 0.3 * pink + 0.25 * hum
    add("noise_fan_10s", "none", "bruit de ventilateur synthétique", noise / np.max(np.abs(noise)) * 0.3)

    add("silence_5s", "none", "silence", np.zeros(5 * SR))

    if a.only:
        path = a.out / "manifest.json"
        kept = [e for e in json.loads(path.read_text(encoding="utf-8")) if e["file"] not in {m["file"] for m in manifest}]
        missing = set(a.only) - {m["file"][:-4] for m in manifest}
        if missing:
            raise SystemExit(f"unknown fixtures: {sorted(missing)}")
        manifest = kept + manifest
    (a.out / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(manifest)} fixtures écrites dans {a.out}")


if __name__ == "__main__":
    main()
