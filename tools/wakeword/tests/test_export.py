"""Export ONNX, fiche de modèle, SHA256SUMS et commande `all`.

Les tests d'export exigent torch et onnx (`uv run --extra train pytest`) ; ils
sont ignorés sinon. La fiche de modèle et `all` tournent sans torch.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

import numpy as np
import pytest

from ifa_ww import cli, export
from ifa_ww.manifest import load_manifest
from ifa_ww.synth import load_voices

HERE = Path(__file__).resolve().parent.parent
REPO_MANIFEST = HERE / "datasets.json"
REPO_VOICES = HERE / "voices.json"
META_KEYS = {"ifa.model", "ifa.phrase", "ifa.version", "ifa.threshold", "ifa.features", "ifa.manifest_sha256", "ifa.license"}


def _report(model: str = "ifa", real: bool = False) -> dict:
    return {
        "model": model,
        "run": "v1",
        "checkpoint": "step_1000.pt",
        "threshold": 0.73,
        "meets_target": True,
        "target_fa_per_hour": 0.5,
        "fa_per_hour": {"fr": 0.2, "en": 0.1, "noise": 0.0},
        "fa_per_hour_upper95": {"fr": 0.4, "en": 0.5, "noise": 1.5},
        "fa_detections": {"fr": 5, "en": 1, "noise": 0},
        "hours": {"fr": 25.0, "en": 5.4, "noise": 2.0},
        "frr": {"clean": 0.03, "noise_10db": 0.08, "noise_0db": 0.2, "far_field": 0.1},
        "frr_pause_rule": {"clean": {"frr": 0.04, "rule_only": 0.01}},
        "vodun_accept_rate": {"with_pause_rule": 0.0, "without_pause_rule": 0.6, "n": 102},
        "real_frr": {"frr": 0.05, "n": 90, "threshold": 0.73} if real else None,
        "n_positives": 2000,
    }


# --- Fiche de modèle (sans torch) ------------------------------------------------------------


def test_model_card_lists_all_train_sources(tmp_path):
    datasets = load_manifest(REPO_MANIFEST)
    voices = load_voices(REPO_VOICES)
    card = tmp_path / "MODEL_CARD.md"
    export.write_model_card(card, _report(), datasets, voices)
    text = card.read_text(encoding="utf-8")
    for ds in datasets:
        if ds.use == "train":
            assert ds.id in text and ds.license in text, ds.id
    for v in voices:
        if v.split == "train":
            line = next((l for l in text.splitlines() if f"`{v.id}`" in l), None)
            assert line is not None and v.license in line, v.id
    assert "Ifa" in text and "français" in text
    assert "0.73" in text  # seuil
    assert "{{" not in text  # gabarit entièrement rempli


def test_model_card_attributions_and_limits(tmp_path):
    datasets = load_manifest(REPO_MANIFEST)
    voices = load_voices(REPO_VOICES)
    card = tmp_path / "MODEL_CARD.md"
    export.write_model_card(card, _report(), datasets, voices)
    text = card.read_text(encoding="utf-8")
    attrib = text.split("## Attributions", 1)[1].split("\n## ", 1)[0]
    for ds in datasets:  # chaque source CC BY d'entraînement est créditée (style NOTICE)
        if ds.use == "train" and "CC-BY" in ds.license:
            assert ds.id in attrib and ds.attribution.split(".")[0] in attrib, ds.id
    for v in voices:
        if v.split == "train" and "CC-BY" in v.license:
            assert f"`{v.id}`" in attrib, v.id
    # Statut de licence des modèles de caractéristiques openWakeWord.
    assert "melspectrogram.onnx" in text and "CC BY-NC-SA" in text and "Apache-2.0" in text
    assert "régénér" in text  # suivi prévu avant la publication
    # Limites : synthèse seulement sans enregistrements réels ; voix des fixtures en train.
    assert "aucun enregistrement réel" in text
    fixtures = [v.id for v in voices if v.in_rust_fixtures and v.split == "train"]
    assert fixtures and all(f in text.split("## Limites", 1)[1] for f in fixtures)
    export.write_model_card(card, _report(real=True), datasets, voices)
    assert "aucun enregistrement réel" not in card.read_text(encoding="utf-8")


def test_sha256sums_valid(tmp_path):
    for name, body in (("a.onnx", b"\x00\x01"), ("MODEL_CARD.md", "é".encode()), ("LICENSE", b"x")):
        (tmp_path / name).write_bytes(body)
    export.write_sha256sums(tmp_path)
    lines = (tmp_path / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    assert len(lines) == 3
    for line in lines:
        sha, name = line.split("  ", 1)
        assert hashlib.sha256((tmp_path / name).read_bytes()).hexdigest() == sha
    assert export.verify_sha256sums(tmp_path)
    (tmp_path / "LICENSE").write_bytes(b"y")
    assert not export.verify_sha256sums(tmp_path)


def test_license_text_known_only():
    assert "Apache License" in export.license_text("Apache-2.0")
    with pytest.raises(ValueError, match="licence"):
        export.license_text("WTFPL")


# --- Export ONNX (torch + onnx) ----------------------------------------------------------------


@pytest.fixture
def ckpt(tmp_path):
    torch = pytest.importorskip("torch", reason="torch absent : extra `train`")
    pytest.importorskip("onnx", reason="onnx absent : extra `train`")
    from ifa_ww.model import WakeNet

    torch.manual_seed(0)
    net = WakeNet(32, 1)
    with torch.no_grad():  # LayerNorm non triviale
        for m in net.modules():
            if isinstance(m, torch.nn.LayerNorm):
                m.weight.uniform_(0.5, 1.5)
                m.bias.uniform_(-0.2, 0.2)
    path = tmp_path / "runs" / "ifa" / "v1" / "step_1000.pt"
    path.parent.mkdir(parents=True)
    torch.save({"model": net.state_dict(), "config": {"model": "ifa", "layer_dim": 32, "n_blocks": 1}, "step": 1000}, path)
    return path


def _meta(**over) -> dict[str, str]:
    meta = export.model_metadata("ifa", 0.73, REPO_MANIFEST, "Apache-2.0")
    meta.update(over)
    return meta


def test_onnx_contract(ckpt, tmp_path):
    import onnx

    out = tmp_path / "m.onnx"
    export.export_onnx(ckpt, out, _meta())
    m = onnx.load(str(out))
    onnx.checker.check_model(m)
    assert [o.version for o in m.opset_import if o.domain in ("", "ai.onnx")] == [17]
    [inp], [outp] = m.graph.input, m.graph.output
    assert inp.name == "x" and outp.name == "score"
    dims = lambda v: [d.dim_value for d in v.type.tensor_type.shape.dim]  # noqa: E731
    assert dims(inp) == [1, 16, 96] and dims(outp) == [1, 1]
    assert inp.type.tensor_type.elem_type == onnx.TensorProto.FLOAT == outp.type.tensor_type.elem_type


def test_onnx_matches_torch(ckpt, tmp_path):
    out = tmp_path / "m.onnx"
    export.export_onnx(ckpt, out, _meta())
    export.check_onnx(out, ckpt)  # 64 fenêtres, 1e-5
    import onnxruntime as ort

    sess = ort.InferenceSession(str(out), providers=["CPUExecutionProvider"])
    y = sess.run(None, {"x": np.zeros((1, 16, 96), np.float32)})[0]
    assert y.shape == (1, 1) and 0 < float(y[0, 0]) < 1


def test_check_onnx_detects_mismatch(ckpt, tmp_path):
    import torch

    out = tmp_path / "m.onnx"
    export.export_onnx(ckpt, out, _meta())
    state = torch.load(ckpt, weights_only=True)
    state["model"]["net.7.bias"] = state["model"]["net.7.bias"] + 1.0  # avant la sigmoïde
    other = tmp_path / "other.pt"
    torch.save(state, other)
    with pytest.raises(export.ExportError, match="1e-05"):
        export.check_onnx(out, other)


def test_metadata_present(ckpt, tmp_path):
    import onnx

    out = tmp_path / "m.onnx"
    export.export_onnx(ckpt, out, _meta())
    props = {p.key: p.value for p in onnx.load(str(out)).metadata_props}
    assert set(props) >= META_KEYS
    assert float(props["ifa.threshold"]) == pytest.approx(0.73)
    assert props["ifa.model"] == "ifa" and props["ifa.phrase"] == "Ifa" and props["ifa.version"] == "1"
    assert props["ifa.features"] == "openwakeword-0.5.1-mel+embedding"
    assert props["ifa.manifest_sha256"] == hashlib.sha256(REPO_MANIFEST.read_bytes()).hexdigest()
    with pytest.raises(ValueError, match="ifa.license"):
        export.export_onnx(ckpt, out, {k: v for k, v in _meta().items() if k != "ifa.license"})
    with pytest.raises(ValueError, match="ifa.threshold"):
        export.export_onnx(ckpt, out, _meta(**{"ifa.threshold": "haut"}))


def test_export_model_writes_bundle(ckpt, tmp_path):
    report = _report()
    (ckpt.parent / "report.json").write_text(json.dumps(report), encoding="utf-8")
    (ckpt.parent / "best.json").write_text(json.dumps({"step": 1000}), encoding="utf-8")
    out = export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out",
                              manifest=REPO_MANIFEST, voices=load_voices(REPO_VOICES))
    assert out == tmp_path / "out" / "ifa-v1"
    assert sorted(p.name for p in out.iterdir()) == sorted(
        ["ifa_wake_ifa_v1.onnx", "MODEL_CARD.md", "LICENSE", "report.json", "SHA256SUMS"])
    assert export.verify_sha256sums(out)
    assert json.loads((out / "report.json").read_text(encoding="utf-8")) == report
    import onnx

    props = {p.key: p.value for p in onnx.load(str(out / "ifa_wake_ifa_v1.onnx")).metadata_props}
    assert props["ifa.threshold"] == "0.73"


def test_export_refuses_other_models_report(ckpt, tmp_path):
    (ckpt.parent / "report.json").write_text(json.dumps(_report("he_fa")), encoding="utf-8")
    with pytest.raises(export.ExportError, match="he_fa"):
        export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out",
                            manifest=REPO_MANIFEST, voices=load_voices(REPO_VOICES))


# --- Commande `all` : étapes sautées par empreinte, reprise ----------------------------------------


@pytest.fixture
def fake_steps(monkeypatch, tmp_path):
    calls: list[str] = []

    def step(name):
        def run(ctx):
            calls.append(name)
        return run

    monkeypatch.setattr(cli, "PIPELINE_STEPS", {n: step(n) for n in cli.PIPELINE_ORDER})
    monkeypatch.setattr(cli, "_step_output_ok", lambda step, ctx: True)  # sorties factices
    cfg = tmp_path / "ifa.yaml"
    cfg.write_text((HERE / "configs" / "ifa.yaml").read_text(encoding="utf-8"), encoding="utf-8")
    return calls, cfg


def test_all_runs_steps_in_order_then_skips(fake_steps, tmp_path):
    calls, cfg = fake_steps
    data = tmp_path / "data"
    assert cli.PIPELINE_ORDER == ("synth", "features", "train", "eval", "export")
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == list(cli.PIPELINE_ORDER)
    calls.clear()
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == []  # tout est à jour
    # Une section changée relance son étape et toutes les suivantes.
    cfg.write_text(cfg.read_text(encoding="utf-8").replace("max_negative_weight: 1500", "max_negative_weight: 1000"),
                   encoding="utf-8")
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == ["train", "eval", "export"]
    calls.clear()
    # Le device ne change pas le résultat : rien à refaire.
    assert cli.main(["all", "--config", str(cfg), "--data", str(data), "--device", "cpu"]) == 0
    assert calls == []


def test_all_resumes_after_interruption(fake_steps, tmp_path, monkeypatch):
    calls, cfg = fake_steps
    data = tmp_path / "data"
    original = cli.PIPELINE_STEPS["train"]
    state = {"n": 0}

    def flaky(ctx):
        state["n"] += 1
        if state["n"] == 1:
            raise RuntimeError("coupure")
        original(ctx)

    monkeypatch.setitem(cli.PIPELINE_STEPS, "train", flaky)
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 1
    assert calls == ["synth", "features"]
    calls.clear()
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == ["train", "eval", "export"]  # synth et features ne sont pas refaits


def test_all_reruns_step_whose_output_vanished(fake_steps, tmp_path, monkeypatch):
    calls, cfg = fake_steps
    data = tmp_path / "data"
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    calls.clear()
    monkeypatch.setattr(cli, "_step_output_ok", lambda step, ctx: step != "eval")
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == ["eval", "export"]


def test_repo_configs_have_synth_and_export_sections():
    for m in ("ifa", "he_fa", "fa_stop"):
        doc = cli._load_doc(HERE / "configs" / f"{m}.yaml")
        synth = cli.synth_jobs(doc)
        kinds = {(j["kind"], j["split"]) for j in synth}
        assert ("positive", "train") in kinds and ("positive", "test") in kinds and ("speech", "train") in kinds
        assert all(j["extract"] == (j["kind"] == "positive") for j in synth)
        assert doc["export"]["license"] == "Apache-2.0"


def test_all_train_resumes_only_with_same_hash(fake_steps, tmp_path, monkeypatch):
    calls, cfg = fake_steps
    data = tmp_path / "data"
    monkeypatch.setitem(cli.PIPELINE_STEPS, "train", cli._step_train)
    seen: list[bool] = []
    fail = {"on": True}

    def fake_train(config, root, device, resume):
        seen.append(resume)
        if fail["on"]:
            raise RuntimeError("power cut")

    monkeypatch.setattr(cli, "_train", fake_train)
    # 1. First launch interrupted: no resume (nothing to resume).
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 1
    assert seen == [False]
    stamps = json.loads((data / "stamps" / "ifa.json").read_text(encoding="utf-8"))
    assert "train:started" in stamps and "train" not in stamps
    # 2. Relaunched unchanged: resume from last.pt.
    fail["on"] = False
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert seen == [False, True]
    assert "train:started" not in json.loads((data / "stamps" / "ifa.json").read_text(encoding="utf-8"))
    # 3. Interrupted, then the features changed: start from scratch.
    cfg.write_text(cfg.read_text(encoding="utf-8").replace("max_negative_weight: 1500", "max_negative_weight: 1400"),
                   encoding="utf-8")
    fail["on"] = True
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 1
    cfg.write_text(cfg.read_text(encoding="utf-8").replace("val_fraction: 0.05", "val_fraction: 0.06"), encoding="utf-8")
    fail["on"] = False
    calls.clear()
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert seen[-2:] == [False, False]  # 3rd launch (new config), then after the upstream change
    assert calls == ["features", "eval", "export"]


def test_all_hashes_chatterbox_voices_and_force(fake_steps, tmp_path):
    calls, cfg = fake_steps
    data = tmp_path / "data"
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    calls.clear()
    (data / "voices.chatterbox.json").write_text('{"version": 1, "voices": []}', encoding="utf-8")
    assert cli.main(["all", "--config", str(cfg), "--data", str(data)]) == 0
    assert calls == ["features", "train", "eval", "export"]
    calls.clear()
    assert cli.main(["all", "--config", str(cfg), "--data", str(data), "--force", "eval"]) == 0
    assert calls == ["eval", "export"]
    calls.clear()
    assert cli.main(["all", "--config", str(cfg), "--data", str(data), "--force"]) == 0
    assert calls == list(cli.PIPELINE_ORDER)


def test_sha256sums_malformed_is_invalid(tmp_path):
    (tmp_path / "a").write_bytes(b"x")
    export.write_sha256sums(tmp_path)
    good = (tmp_path / "SHA256SUMS").read_text(encoding="utf-8")
    for bad in (good.replace("  ", " "), "zz" + good[2:], good + good, good + "\n"):
        (tmp_path / "SHA256SUMS").write_text(bad, encoding="utf-8")
        assert not export.verify_sha256sums(tmp_path), bad


def test_export_refuses_bundle_of_another_run(ckpt, tmp_path):
    report = _report()
    (ckpt.parent / "report.json").write_text(json.dumps(report), encoding="utf-8")
    kw = dict(manifest=REPO_MANIFEST, voices=load_voices(REPO_VOICES))
    out = export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out", **kw)
    export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out", **kw)  # same run: replaced
    (ckpt.parent / "report.json").write_text(json.dumps(report | {"run": "v2"}), encoding="utf-8")
    with pytest.raises(export.ExportError, match="overwrite"):
        export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out", **kw)
    assert json.loads((out / "report.json").read_text(encoding="utf-8"))["run"] == "v1"
    export.export_model("ifa", ckpt, ckpt.parent / "report.json", tmp_path / "out", overwrite=True, **kw)
    assert json.loads((out / "report.json").read_text(encoding="utf-8"))["run"] == "v2"
