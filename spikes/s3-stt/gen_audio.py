"""Synthesise the spike's long test audio with macOS `say` (no real person recorded).

Usage: python3 -I gen_audio.py <meeting.txt> <out_dir> <repeats>
Writes meeting.wav (16 kHz mono 16-bit, 0.5 s gap between turns), meeting.ref.txt (reference
text) and meeting.turns.tsv (start, end, speaker) for the diarization check.
"""
import os, subprocess, sys, wave

src, out, repeats = sys.argv[1], sys.argv[2], int(sys.argv[3])
os.makedirs(out, exist_ok=True)
turns = [l.rstrip("\n").split("|", 1) for l in open(src, encoding="utf-8") if "|" in l]
gap = b"\x00\x00" * 8000
pcm, ref, rows, t = bytearray(), [], [], 0.0
for r in range(repeats):
    for i, (voice, text) in enumerate(turns):
        aiff, wav = f"{out}/t.aiff", f"{out}/t.wav"
        subprocess.run(["say", "-v", voice, "-o", aiff, text], check=True)
        subprocess.run(["afconvert", "-f", "WAVE", "-d", "LEI16@16000", "-c", "1", aiff, wav], check=True)
        with wave.open(wav) as w:
            assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (16000, 1, 2)
            data = w.readframes(w.getnframes())
        dur = len(data) / 32000
        rows.append(f"{t:.2f}\t{t + dur:.2f}\t{voice}")
        pcm += data + gap
        t += dur + 0.5
        ref.append(text)
for f in ("t.aiff", "t.wav"):
    os.remove(f"{out}/{f}")
with wave.open(f"{out}/meeting.wav", "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000); w.writeframes(bytes(pcm))
open(f"{out}/meeting.ref.txt", "w", encoding="utf-8").write(" ".join(ref) + "\n")
open(f"{out}/meeting.turns.tsv", "w").write("\n".join(rows) + "\n")
print(f"{t:.1f} s, {len(rows)} turns")
