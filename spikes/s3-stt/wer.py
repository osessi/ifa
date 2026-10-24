"""WER/CER of a hypothesis against a reference, French-normalised (stdlib only).

Usage: python3 -I wer.py <ref.txt> <hyp.txt>   (one utterance per line, same order)
Digits in the hypothesis are spelled out (15h30, 29 €, 10 %, 4,90 €) so that both sides
compare words; case, punctuation, hyphens and apostrophes are ignored.
"""
import re, sys, unicodedata

U = "zéro un deux trois quatre cinq six sept huit neuf dix onze douze treize quatorze quinze seize".split()
T = {2: "vingt", 3: "trente", 4: "quarante", 5: "cinquante", 6: "soixante"}

def fr(n):
    if n < 17: return U[n]
    if n < 20: return "dix " + U[n - 10]
    if n < 70:
        t, u = divmod(n, 10)
        return T[t] + ("" if u == 0 else " et un" if u == 1 else " " + U[u])
    if n < 80: return "soixante" + (" et onze" if n == 71 else " " + fr(n - 60))
    if n < 100: return "quatre vingt" + ("" if n == 80 else " " + fr(n - 80))
    if n < 1000:
        h, r = divmod(n, 100)
        return ("cent" if h == 1 else U[h] + " cent") + ("" if r == 0 else " " + fr(r))
    k, r = divmod(n, 1000)
    return ("mille" if k == 1 else fr(k) + " mille") + ("" if r == 0 else " " + fr(r))

def spell(s):
    s = re.sub(r"(\d+)\s*h\s*(\d+)", lambda m: f"{fr(int(m[1]))} heures {fr(int(m[2]))}", s)
    s = re.sub(r"(\d+)\s*h\b", lambda m: f"{fr(int(m[1]))} heures", s)
    s = re.sub(r"(\d+)[,.](\d+)\s*(€|euros?)", lambda m: f"{fr(int(m[1]))} euros {fr(int(m[2]))}", s)
    s = re.sub(r"(\d+)\s*€", lambda m: f"{fr(int(m[1]))} euros", s)
    s = re.sub(r"(\d+)\s*%", lambda m: f"{fr(int(m[1]))} pour cent", s)
    return re.sub(r"\d+", lambda m: fr(int(m[0])), s)

def norm(s):
    s = unicodedata.normalize("NFC", spell(s.lower()))
    s = re.sub(r"[-'’]", " ", s)
    return re.sub(r"[^\w\s]", " ", s).split()

def dist(a, b):
    prev = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        cur = [i]
        for j, y in enumerate(b, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (x != y)))
        prev = cur
    return prev[-1]

assert fr(29) == "vingt neuf" and fr(71) == "soixante et onze" and fr(90) == "quatre vingt dix"
assert norm("Il est 15h30, 29 €.") == "il est quinze heures trente vingt neuf euros".split()

refs = [l.strip() for l in open(sys.argv[1], encoding="utf-8")]
hyps = [l.strip() for l in open(sys.argv[2], encoding="utf-8")]
assert len(refs) == len(hyps), (len(refs), len(hyps))
we = wn = ce = cn = 0
for r, h in zip(refs, hyps):
    rw, hw = norm(r), norm(h)
    we += dist(rw, hw); wn += len(rw)
    rc, hc = list(" ".join(rw)), list(" ".join(hw))
    ce += dist(rc, hc); cn += len(rc)
print(f"WER {100 * we / wn:.1f}% ({we}/{wn} words)  CER {100 * ce / cn:.1f}%")
