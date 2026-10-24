"""Rough diarization error rate on 10 ms frames, best speaker mapping (stdlib only).

Usage: python3 -I der.py <turns.tsv> <spike output with "SEG start end spkN" lines>
No overlap in the synthetic audio and no forgiveness collar: DER = (miss + false alarm +
confusion) / reference speech.
"""
import itertools, sys

def frames(rows):
    lab = {}
    for start, end, who in rows:
        for f in range(round(float(start) * 100), round(float(end) * 100)):
            lab[f] = who
    return lab

ref = frames(l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if l.strip())
hyp = frames(l.rstrip("\n")[4:].split("\t") for l in open(sys.argv[2]) if l.startswith("SEG "))
rs, hs = sorted(set(ref.values())), sorted(set(hyp.values()))
best = None
for perm in itertools.permutations(rs + [None] * max(0, len(hs) - len(rs)), len(hs)):
    m = dict(zip(hs, perm))
    err = sum(1 for f, r in ref.items() if m.get(hyp.get(f)) != r)
    err += sum(1 for f in hyp if f not in ref)
    best = err if best is None else min(best, err)
print(f"DER {100 * best / len(ref):.1f}% (ref speakers {len(rs)}, found {len(hs)})")
