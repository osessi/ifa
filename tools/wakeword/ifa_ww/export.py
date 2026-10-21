"""Export ONNX du classifieur, fiche de modèle, licence et empreintes.

`export_onnx` écrit le graphe ONNX à la main (opset 17) depuis les poids du
`WakeNet` : `Flatten` → `Gemm` → `LayerNormalization` → `Relu` … → `Gemm` →
`Sigmoid`. Le graphe ne dépend donc pas de l'exporteur de la version de torch
installée ; `check_onnx` vérifie qu'onnxruntime et PyTorch donnent le même
score (1e-5) sur 64 fenêtres aléatoires. Contrat de `OnnxClassifier` (Rust) :
entrée `x` `[1, 16, 96]` float32, sortie `score` `[1, 1]` float32.

Sortie de `export_model` : `<out>/<model>-v<version>/` avec
`ifa_wake_<model>_v<version>.onnx`, `MODEL_CARD.md`, `LICENSE`, `report.json`
et `SHA256SUMS`.
"""

from __future__ import annotations

import json
import re
import shutil
from collections.abc import Sequence
from pathlib import Path

import numpy as np

from .features import EMB_DIM, FEATURES_ID, WINDOW
from .fetch import sha256_file
from .manifest import Dataset
from .phrases import POSITIVES
from .synth import MODELS, Voice

__all__ = [
    "ExportError",
    "check_onnx",
    "export_model",
    "export_onnx",
    "license_text",
    "model_metadata",
    "verify_sha256sums",
    "write_model_card",
    "write_sha256sums",
]

_HERE = Path(__file__).resolve().parent.parent
TEMPLATE = _HERE / "MODEL_CARD.template.md"
LICENSES = _HERE / "licenses"
OPSET = 17
IR_VERSION = 8  # lisible par onnxruntime 1.23 (produit) et toute version récente
META_KEYS = ("ifa.model", "ifa.phrase", "ifa.version", "ifa.threshold", "ifa.features", "ifa.manifest_sha256", "ifa.license")
CHECK_WINDOWS = 64
CHECK_ATOL = 1e-5
SUMS = "SHA256SUMS"

PHRASES = {m: POSITIVES[m][0] for m in MODELS}  # « Ifa », « Hé Fa », « Fa, stop »
USAGE = {
    "ifa": "Mot d'éveil principal. Le moteur n'accepte le réveil que si « Ifa » est isolé par une courte pause "
    "(règle de pause : rien de parlé plus de 240 ms après le pic, au plus 1 s de parole avant) ; la commande "
    "vient ensuite dans la fenêtre de suite. « Ifa » en tête ou en fin de phrase ordinaire ne réveille pas.",
    "he_fa": "Alias du mot d'éveil (« Hé Fa »), désactivable ; même règle de pause que « Ifa ».",
    "fa_stop": "Interruption : écouté seulement pendant qu'Ifa parle, sans règle de pause (arrêt immédiat), "
    "par-dessus l'écho résiduel de la voix d'Ifa.",
}


class ExportError(RuntimeError):
    """Export incohérent (rapport d'un autre modèle, ONNX différent de PyTorch)."""


# --- Métadonnées ----------------------------------------------------------------------------


def _decimal(value: float) -> str:
    return format(float(value), ".6g")


def model_metadata(model: str, threshold: float, manifest: Path, license: str, version: int = 1) -> dict[str, str]:
    """Les 7 métadonnées ONNX `ifa.*`."""
    if model not in MODELS:
        raise ValueError(f"modèle {model!r} (attendu : {MODELS})")
    return {
        "ifa.model": model,
        "ifa.phrase": PHRASES[model],
        "ifa.version": str(int(version)),
        "ifa.threshold": _decimal(threshold),
        "ifa.features": FEATURES_ID,
        "ifa.manifest_sha256": sha256_file(Path(manifest)),
        "ifa.license": license,
    }


def _check_meta(meta: dict[str, str]) -> None:
    for key in META_KEYS:
        if not str(meta.get(key, "")).strip():
            raise ValueError(f"métadonnée {key} absente ou vide")
    try:
        t = float(meta["ifa.threshold"])
    except ValueError:
        raise ValueError(f"ifa.threshold {meta['ifa.threshold']!r} : nombre décimal exigé") from None
    if not 0 < t < 1:
        raise ValueError(f"ifa.threshold {t} hors de ]0 ; 1[")
    if meta["ifa.model"] not in MODELS:
        raise ValueError(f"ifa.model {meta['ifa.model']!r} (attendu : {MODELS})")


# --- ONNX -----------------------------------------------------------------------------------------


def _graph(net, meta: dict[str, str]):
    """Graphe ONNX du `Sequential` d'un `WakeNet` (poids en initialiseurs float32)."""
    import onnx
    from onnx import TensorProto, helper, numpy_helper
    from torch import nn

    nodes, inits = [], []
    cur = "x"

    def init(name: str, value) -> str:
        inits.append(numpy_helper.from_array(np.asarray(value.detach().cpu().numpy(), np.float32), name))
        return name

    for i, layer in enumerate(net.net):
        out = f"h{i}"
        if isinstance(layer, nn.Flatten):
            nodes.append(helper.make_node("Flatten", [cur], [out], axis=1))
        elif isinstance(layer, nn.Linear):
            w, b = init(f"l{i}.weight", layer.weight), init(f"l{i}.bias", layer.bias)
            nodes.append(helper.make_node("Gemm", [cur, w, b], [out], transB=1))
        elif isinstance(layer, nn.LayerNorm):
            if tuple(layer.normalized_shape) != (layer.weight.shape[0],) or not layer.elementwise_affine:
                raise ExportError(f"LayerNorm {i} : forme {layer.normalized_shape} non gérée")
            s, b = init(f"l{i}.weight", layer.weight), init(f"l{i}.bias", layer.bias)
            nodes.append(helper.make_node("LayerNormalization", [cur, s, b], [out], axis=-1, epsilon=float(layer.eps)))
        elif isinstance(layer, nn.ReLU):
            nodes.append(helper.make_node("Relu", [cur], [out]))
        elif isinstance(layer, nn.Sigmoid):
            nodes.append(helper.make_node("Sigmoid", [cur], [out]))
        else:
            raise ExportError(f"couche {i} {type(layer).__name__} non gérée par l'export")
        cur = out
    nodes.append(helper.make_node("Identity", [cur], ["score"]))
    graph = helper.make_graph(
        nodes,
        "ifa_wake",
        [helper.make_tensor_value_info("x", TensorProto.FLOAT, [1, WINDOW, EMB_DIM])],
        [helper.make_tensor_value_info("score", TensorProto.FLOAT, [1, 1])],
        inits,
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", OPSET)], producer_name="ifa_ww")
    model.ir_version = IR_VERSION
    helper.set_model_props(model, dict(meta))
    onnx.checker.check_model(model, full_check=True)
    return model


def export_onnx(ckpt: Path, out: Path, meta: dict[str, str]) -> None:
    """Écrit le classifieur du point de contrôle `ckpt` en ONNX (opset 17), avec
    les métadonnées `ifa.*` (les 7 clés exigées)."""
    import onnx

    from .train import load_model

    _check_meta(meta)
    model = _graph(load_model(Path(ckpt)), meta)
    out = Path(out)
    tmp = out.with_name(out.name + ".tmp")
    onnx.save(model, str(tmp))
    tmp.replace(out)


def _with_logit_output(onnx_path: Path):
    """The exported model with one extra output, the input of the final sigmoid
    (logit), so the comparison still bites when the score saturates."""
    import onnx
    from onnx import TensorProto, helper

    m = onnx.load(str(onnx_path))
    sig = [n for n in m.graph.node if n.op_type == "Sigmoid"]
    if len(sig) != 1:
        raise ExportError(f"{onnx_path}: expected one Sigmoid, found {len(sig)}")
    m.graph.output.append(helper.make_tensor_value_info(sig[0].input[0], TensorProto.FLOAT, [1, 1]))
    return m.SerializeToString(), sig[0].input[0]


def check_onnx(onnx_path: Path, ckpt: Path) -> None:
    """onnxruntime and PyTorch give the same score and the same logit (before the
    sigmoid) within 1e-5 on 64 random windows of varied scales."""
    import onnxruntime as ort
    import torch

    from .train import load_model

    net = load_model(Path(ckpt))
    model_bytes, logit_name = _with_logit_output(Path(onnx_path))
    sess = ort.InferenceSession(model_bytes, providers=["CPUExecutionProvider"])
    rng = np.random.default_rng(0)
    worst = worst_logit = 0.0
    for i in range(CHECK_WINDOWS):
        scale = (0.1, 1.0, 5.0, 20.0)[i % 4]  # mid-range and saturated scores
        x = (scale * rng.standard_normal((1, WINDOW, EMB_DIM))).astype(np.float32)
        got, got_logit = sess.run(["score", logit_name], {"x": x})
        if got.shape != (1, 1) or got.dtype != np.float32:
            raise ExportError(f"{onnx_path} : sortie {got.shape} {got.dtype} au lieu de [1, 1] float32")
        with torch.no_grad():
            t = torch.from_numpy(x)
            want, want_logit = net(t).numpy(), net.net[:-1](t).numpy()
        worst = max(worst, float(np.abs(got - want).max()))
        worst_logit = max(worst_logit, float((np.abs(got_logit - want_logit) / np.maximum(1.0, np.abs(want_logit))).max()))
    if worst > CHECK_ATOL or worst_logit > CHECK_ATOL:
        raise ExportError(
            f"{onnx_path}: ONNX / PyTorch difference {worst:.3g} (score), {worst_logit:.3g} (logit, relative) > {CHECK_ATOL}"
        )


# --- Licence et empreintes ------------------------------------------------------------------------------


def license_text(spdx: str) -> str:
    """Texte de la licence du modèle (fichiers `licenses/<SPDX>.txt`)."""
    path = LICENSES / f"{spdx}.txt"
    if "/" in spdx or not path.is_file():
        known = sorted(p.stem for p in LICENSES.glob("*.txt"))
        raise ValueError(f"licence {spdx!r} inconnue (connues : {known})")
    return path.read_text(encoding="utf-8")


def write_sha256sums(directory: Path) -> None:
    """`SHA256SUMS` (format `sha256sum`) de tous les fichiers du dossier."""
    directory = Path(directory)
    files = sorted(p for p in directory.iterdir() if p.is_file() and p.name != SUMS)
    (directory / SUMS).write_text("".join(f"{sha256_file(p)}  {p.name}\n" for p in files), encoding="utf-8")


def verify_sha256sums(directory: Path) -> bool:
    directory = Path(directory)
    sums = directory / SUMS
    if not sums.is_file():
        return False
    listed = {}
    for line in sums.read_text(encoding="utf-8").splitlines():
        sha, sep, name = line.partition("  ")
        if not sep or not re.fullmatch(r"[0-9a-f]{64}", sha) or not name or "/" in name or name in listed:
            return False  # malformed line
        listed[name] = sha
    present = {p.name for p in directory.iterdir() if p.is_file() and p.name != SUMS}
    return present == set(listed) and all(sha256_file(directory / n) == s for n, s in listed.items())


# --- Fiche de modèle --------------------------------------------------------------------------------------


def _pct(x: float | None) -> str:
    return "—" if x is None else f"{100 * x:.1f} %"


def _metrics(report: dict) -> str:
    lines = ["| Jeu | Heures | Détections | FA/h | FA/h (borne 95 %) |", "|---|---|---|---|---|"]
    names = {"fr": "français parlé (VoxPopuli + MLS test)", "en": "anglais (LibriSpeech test-clean)",
             "noise": "bruits (FSD50K eval)"}
    up = report.get("fa_per_hour_upper95") or {}
    det = report.get("fa_detections") or {}
    for k, v in (report.get("fa_per_hour") or {}).items():
        hours = (report.get("hours") or {}).get(k)
        lines.append(f"| {names.get(k, k)} | {'—' if hours is None else f'{hours:.2f}'} | {det.get(k, '—')} | "
                     f"{v:.3f} | {'—' if k not in up else f'{up[k]:.3f}'} |")
    lines += ["", f"Cible : FA/h ≤ {report.get('target_fa_per_hour')} sur chaque jeu ; "
              f"{'atteinte' if report.get('meets_target') else '**non atteinte**'} au seuil {report.get('threshold')}.", "",
              f"Faux rejets ({report.get('n_positives', '?')} positifs des voix de test par condition) :", "",
              "| Condition | Faux rejets |", "|---|---|"]
    lines += [f"| `{c}` | {_pct(v)} |" for c, v in (report.get("frr") or {}).items()]
    if fpr := report.get("frr_pause_rule"):
        lines += ["", "Avec la règle de pause (faux rejets au total ; dont dus à la seule règle) :", "",
                  "| Condition | Total | Règle seule |", "|---|---|---|"]
        lines += [f"| `{c}` | {_pct(r.get('frr'))} | {_pct(r.get('rule_only'))} |" for c, r in fpr.items()]
    if va := report.get("vodun_accept_rate"):
        lines += ["", f"Phrases ordinaires sur le Fa (`VODUN_EVAL`, {va.get('n')} énoncés) acceptées : "
                  f"{_pct(va.get('with_pause_rule'))} avec la règle de pause, {_pct(va.get('without_pause_rule'))} sans."]
    if real := report.get("real_frr"):
        extra = f", {_pct(real['frr_pause_rule'])} avec la règle de pause" if "frr_pause_rule" in real else ""
        lines += ["", f"Enregistrements réels ({real.get('n')} prises) : faux rejets {_pct(real.get('frr'))}{extra}."]
    return "\n".join(lines)


def _sources(datasets: Sequence[Dataset], use: str) -> str:
    rows = ["| Source | Licence | Remarques |", "|---|---|---|"]
    for ds in datasets:
        if ds.use == use:
            note = f"filtre par clip `{ds.clip_filter}`" if ds.clip_filter else ""
            rows.append(f"| `{ds.id}` | {ds.license} | {note} |")
    return "\n".join(rows)


def _voices(voices: Sequence[Voice]) -> str:
    rows = ["| Voix | Moteur | Licence | Split |", "|---|---|---|---|"]
    for v in sorted(voices, key=lambda v: (v.split != "train", v.id)):
        rows.append(f"| `{v.id}` | {v.backend} | {v.license} | {v.split} |")
    return "\n".join(rows)


def _is_cc_by(license: str) -> bool:
    return "CC-BY" in license or "CC BY" in license


def _attributions(datasets: Sequence[Dataset], voices: Sequence[Voice]) -> str:
    lines = ["Sources et voix sous licence CC BY (ou à attribution) ayant servi à l'entraînement, à créditer avec le modèle :", ""]
    for ds in datasets:
        if ds.use == "train" and (_is_cc_by(ds.license) or ds.license.startswith("Apache")):
            lines.append(f"- `{ds.id}` ({ds.license}) — {ds.attribution}")
    by_model: dict[tuple[str, str], list[str]] = {}
    for v in voices:
        if v.split == "train" and _is_cc_by(v.license):
            by_model.setdefault((v.model, v.license), []).append(v.id)
    for (model, license), ids in sorted(by_model.items()):
        lines.append(f"- Voix de `{model}` ({license}) : " + ", ".join(f"`{i}`" for i in sorted(ids)))
    lines += ["", "FSD50K : chaque clip CC BY retenu est crédité à son auteur Freesound dans les métadonnées "
              "`*_clips_info_FSD50K.json` (champ `uploader`) ; liste des fichiers utilisés dans `features/<modèle>/meta.json`."]
    return "\n".join(lines)


FEATURES_LICENSE = (
    "Le modèle exporté ne contient que le classifieur ; le moteur lui fournit les sorties de "
    "`melspectrogram.onnx` et `embedding_model.onnx` d'openWakeWord v0.5.1 (SHA-256 épinglés). "
    "Leur licence est **ambiguë** : le code d'openWakeWord est sous Apache-2.0, mais son README place "
    "les modèles pré-entraînés sous CC BY-NC-SA 4.0, alors que `embedding_model.onnx` dérive du modèle "
    "`speech_embedding` de Google (TF Hub, Apache-2.0). Leur usage pour entraîner est admis ; **avant toute "
    "publication**, suivi prévu : régénérer le mel nous-mêmes (torchaudio, mêmes paramètres) et convertir "
    "directement `speech_embedding` (Apache-2.0) en ONNX, avec parité vérifiée contre les embeddings de "
    "référence, puis réexporter si besoin."
)


def _limits(report: dict, voices: Sequence[Voice]) -> str:
    items = []
    if not report.get("real_frr"):
        items.append("Chiffres mesurés sur des voix de synthèse seulement : aucun enregistrement réel n'a été évalué "
                     "(`$IFA_WW_DATA/real/<modèle>/` absent) ; les faux rejets sur de vraies voix et accents peuvent être plus élevés.")
    fixtures = sorted(v.id for v in voices if v.in_rust_fixtures and v.split == "train")
    if fixtures:
        items.append("Voix des fixtures Rust présentes à l'entraînement : " + ", ".join(f"`{f}`" for f in fixtures)
                     + " ; les tests Rust sur ces fixtures sont optimistes.")
    if not report.get("meets_target", True):
        items.append("La cible de fausses détections n'est atteinte à aucun seuil : seuil au moins de FA/h.")
    if report.get("model") == "fa_stop":
        items.append("Écho : voix d'Ifa (Kokoro `ff_siwis`), phrases d'évaluation tenues à l'écart de l'entraînement ; "
                     "un autre timbre de synthèse n'est pas couvert.")
    items.append("Positifs de test synthétiques (une synthèse par clip) : variabilité de prononciation limitée, "
                 "surtout pour Piper.")
    items.append("Statut de licence des modèles de caractéristiques : voir plus haut (à régler avant publication).")
    return "\n".join(f"- {i}" for i in items)


def write_model_card(out: Path, report: dict, datasets: Sequence[Dataset], voices: Sequence[Voice],
                     *, license: str = "Apache-2.0", version: int = 1, manifest_sha256: str = "") -> None:
    """`MODEL_CARD.md` d'après `MODEL_CARD.template.md` et `report.json`."""
    model = report["model"]
    values = {
        "file": f"ifa_wake_{model}_v{version}.onnx",
        "phrase": PHRASES[model],
        "model": model,
        "version": str(version),
        "features": FEATURES_ID,
        "threshold": _decimal(report["threshold"]),
        "license": license,
        "checkpoint": str(report.get("checkpoint", "")),
        "run": str(report.get("run", "")),
        "manifest_sha256": manifest_sha256 or str(report.get("manifest_sha256") or "—"),
        "usage": USAGE[model],
        "metrics": _metrics(report),
        "train_sources": _sources(datasets, "train"),
        "eval_sources": _sources(datasets, "eval"),
        "voices": _voices(voices),
        "features_license": FEATURES_LICENSE,
        "attributions": _attributions(datasets, voices),
        "limits": _limits(report, voices),
    }
    text = TEMPLATE.read_text(encoding="utf-8")
    for key, value in values.items():
        text = text.replace("{{" + key + "}}", value)
    if "{{" in text:
        raise ExportError(f"{TEMPLATE} : champ non rempli ({text[text.index('{{'):][:40]!r})")
    Path(out).write_text(text, encoding="utf-8")


# --- Paquet complet ------------------------------------------------------------------------------------------


def export_model(
    model: str,
    ckpt: Path,
    report_path: Path,
    out: Path,
    *,
    manifest: Path,
    voices: Sequence[Voice],
    datasets: Sequence[Dataset] | None = None,
    license: str = "Apache-2.0",
    version: int = 1,
    overwrite: bool = False,
) -> Path:
    """Écrit `<out>/<model>-v<version>/` (ONNX vérifié, fiche, licence, rapport,
    empreintes) et rend ce dossier ; remplacé d'un bloc (dossier temporaire).
    An existing bundle from **another run** is only replaced with `overwrite`."""
    from .manifest import load_manifest

    report_path = Path(report_path)
    report = json.loads(report_path.read_text(encoding="utf-8"))
    if report.get("model") != model:
        raise ExportError(f"{report_path} : rapport du modèle {report.get('model')!r}, pas {model!r}")
    if report.get("checkpoint") not in (None, Path(ckpt).name):
        raise ExportError(f"{report_path} : rapport du point {report.get('checkpoint')!r}, pas {Path(ckpt).name!r}")
    datasets = list(datasets) if datasets is not None else load_manifest(manifest)
    name = f"{model}-v{version}"
    final, work = Path(out) / name, Path(out) / f".{name}.tmp"
    if (old := final / "report.json").is_file() and not overwrite:
        try:
            old_run = json.loads(old.read_text(encoding="utf-8")).get("run")
        except (ValueError, OSError):
            old_run = None
        if old_run != report.get("run"):
            raise ExportError(f"{final}: bundle from run {old_run!r}, not {report.get('run')!r}; use --overwrite to replace it")
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    onnx_path = work / f"ifa_wake_{model}_v{version}.onnx"
    meta = model_metadata(model, float(report["threshold"]), manifest, license, version)
    export_onnx(ckpt, onnx_path, meta)
    check_onnx(onnx_path, ckpt)
    write_model_card(work / "MODEL_CARD.md", report, datasets, voices, license=license, version=version,
                     manifest_sha256=meta["ifa.manifest_sha256"])
    (work / "LICENSE").write_text(license_text(license), encoding="utf-8")
    shutil.copyfile(report_path, work / "report.json")
    write_sha256sums(work)
    shutil.rmtree(final, ignore_errors=True)
    work.replace(final)
    return final

