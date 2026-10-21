"""Entraînement du classifieur `WakeNet` (CPU / CUDA / MPS), avec reprise.

Entrées : `features/<model>/` de `build_features` — fenêtres `[N, 16, 96]`
des clips (`positive`, `adversarial`, `speech`) et négatifs refenêtrés à la
lecture (`load_negative_set`), le tout en memmap. Les lots sont tirés sur CPU
(numpy, avec remise), convertis en float32 puis envoyés au device.

Ces fenêtres sont celles de l'audio en continu (mel sur tout le signal, voir
`features`) : le modèle appris suppose que le moteur garde l'état mel /
embedding en continu sur le flux du micro, sans remise à zéro par segment.

Comme `openwakeword/train.py` : perte d'entropie croisée binaire pondérée, sur
les seuls exemples « difficiles » du lot (négatif noté ≥ 0,001, positif noté
< 0,999) ; poids des négatifs (tout ce qui n'est pas positif) croissant
linéairement de 1 à `max_negative_weight` ; Adam, taux montant linéairement
pendant `warmup` (20 %) puis décroissance en cosinus jusqu'à 0.

Toutes les `checkpoint_every` étapes : validation (rappel sur `positive_val`,
fausses détections par heure sur `negative_val` au seuil 0,5, détections
séparées d'au moins 2 s dans un même fichier), `step_<n>.pt` et `last.pt`
(modèle, optimiseur, ordonnanceur, états des générateurs aléatoires, étape).
Meilleur point = rappel maximal parmi ceux dont FA/h ≤ `target_fa_per_hour`.

Reprise (défaut) : depuis `last.pt`, même résultat qu'un entraînement continu
(sur CPU). Sur MPS, en cas d'opération non supportée par une version de
torch : `PYTORCH_ENABLE_MPS_FALLBACK=1` (le modèle n'utilise que Linear,
LayerNorm, ReLU et Sigmoid).
"""

from __future__ import annotations

import hashlib
import json
import logging
import math
import os
import shutil
from dataclasses import asdict, dataclass, field, fields, replace
from pathlib import Path
from typing import Literal

import numpy as np
import torch
from torch.nn import functional as F

from .features import EMB_DIM, FEATURES_ID, SAMPLE_RATE, WINDOW, NegativeSet, load_negative_set
from .model import WakeNet
from .synth import MODELS

__all__ = ["TrainCfg", "WakeNet", "load_model", "load_train_cfg", "pick_device", "train"]

log = logging.getLogger(__name__)

DEVICES = ("auto", "cpu", "cuda", "mps")
KINDS = ("positive", "adversarial", "speech", "negative")  # seul `positive` est étiqueté 1
THRESHOLD = 0.5
REFRACTORY_S = 2.0
HARD_NEGATIVE = 0.001  # seuils d'openWakeWord pour les exemples « difficiles »
HARD_POSITIVE = 0.999
VAL_BATCH = 4096


# --- Configuration -----------------------------------------------------------------------


def _default_batch() -> dict[str, int]:
    return {"positive": 64, "adversarial": 64, "speech": 128, "negative": 1024}


@dataclass(frozen=True)
class TrainCfg:
    """Section `train:` de `configs/<modèle>.yaml` (+ `model` en tête du fichier)."""

    model: str
    run: str = "v1"  # dossier runs/<model>/<run>/
    steps: int = 50000
    batch: dict[str, int] = field(default_factory=_default_batch)
    lr: float = 1e-4
    warmup: float = 0.2  # part des étapes en montée du taux
    max_negative_weight: float = 1500.0
    layer_dim: int = 32
    n_blocks: int = 1
    device: str = "auto"
    seed: int = 0
    target_fa_per_hour: float = 0.5
    checkpoint_every: int = 1000  # validation + point de contrôle

    def __post_init__(self):
        for name in ("lr", "warmup", "max_negative_weight", "target_fa_per_hour"):  # YAML : « 1e9 » est une chaîne
            object.__setattr__(self, name, float(getattr(self, name)))
        ints = {n: getattr(self, n) for n in ("steps", "layer_dim", "n_blocks", "seed", "checkpoint_every")}
        if bad := [n for n, v in (ints | {f"batch.{k}": v for k, v in self.batch.items()}).items() if not _is_int(v)]:
            raise ValueError(f"train : entiers exigés pour {bad}")
        if self.seed < 0:
            raise ValueError("train.seed ≥ 0 exigé")
        if self.model not in MODELS:
            raise ValueError(f"train : modèle {self.model!r} (attendu : {MODELS})")
        if not self.run or "/" in self.run or self.run.startswith("."):
            raise ValueError(f"train.run {self.run!r} : nom de dossier simple exigé")
        if set(self.batch) != set(KINDS) or any(int(n) < 0 for n in self.batch.values()):
            raise ValueError(f"train.batch : tailles ≥ 0 pour exactement {KINDS}")
        if not self.batch["positive"] or not sum(self.batch[k] for k in KINDS[1:]):
            raise ValueError("train.batch : positifs et négatifs exigés dans chaque lot")
        if self.steps <= 0 or self.checkpoint_every <= 0:
            raise ValueError("train.steps et train.checkpoint_every > 0 exigés")
        if not 0 <= self.warmup < 1 or self.lr <= 0 or self.max_negative_weight < 1:
            raise ValueError("train : warmup dans [0 ; 1[, lr > 0 et max_negative_weight ≥ 1 exigés")
        if self.target_fa_per_hour < 0:
            raise ValueError("train.target_fa_per_hour ≥ 0 exigé")
        if self.device not in DEVICES:
            raise ValueError(f"train.device {self.device!r} (attendu : {DEVICES})")
        WakeNet(self.layer_dim, self.n_blocks)  # valide l'architecture


def _is_int(v: object) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def load_train_cfg(path: Path) -> TrainCfg:
    """`model` et la section `train` d'une config YAML ; clés inconnues refusées."""
    import yaml

    doc = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    if not isinstance(doc, dict) or doc.get("model") not in MODELS:
        raise ValueError(f"{path} : `model` doit valoir l'un de {MODELS}")
    section = doc.get("train") or {}
    if not isinstance(section, dict):
        raise ValueError(f"{path} : `train` doit être une table")
    if unknown := set(section) - ({f.name for f in fields(TrainCfg)} - {"model"}):
        raise ValueError(f"{path} : clés inconnues dans `train` : {sorted(unknown)}")
    if "batch" in section:
        section = section | {"batch": _default_batch() | dict(section["batch"])}
    return TrainCfg(model=doc["model"], **section)


# --- Calendriers -----------------------------------------------------------------------------


def negative_weight(step: int, steps: int, max_weight: float) -> float:
    """Poids des négatifs : 1 à l'étape 0, `max_weight` à la dernière (`steps − 1`)."""
    if steps <= 1:
        return 1.0
    return 1.0 + (max_weight - 1.0) * step / (steps - 1)


def lr_factor(step: int, steps: int, warmup: float) -> float:
    """Facteur du taux : montée linéaire de 0 à 1 sur `warmup × steps` étapes,
    puis cosinus de 1 à 0 à l'étape `steps`."""
    w = round(warmup * steps)
    if step < w:
        return step / w
    return 0.5 * (1.0 + math.cos(math.pi * min(step - w, steps - w) / max(steps - w, 1)))


# --- Device --------------------------------------------------------------------------------


def pick_device(pref: Literal["auto", "cpu", "cuda", "mps"]) -> torch.device:
    """`auto` = CUDA, sinon MPS, sinon CPU ; un device demandé mais absent est une erreur."""
    if pref not in DEVICES:
        raise ValueError(f"device {pref!r} inconnu (attendu : {DEVICES})")
    cuda, mps = torch.cuda.is_available(), torch.backends.mps.is_available()
    if pref == "cuda" and not cuda:
        raise RuntimeError("device cuda demandé, mais CUDA n'est pas disponible (pilote NVIDIA, torch CUDA)")
    if pref == "mps" and not mps:
        raise RuntimeError("device mps demandé, mais MPS n'est pas disponible (Mac Apple Silicon, macOS 12.3+)")
    if pref == "auto":
        pref = "cuda" if cuda else "mps" if mps else "cpu"
    return torch.device(pref)


# --- Données ----------------------------------------------------------------------------------


class _Data:
    """Jeux d'un dossier `features/<model>/`, en memmap."""

    def __init__(self, features_dir: Path):
        meta_path = features_dir / "meta.json"
        if not meta_path.is_file():
            raise FileNotFoundError(f"{meta_path} absent : lancer d'abord `python -m ifa_ww features`")
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if meta.get("features") != FEATURES_ID or list(meta.get("window", [])) != [WINDOW, EMB_DIM]:
            raise ValueError(f"{features_dir} : caractéristiques {meta.get('features')!r}, attendu {FEATURES_ID!r} [16, 96]")
        self.fingerprint = hashlib.sha256(meta_path.read_bytes()).hexdigest()
        self.sets: dict[str, dict[str, np.ndarray | NegativeSet]] = {}
        for split in ("train", "val"):
            self.sets[split] = {k: np.load(features_dir / f"{k}_{split}.npy", mmap_mode="r") for k in KINDS[:-1]}
            self.sets[split]["negative"] = load_negative_set(features_dir, split)
        for split, sets in self.sets.items():
            for k in KINDS[:-1]:
                if sets[k].shape[1:] != (WINDOW, EMB_DIM):
                    raise ValueError(f"{features_dir}/{k}_{split}.npy : forme {sets[k].shape}, attendu [N, 16, 96]")
        self.val_negatives: NegativeSet = self.sets["val"]["negative"]  # type: ignore[assignment]
        if not len(self.sets["val"]["positive"]) or not len(self.val_negatives):
            raise ValueError(f"{features_dir} : validation vide (positive_val ou negative_val)")

    def batch(self, sizes: dict[str, int], rng: np.random.Generator) -> tuple[np.ndarray, np.ndarray]:
        xs, ys = [], []
        for kind in KINDS:
            n = sizes[kind]
            if not n:
                continue
            data = self.sets["train"][kind]
            if not len(data):
                raise ValueError(f"{kind}_train vide alors que train.batch.{kind} = {n}")
            idx = np.sort(rng.integers(0, len(data), n))  # lecture memmap dans l'ordre
            xs.append(_rows(data, idx))
            ys.append(np.full(n, 1.0 if kind == "positive" else 0.0, np.float32))
        return np.concatenate(xs), np.concatenate(ys)


def _rows(data: np.ndarray | NegativeSet, idx: np.ndarray) -> np.ndarray:
    if isinstance(data, NegativeSet):
        return data.windows(idx)
    return np.asarray(data[idx], np.float32)


# --- Validation ------------------------------------------------------------------------------------


def _scores(model: WakeNet, data: np.ndarray | NegativeSet, device: torch.device) -> np.ndarray:
    out = np.empty(len(data), np.float32)
    with torch.no_grad():
        for a in range(0, len(data), VAL_BATCH):
            idx = np.arange(a, min(a + VAL_BATCH, len(data)))
            x = torch.from_numpy(_rows(data, idx)).to(device)
            out[a : a + len(idx)] = model(x)[:, 0].cpu().numpy()
    return out


def count_detections(
    scores: np.ndarray, window_offsets: np.ndarray, threshold: float, hop: int, refractory_s: float = REFRACTORY_S
) -> int:
    """Détections : fenêtres ≥ seuil séparées d'au moins `refractory_s` dans un
    même fichier (les fenêtres du fichier `f` : `window_offsets[f]:[f + 1]`)."""
    gap = math.ceil(refractory_s * SAMPLE_RATE / hop)
    count = 0
    for a, b in zip(window_offsets[:-1], window_offsets[1:]):
        last = -gap
        for i in np.flatnonzero(scores[a:b] >= threshold):
            if i - last >= gap:
                count += 1
                last = i
    return count


def _validate(model: WakeNet, data: _Data, device: torch.device) -> dict:
    model.eval()
    neg = data.val_negatives
    neg_scores = _scores(model, neg, device)
    row = {
        "recall": float((_scores(model, data.sets["val"]["positive"], device) >= THRESHOLD).mean()),
        "fa_per_hour": count_detections(neg_scores, neg.window_offsets, THRESHOLD, neg.hop) / neg.hours,
        "negative_hours": neg.hours,
        "negative_fp_rate": float((neg_scores >= THRESHOLD).mean()),
    }
    for kind in ("adversarial", "speech"):
        if len(arr := data.sets["val"][kind]):
            row[f"{kind}_fp_rate"] = float((_scores(model, arr, device) >= THRESHOLD).mean())
    model.train()
    return row


def pick_best(rows: list[dict], target_fa_per_hour: float) -> dict:
    """Rappel maximal parmi les points sous la cible de FA/h (à égalité : moins
    de FA/h, puis le plus tôt) ; aucun sous la cible : le moins de FA/h,
    `meets_target` faux."""
    ok = [r for r in rows if r["fa_per_hour"] <= target_fa_per_hour]
    if ok:
        best = max(ok, key=lambda r: (r["recall"], -r["fa_per_hour"], -r["step"]))
    else:
        best = min(rows, key=lambda r: (r["fa_per_hour"], -r["recall"], r["step"]))
    return dict(best) | {"meets_target": bool(ok)}


# --- Points de contrôle -------------------------------------------------------------------------------


def _save(obj: dict, path: Path) -> None:
    tmp = path.with_name(path.name + ".tmp")
    torch.save(obj, tmp)
    os.replace(tmp, path)


def _comparable(cfg: TrainCfg | dict) -> dict:
    """Ce qui change le résultat de l'entraînement (ni le device, ni le nom du run)."""
    d = asdict(cfg) if isinstance(cfg, TrainCfg) else dict(cfg)
    return {k: v for k, v in d.items() if k not in ("device", "run")}


def load_model(ckpt: Path) -> WakeNet:
    """`WakeNet` d'un point de contrôle, sur CPU, en mode évaluation."""
    state = torch.load(Path(ckpt), map_location="cpu", weights_only=True)
    model = WakeNet(state["config"]["layer_dim"], state["config"]["n_blocks"])
    model.load_state_dict(state["model"])
    return model.eval()


def _read_metrics(path: Path, up_to: int) -> list[dict]:
    if not path.is_file():
        return []
    rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]
    return [r for r in rows if r["step"] <= up_to]


def _write_metrics(path: Path, rows: list[dict]) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
    os.replace(tmp, path)


# --- Entraînement --------------------------------------------------------------------------------------


def train(cfg: TrainCfg, root: Path, resume: bool = True, *, stop_at: int | None = None) -> Path:
    """Entraîne `cfg.model` sur `<root>/features/<model>/` ; points de contrôle
    dans `<root>/runs/<model>/<run>/`. Rend le chemin du meilleur `step_<n>.pt`.

    `resume` : reprend depuis `last.pt` s'il existe (config identique exigée,
    hors device et nom du run) ; faux : efface le run et repart de zéro.
    `stop_at` : s'arrête après cette étape (session limitée), `last.pt` écrit ;
    relancer pour continuer."""
    if stop_at is not None and not (_is_int(stop_at) and stop_at > 0):
        raise ValueError(f"stop_at {stop_at!r} : entier > 0 exigé")
    root = Path(root)
    data = _Data(root / "features" / cfg.model)
    run_dir = root / "runs" / cfg.model / cfg.run
    device = pick_device(cfg.device)  # type: ignore[arg-type]  # before erasing anything
    if not resume:
        shutil.rmtree(run_dir, ignore_errors=True)
    run_dir.mkdir(parents=True, exist_ok=True)
    last_path, metrics_path = run_dir / "last.pt", run_dir / "metrics.jsonl"

    torch.manual_seed(cfg.seed)
    model = WakeNet(cfg.layer_dim, cfg.n_blocks).to(device)
    opt = torch.optim.Adam(model.parameters(), lr=cfg.lr)
    sched = torch.optim.lr_scheduler.LambdaLR(opt, lambda s: lr_factor(s, cfg.steps, cfg.warmup))
    rng = np.random.default_rng(cfg.seed)
    start, best = 0, None
    if resume and last_path.is_file():
        state = torch.load(last_path, map_location="cpu", weights_only=True)
        if _comparable(state["config"]) != _comparable(cfg) or state["features"] != data.fingerprint:
            raise ValueError(
                f"{last_path} : config ou caractéristiques différentes de celles du point de contrôle ; "
                "changer `train.run` ou relancer avec --no-resume"
            )
        model.load_state_dict(state["model"])
        opt.load_state_dict(state["optimizer"])
        sched.load_state_dict(state["scheduler"])
        rng.bit_generator.state = state["rng"]["numpy"]
        torch.set_rng_state(state["rng"]["torch"])
        start, best = state["step"], state["best"]
        log.info("%s : reprise à l'étape %d", run_dir, start)
    if stop_at is not None and stop_at <= start:
        raise ValueError(f"stop_at {stop_at} : le run {run_dir} est déjà à l'étape {start}")
    rows = _read_metrics(metrics_path, start)
    _write_metrics(metrics_path, rows)

    def checkpoint(step: int) -> dict:
        return {
            "step": step,
            "model": model.state_dict(),
            "optimizer": opt.state_dict(),
            "scheduler": sched.state_dict(),
            "rng": {"numpy": rng.bit_generator.state, "torch": torch.get_rng_state()},
            "config": asdict(cfg),
            "features": data.fingerprint,
            "best": best,
        }

    model.train()
    loss_sum, loss_n = torch.zeros((), device=device), 0
    for step in range(start, cfg.steps):
        x, y = data.batch(cfg.batch, rng)
        x, y = torch.from_numpy(x).to(device), torch.from_numpy(y).to(device)
        pred = model(x)[:, 0]
        with torch.no_grad():
            hard = ((y == 0) & (pred >= HARD_NEGATIVE)) | ((y == 1) & (pred < HARD_POSITIVE))
        if bool(hard.any()):
            weight = torch.full_like(y, negative_weight(step, cfg.steps, cfg.max_negative_weight))
            weight[y == 1] = 1.0
            loss = F.binary_cross_entropy(pred[hard], y[hard], weight=weight[hard])
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            loss_sum += loss.detach()
            loss_n += 1
        sched.step()

        done = step + 1
        if done % cfg.checkpoint_every == 0 or done == cfg.steps:
            row = {"step": done, "lr": opt.param_groups[0]["lr"], "loss": float(loss_sum) / max(loss_n, 1)}
            row |= _validate(model, data, device)
            loss_sum, loss_n = torch.zeros((), device=device), 0
            rows.append(row)
            best = pick_best(rows, cfg.target_fa_per_hour)
            _save(checkpoint(done), run_dir / f"step_{done}.pt")
            _write_metrics(metrics_path, rows)
            (run_dir / "best.json").write_text(json.dumps(best, indent=1) + "\n", encoding="utf-8")
            log.info("étape %d : rappel %.4f, FA/h %.3f", done, row["recall"], row["fa_per_hour"])
            _save(checkpoint(done), last_path)
        elif done == stop_at:
            _save(checkpoint(done), last_path)
        if done == stop_at:
            break

    if best is None:
        raise RuntimeError(f"{run_dir} : no validated checkpoint yet (first at step {cfg.checkpoint_every}); last.pt saved, rerun to continue")
    if not best["meets_target"]:
        log.warning("%s : aucun point sous %.2f FA/h ; meilleur = le moins de FA/h", run_dir, cfg.target_fa_per_hour)
    return run_dir / f"step_{best['step']}.pt"


def train_from_config(path: Path, root: Path, *, device: str | None = None, run: str | None = None, resume: bool = True) -> Path:
    """Entrée de la CLI : config YAML, surcharges `--device` / `--run`."""
    cfg = load_train_cfg(path)
    overrides = {k: v for k, v in (("device", device), ("run", run)) if v is not None}
    return train(replace(cfg, **overrides) if overrides else cfg, root, resume)
