"""Classifieur `WakeNet` et boucle d'entraînement (CPU, données factices).

Exige torch (extra `train`, Apple Silicon ou Linux) : ignoré sans lui
(`uv run --extra train pytest tests/test_train.py`).
"""

from __future__ import annotations

import json
from dataclasses import replace
from pathlib import Path

import numpy as np
import pytest

torch = pytest.importorskip("torch", reason="torch absent : extra `train` (uv run --extra train pytest)")

from ifa_ww import train as tr  # noqa: E402
from ifa_ww.features import EMB_DIM, FEATURES_ID, WINDOW, load_negative_set  # noqa: E402
from ifa_ww.model import WakeNet  # noqa: E402

HERE = Path(__file__).resolve().parent.parent
SR = 16000
HOP = 1280


# --- Données factices séparables -----------------------------------------------------------


def _fake_features(root: Path, model: str = "ifa", seed: int = 0, n_files: int = 40, file_emb: int = 60) -> Path:
    """`features/<model>/` au format de `build_features` : positifs décalés de
    +0,3 sur toutes les dimensions, le reste centré (séparable à ≈ 12 σ)."""
    rng = np.random.default_rng(seed)
    out = root / "features" / model
    out.mkdir(parents=True)
    counts = {}
    for kind, n, shift in (("positive", 400, 0.3), ("adversarial", 200, -0.1), ("speech", 200, 0.0)):
        for split, m in (("train", n), ("val", n // 4)):
            arr = (rng.standard_normal((m, WINDOW, EMB_DIM)) + shift).astype(np.float16)
            np.save(out / f"{kind}_{split}.npy", arr)
            counts[f"{kind}_{split}"] = m
    for split, files in (("train", n_files), ("val", n_files // 4)):
        sizes = rng.integers(WINDOW - 4, file_emb, files)  # quelques fichiers trop courts
        emb = rng.standard_normal((int(sizes.sum()), EMB_DIM)).astype(np.float16)
        np.save(out / f"negative_{split}_emb.npy", emb)
        np.save(out / f"negative_{split}_offsets.npy", np.concatenate([[0], np.cumsum(sizes)]).astype(np.int64))
        counts[f"negative_{split}"] = int(np.maximum(sizes - WINDOW + 1, 0).sum())
    meta = {"model": model, "features": FEATURES_ID, "window": [WINDOW, EMB_DIM], "config": {"hop": HOP}, "counts": counts}
    (out / "meta.json").write_text(json.dumps(meta), encoding="utf-8")
    return out


def _cfg(**kw) -> tr.TrainCfg:
    base = dict(
        model="ifa",
        run="t",
        steps=300,
        batch={"positive": 32, "adversarial": 16, "speech": 16, "negative": 64},
        lr=3e-3,  # calendrier comprimé en 300 étapes (rampe des négatifs jusqu'à 1500 comprise)
        warmup=0.2,
        max_negative_weight=1500.0,
        layer_dim=32,
        n_blocks=1,
        device="cpu",
        seed=0,
        target_fa_per_hour=1e9,
        checkpoint_every=100,
    )
    base.update(kw)
    return tr.TrainCfg(**base)


def _score(model: WakeNet, x: np.ndarray) -> np.ndarray:
    with torch.no_grad():
        return model(torch.from_numpy(np.asarray(x, np.float32))).numpy()[:, 0]


# --- Modèle ---------------------------------------------------------------------------------


def test_wakenet_shapes():
    for d, blocks in ((32, 1), (64, 2)):
        net = WakeNet(d, blocks)
        out = net(torch.randn(5, WINDOW, EMB_DIM))
        assert out.shape == (5, 1) and out.dtype == torch.float32
        assert bool(((out >= 0) & (out <= 1)).all())
        per_block = d * d + d + 2 * d
        expected = WINDOW * EMB_DIM * d + d + 2 * d + blocks * per_block + d + 1
        assert sum(p.numel() for p in net.parameters()) == expected
    # Seulement Linear / LayerNorm / ReLU / Sigmoid (supportés par MPS).
    kinds = {type(m).__name__ for m in WakeNet().modules()} - {"WakeNet", "Sequential"}
    assert kinds == {"Flatten", "Linear", "LayerNorm", "ReLU", "Sigmoid"}


def test_wakenet_layer_order_matches_openwakeword():
    names = [type(m).__name__ for m in WakeNet(32, 1).net]
    assert names == ["Flatten", "Linear", "LayerNorm", "ReLU", "Linear", "LayerNorm", "ReLU", "Linear", "Sigmoid"]


# --- Calendriers ------------------------------------------------------------------------------


def test_negative_weight_ramp():
    assert tr.negative_weight(0, 300, 1500.0) == 1.0
    assert tr.negative_weight(299, 300, 1500.0) == 1500.0
    assert tr.negative_weight(150, 301, 1500.0) == pytest.approx(750.5)
    w = [tr.negative_weight(s, 300, 1500.0) for s in range(300)]
    assert all(b > a for a, b in zip(w, w[1:]))


def test_lr_warmup_then_cosine():
    f = [tr.lr_factor(s, 100, 0.2) for s in range(101)]
    assert f[0] == 0.0 and f[20] == pytest.approx(1.0) and f[10] == pytest.approx(0.5)
    assert f[100] == pytest.approx(0.0, abs=1e-12) and f[60] == pytest.approx(0.5)
    assert all(b <= a for a, b in zip(f[20:], f[21:]))


# --- Device ---------------------------------------------------------------------------------------


def test_pick_device_auto(monkeypatch):
    dev = tr.pick_device("auto")
    assert dev.type in {"cpu", "cuda", "mps"}
    torch.zeros(2, device=dev)
    assert tr.pick_device("cpu") == torch.device("cpu")
    monkeypatch.setattr(torch.backends.mps, "is_available", lambda: False)
    monkeypatch.setattr(torch.cuda, "is_available", lambda: False)
    assert tr.pick_device("auto") == torch.device("cpu")
    with pytest.raises(RuntimeError, match="MPS"):
        tr.pick_device("mps")
    with pytest.raises(RuntimeError, match="CUDA"):
        tr.pick_device("cuda")
    with pytest.raises(ValueError, match="tpu"):
        tr.pick_device("tpu")


# --- Validation ---------------------------------------------------------------------------------


def test_detections_respect_refractory_and_files():
    # 2 fichiers ; fenêtres au pas de 80 ms, période réfractaire de 2 s = 25 fenêtres.
    scores = np.zeros(100, np.float32)
    scores[[3, 4, 5]] = 0.9  # une seule détection
    scores[[10, 40]] = 0.9  # 10 : dans la période réfractaire de 3 ; 40 : 37 fenêtres après 3, nouvelle détection
    scores[[60]] = 0.9  # fichier 2 (dès sa 2ᵉ fenêtre) : compte même à moins de 25 fenêtres de 40
    win_offsets = np.array([0, 59, 100])
    assert tr.count_detections(scores, win_offsets, 0.5, HOP, 2.0) == 3
    assert tr.count_detections(scores, win_offsets, 0.95, HOP, 2.0) == 0


def test_pick_best_respects_fa_target():
    rows = [
        {"step": 100, "recall": 0.99, "fa_per_hour": 3.0},
        {"step": 200, "recall": 0.90, "fa_per_hour": 0.4},
        {"step": 300, "recall": 0.95, "fa_per_hour": 0.5},
        {"step": 400, "recall": 0.95, "fa_per_hour": 0.2},
    ]
    best = tr.pick_best(rows, 0.5)
    assert best["step"] == 400 and best["meets_target"]
    # Aucun sous la cible : le moins de fausses détections, signalé.
    best = tr.pick_best(rows, 0.1)
    assert best["step"] == 400 and not best["meets_target"]


# --- Entraînement ---------------------------------------------------------------------------------


def test_overfits_separable_data(tmp_path):
    feats = _fake_features(tmp_path)
    best = tr.train(_cfg(), tmp_path)
    assert best.parent == tmp_path / "runs" / "ifa" / "t" and best.name.startswith("step_")
    model = tr.load_model(best)
    recall = (_score(model, np.load(feats / "positive_val.npy")) >= 0.5).mean()
    neg = load_negative_set(feats, "val")
    fp = [(_score(model, neg.windows(np.arange(len(neg)))) >= 0.5).mean()]
    fp += [(_score(model, np.load(feats / f"{k}_val.npy")) >= 0.5).mean() for k in ("adversarial", "speech")]
    assert recall >= 0.95, recall
    assert max(fp) <= 0.05, fp
    rows = [json.loads(line) for line in (best.parent / "metrics.jsonl").read_text().splitlines()]
    assert [r["step"] for r in rows] == [100, 200, 300]
    assert all({"recall", "fa_per_hour", "negative_hours", "loss"} <= set(r) for r in rows)
    assert rows[0]["negative_hours"] == pytest.approx(neg.hours)
    assert json.loads((best.parent / "best.json").read_text())["step"] == int(best.stem.split("_")[1])


def test_resume_from_checkpoint(tmp_path):
    _fake_features(tmp_path)
    cfg = _cfg(steps=200, checkpoint_every=50)
    tr.train(replace(cfg, run="continu"), tmp_path)
    tr.train(replace(cfg, run="repris"), tmp_path, stop_at=100)
    run = tmp_path / "runs" / "ifa" / "repris"
    assert torch.load(run / "last.pt", weights_only=True)["step"] == 100
    assert not (run / "step_150.pt").exists()
    tr.train(replace(cfg, run="repris"), tmp_path, resume=True)
    a = torch.load(tmp_path / "runs" / "ifa" / "continu" / "last.pt", weights_only=True)
    b = torch.load(run / "last.pt", weights_only=True)
    assert a["step"] == b["step"] == 200
    for k in a["model"]:
        torch.testing.assert_close(a["model"][k], b["model"][k], rtol=0, atol=1e-6)
    steps = [json.loads(line)["step"] for line in (run / "metrics.jsonl").read_text().splitlines()]
    assert steps == [50, 100, 150, 200]
    # Reprise d'un entraînement fini : rien à faire, même meilleur point.
    assert tr.train(replace(cfg, run="repris"), tmp_path) == tr.train(replace(cfg, run="repris"), tmp_path)


def test_resume_refuses_changed_config(tmp_path):
    _fake_features(tmp_path)
    tr.train(_cfg(steps=100, checkpoint_every=50), tmp_path, stop_at=50)
    with pytest.raises(ValueError, match="--no-resume"):
        tr.train(_cfg(steps=100, checkpoint_every=50, lr=5e-4), tmp_path)
    # --no-resume repart de zéro.
    tr.train(_cfg(steps=100, checkpoint_every=50, lr=5e-4), tmp_path, resume=False)
    rows = (tmp_path / "runs" / "ifa" / "t" / "metrics.jsonl").read_text().splitlines()
    assert [json.loads(r)["step"] for r in rows] == [50, 100]


def test_train_rejects_foreign_features(tmp_path):
    feats = _fake_features(tmp_path)
    meta = json.loads((feats / "meta.json").read_text())
    (feats / "meta.json").write_text(json.dumps(meta | {"features": "autre"}), encoding="utf-8")
    with pytest.raises(ValueError, match="openwakeword-0.5.1"):
        tr.train(_cfg(steps=10), tmp_path)


def test_load_train_cfg_from_repo_configs():
    for model, target in (("ifa", 0.5), ("he_fa", 0.5), ("fa_stop", 1.0)):
        cfg = tr.load_train_cfg(HERE / "configs" / f"{model}.yaml")
        assert cfg.model == model and cfg.target_fa_per_hour == target
        assert cfg.steps == 50000 and cfg.lr == 1e-4 and cfg.warmup == 0.2
        assert cfg.batch == {"positive": 64, "adversarial": 64, "speech": 128, "negative": 1024}
        assert cfg.max_negative_weight == 1500 and cfg.layer_dim == 32 and cfg.n_blocks == 1
        assert cfg.device == "auto" and cfg.checkpoint_every == 1000


def test_load_train_cfg_rejects_unknown_keys(tmp_path):
    p = tmp_path / "x.yaml"
    p.write_text("model: ifa\ntrain:\n  stepz: 10\n", encoding="utf-8")
    with pytest.raises(ValueError, match="stepz"):
        tr.load_train_cfg(p)


def test_train_cli(tmp_path, capsys):
    from ifa_ww import cli

    _fake_features(tmp_path)
    cfg = tmp_path / "c.yaml"
    cfg.write_text(
        "model: ifa\ntrain:\n  steps: 20\n  checkpoint_every: 10\n  batch: {positive: 8, adversarial: 8, speech: 8, negative: 8}\n"
        "  target_fa_per_hour: 1.0e9\n",
        encoding="utf-8",
    )
    assert cli.main(["train", "--config", str(cfg), "--device", "cpu", "--data", str(tmp_path), "--run", "c"]) == 0
    run = tmp_path / "runs" / "ifa" / "c"
    assert (run / "step_10.pt").is_file() and (run / "step_20.pt").is_file() and (run / "last.pt").is_file()
    out = capsys.readouterr().out
    assert "meilleur point de contrôle" in out and str(run / "step_") in out


# --- End-of-step review: argument checks ----------------------------------------------------------


@pytest.mark.parametrize(
    "bad",
    [{"steps": True}, {"steps": 10.0}, {"checkpoint_every": 2.5}, {"seed": -1}, {"seed": 1.0},
     {"layer_dim": True}, {"n_blocks": 1.5}, {"batch": {"positive": 32.0, "adversarial": 16, "speech": 16, "negative": 64}}],
)
def test_cfg_rejects_non_int_fields(bad):
    with pytest.raises(ValueError):
        _cfg(**bad)


def test_no_resume_checks_the_device_before_erasing_the_run(tmp_path):
    _fake_features(tmp_path)
    tr.train(_cfg(steps=100, checkpoint_every=50), tmp_path, stop_at=50)
    run = tmp_path / "runs" / "ifa" / "t"
    missing = "cuda" if not torch.cuda.is_available() else "mps"
    if missing == "mps" and torch.backends.mps.is_available():
        pytest.skip("both cuda and mps available")
    with pytest.raises(RuntimeError, match=missing):
        tr.train(_cfg(steps=100, checkpoint_every=50, device=missing), tmp_path, resume=False)
    assert (run / "last.pt").is_file(), "run erased before the device check"


def test_stop_at_is_validated(tmp_path):
    _fake_features(tmp_path)
    cfg = _cfg(steps=100, checkpoint_every=50)
    for bad in (0, -1, True, 1.5):
        with pytest.raises(ValueError, match="stop_at"):
            tr.train(cfg, tmp_path, stop_at=bad)
    tr.train(cfg, tmp_path, stop_at=75)
    assert torch.load(tmp_path / "runs" / "ifa" / "t" / "last.pt", weights_only=True)["step"] == 75
    # Already past it: refused rather than training to the end.
    with pytest.raises(ValueError, match="stop_at"):
        tr.train(cfg, tmp_path, stop_at=60)


def test_train_without_a_checkpoint_raises(tmp_path):
    _fake_features(tmp_path)
    with pytest.raises(RuntimeError, match="checkpoint"):
        tr.train(_cfg(steps=100, checkpoint_every=50), tmp_path, stop_at=10)
    # last.pt is kept: the next run resumes.
    assert torch.load(tmp_path / "runs" / "ifa" / "t" / "last.pt", weights_only=True)["step"] == 10
