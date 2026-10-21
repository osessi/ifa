"""`python -m ifa_ww <commande>`.

Le dossier de données est donné par `--data` ou la variable `IFA_WW_DATA`.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

from .extract import UnsafeArchiveError
from .fetch import ChecksumError, InsecureURLError, fetch, pin
from .manifest import Dataset, LicenseError, ManifestError, check_training_sources, load_manifest

DEFAULT_MANIFEST = Path(__file__).resolve().parent.parent / "datasets.json"
DEFAULT_VOICES = Path(__file__).resolve().parent.parent / "voices.json"
DEFAULT_OUT = Path(__file__).resolve().parent.parent / "out"  # ignoré par git


def _data_root(arg: str | None) -> Path:
    value = arg or os.environ.get("IFA_WW_DATA")
    if not value:
        raise SystemExit("dossier de données inconnu : définir IFA_WW_DATA ou passer --data")
    return Path(value).expanduser()


def _table(datasets: list[Dataset]) -> str:
    rows = [("id", "usage", "commercial", "licence", "filtre", "épinglés")]
    for ds in datasets:
        total = 1 if ds.manual else len(ds.urls)
        rows.append(
            (
                ds.id,
                ds.use,
                "oui" if ds.commercial_ok else "NON",
                ds.license,
                ds.clip_filter or "-",
                f"{min(len(ds.sha256), total)}/{total}" + (" (manuel)" if ds.manual else ""),
            )
        )
    widths = [max(len(r[i]) for r in rows) for i in range(len(rows[0]))]
    return "\n".join("  ".join(c.ljust(w) for c, w in zip(r, widths)).rstrip() for r in rows)


def _cmd_licenses(args: argparse.Namespace) -> int:
    datasets = load_manifest(args.manifest)
    print(_table(datasets))
    check_training_sources(datasets)
    print("\nSources d'entraînement : toutes permettent l'usage commercial.")
    return 0


# Jeux extraits par `extract --all` (archives lues par features / eval).
EXTRACT_ALL = (
    "common_voice_fr", "mls_fr", "librispeech_360", "fsd50k", "musan", "voxpopuli_fr", "librispeech_test_clean",
)


def _all_fetchable(datasets: dict[str, Dataset], voices: Path) -> list[str]:
    """Jeux à télécharger par `fetch --all` : tous sauf les manuels, et sauf
    Chatterbox s'il est désactivé dans `voices.json`."""
    import json

    chatterbox = json.loads(Path(voices).read_text(encoding="utf-8")).get("chatterbox", {})
    skip = set() if chatterbox.get("enabled") else {chatterbox.get("model")}
    return [i for i, ds in datasets.items() if not ds.manual and i not in skip]


def _cmd_fetch(args: argparse.Namespace) -> int:
    datasets = {ds.id: ds for ds in load_manifest(args.manifest)}
    check_training_sources(list(datasets.values()))
    if args.all == bool(args.ids):
        raise SystemExit("donner des identifiants de jeux, ou --all")
    if args.all:
        args.ids = _all_fetchable(datasets, DEFAULT_VOICES)
    if unknown := [i for i in args.ids if i not in datasets]:
        raise SystemExit(f"jeu(x) inconnu(s) : {', '.join(unknown)}")
    if args.manual and len(args.ids) != 1:
        raise SystemExit("--manual ne s'utilise qu'avec un seul jeu")
    root = _data_root(args.data)
    manual = Path(args.manual).expanduser() if args.manual else None
    for ds_id in args.ids:
        ds = datasets[ds_id]
        if args.pin:
            pinned = pin(ds, root, args.manifest, manual_file=manual)
            for name, sha in pinned.items():
                print(f"{ds_id}/{name} épinglé : {sha}")
            print(f"{ds_id} : vérifié dans {root / 'raw' / ds_id}")
        else:
            print(f"{ds_id} : vérifié dans {fetch(ds, root, manual_file=manual)}")
    return 0


def _cmd_synth(args: argparse.Namespace) -> int:
    import logging

    from .synth import generate

    logging.basicConfig(level=logging.WARNING, format="%(levelname)s %(name)s : %(message)s")
    root = _data_root(args.data)
    out = generate(
        args.kind,
        args.model,
        args.n,
        args.split,
        root,
        args.seed,
        voices_path=args.voices,
        manifest_path=args.manifest,
        source=args.source,
        extract=args.extract,
    )
    print(f"{args.n} clips dans {out}")
    return 0


def _cmd_voices_chatterbox(args: argparse.Namespace) -> int:
    import json

    from .synth import chatterbox_voices, write_voices

    cfg = json.loads(Path(args.voices).read_text(encoding="utf-8"))["chatterbox"]
    if not cfg["enabled"]:
        raise SystemExit(f"Chatterbox désactivé : passer `chatterbox.enabled` à true dans {args.voices}")
    root = _data_root(args.data)
    out = Path(args.out) if args.out else root / "voices.chatterbox.json"
    audit = out.with_name(out.stem + ".audit.json")
    voices = chatterbox_voices(
        root,
        args.train if args.train is not None else cfg["train_speakers"],
        args.test if args.test is not None else cfg["test_speakers"],
        args.seed,
        model=cfg["model"],
        license=cfg["license"],
        audit_path=audit,
    )
    write_voices(out, voices)
    print(f"{len(voices)} voix Chatterbox dans {out} (comptes par genre et accent : {audit})")
    return 0


def _cmd_listen(args: argparse.Namespace) -> int:
    import logging

    from .synth import listening_sheet

    logging.basicConfig(level=logging.WARNING, format="%(levelname)s %(name)s : %(message)s")
    root = _data_root(args.data)
    out = Path(args.out) if args.out else root
    sheet = listening_sheet(
        out, args.n, args.seed, voices_path=args.voices, voice_ids=args.voice or None, models=tuple(args.models), root=root
    )
    print(f"feuille d'écoute : {sheet / 'index.html'}")
    return 0


def _cmd_extract(args: argparse.Namespace) -> int:
    from .extract import extract

    datasets = {ds.id: ds for ds in load_manifest(args.manifest)}
    if args.all == bool(args.ids):
        raise SystemExit("donner des identifiants de jeux, ou --all")
    if args.all:
        args.ids = list(EXTRACT_ALL)
    if unknown := [i for i in args.ids if i not in datasets]:
        raise SystemExit(f"jeu(x) inconnu(s) : {', '.join(unknown)}")
    root = _data_root(args.data)
    for ds_id in args.ids:
        print(f"{ds_id} : extrait dans {extract(datasets[ds_id], root, max_bytes=int(args.max_gb * 2**30))}")
    return 0


def _cmd_features(args: argparse.Namespace) -> int:
    import logging

    from .features import Embedder, build_features, load_feature_cfg, models_dir

    logging.basicConfig(level=logging.WARNING, format="%(levelname)s %(name)s : %(message)s")
    model, cfg = load_feature_cfg(Path(args.config))
    root = _data_root(args.data)
    # --models, sinon IFA_MODELS_DIR, sinon <données>/raw/openwakeword_features.
    embedder = Embedder.from_dir(models_dir(args.models, root), cfg.n_threads, manifest=args.manifest)
    out = build_features(model, cfg, root, embedder=embedder, manifest=args.manifest, voices_path=args.voices)
    print(f"caractéristiques de {model} dans {out}")
    return 0


def _cmd_train(args: argparse.Namespace) -> int:
    import logging

    from .train import train_from_config

    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s : %(message)s")
    best = train_from_config(Path(args.config), _data_root(args.data), device=args.device, run=args.run, resume=args.resume)
    print(f"meilleur point de contrôle : {best}")
    return 0


def _cmd_eval(args: argparse.Namespace) -> int:
    import logging

    from . import evaluate as ev

    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s : %(message)s")
    cfg = ev.load_eval_cfg(Path(args.config))
    root = _data_root(args.data)
    ckpt = ev.checkpoint_of_run(root, cfg.model, args.run or ev.default_run(Path(args.config)))
    report = ev.evaluate(ckpt, cfg, root, models=args.models, voices_path=args.voices, manifest=args.manifest,
                         cache_dir=root / EVAL_CACHE)
    print(f"seuil recommandé : {report['threshold']}")
    print("FA/h : " + ", ".join(f"{k} {v:.3f}" for k, v in report["fa_per_hour"].items()))
    print("FRR : " + ", ".join(f"{k} {v:.3f}" for k, v in report["frr"].items()))
    print(f"rapport : {ckpt.parent / 'report.json'}")
    return 0


def _all_voices(root: Path, voices: Path) -> list:
    from .synth import load_voices

    out = load_voices(voices)
    if (extra := Path(root) / "voices.chatterbox.json").is_file():
        out += load_voices(extra)
    return out


def _export_cfg(doc: dict) -> tuple[str, int]:
    section = doc.get("export") or {}
    if unknown := set(section) - {"license", "version"}:
        raise ValueError(f"clés inconnues dans `export` : {sorted(unknown)}")
    return str(section.get("license", "Apache-2.0")), int(section.get("version", 1))


def _cmd_export(args: argparse.Namespace) -> int:
    from . import evaluate as ev
    from .export import export_model

    doc = _load_doc(Path(args.config))
    model = doc["model"]
    root = _data_root(args.data)
    ckpt = ev.checkpoint_of_run(root, model, args.run or ev.default_run(Path(args.config)))
    license, version = _export_cfg(doc)
    out = export_model(model, ckpt, ckpt.parent / "report.json", Path(args.out), manifest=args.manifest,
                       voices=_all_voices(root, args.voices), license=license, version=version, overwrite=args.overwrite)
    print(f"modèle exporté dans {out}")
    return 0


# --- `all` : synth → features → train → eval → export ----------------------------------------------

PIPELINE_ORDER = ("synth", "features", "train", "eval", "export")
EVAL_CACHE = Path("cache") / "eval_streams"
_PHRASES = Path(__file__).resolve().parent / "phrases.py"


def _load_doc(path: Path) -> dict:
    import yaml

    from .synth import MODELS

    doc = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    if not isinstance(doc, dict) or doc.get("model") not in MODELS:
        raise ValueError(f"{path} : `model` doit valoir l'un de {MODELS}")
    return doc


def _h(*parts) -> str:
    import hashlib
    import json

    return hashlib.sha256(json.dumps(parts, sort_keys=True, default=str, ensure_ascii=False).encode()).hexdigest()


def synth_jobs(doc: dict) -> list[dict]:
    """Générations de la section `synth` : `clips.<kind>.<split>: n` ; positifs
    découpés dans des phrases porteuses."""
    import hashlib

    section = doc.get("synth") or {}
    if unknown := set(section) - {"seed", "clips"}:
        raise ValueError(f"clés inconnues dans `synth` : {sorted(unknown)}")
    seed = int(section.get("seed", 0))
    jobs = []
    for kind, splits in (section.get("clips") or {}).items():
        for split, n in (splits or {}).items():
            offset = int.from_bytes(hashlib.sha256(f"{kind}:{split}".encode()).digest()[:3], "big")
            jobs.append({"kind": kind, "split": split, "n": int(n), "seed": seed + offset, "extract": kind == "positive"})
    return jobs


def _step_hashes(ctx: dict) -> dict[str, str]:
    """Empreinte de chaque étape : sa section de config, les fichiers qu'elle lit
    et l'empreinte de l'étape précédente (un changement relance la suite)."""
    from .fetch import sha256_file

    doc = ctx["doc"]
    files = {k: sha256_file(Path(p)) for k, p in (("manifest", ctx["manifest"]), ("voices", ctx["voices"]),
                                                   ("phrases", _PHRASES))}
    # Chatterbox voices picked on the data machine: their test speakers are excluded
    # from the negatives (features) and the voices are listed in the model card (export).
    chatterbox = ctx["root"] / "voices.chatterbox.json"
    files["chatterbox"] = sha256_file(chatterbox) if chatterbox.is_file() else None
    out = {"synth": _h("synth", doc["model"], doc.get("synth"), {k: v for k, v in files.items() if k != "chatterbox"})}
    out["features"] = _h("features", doc.get("features"), out["synth"], files["manifest"], files["chatterbox"])
    train = {k: v for k, v in (doc.get("train") or {}).items() if k != "device"}  # le device ne change pas le résultat
    out["train"] = _h("train", train, out["features"])
    out["eval"] = _h("eval", doc.get("eval"), out["train"], files["voices"])
    out["export"] = _h("export", doc.get("export"), out["eval"], files["chatterbox"])
    return out


def _run_dir(ctx: dict) -> Path:
    return ctx["root"] / "runs" / ctx["model"] / str((ctx["doc"].get("train") or {}).get("run", "v1"))


def _clip_index(ctx: dict, job: dict) -> Path:
    return ctx["root"] / "clips" / ctx["model"] / job["kind"] / job["split"] / "tts" / "index.jsonl"


def _step_output_ok(step: str, ctx: dict) -> bool:
    """La sortie de l'étape est-elle sur le disque ?"""
    from .export import verify_sha256sums

    root, model = ctx["root"], ctx["model"]
    if step == "synth":
        return all(_clip_index(ctx, j).is_file() for j in synth_jobs(ctx["doc"]))
    if step == "features":
        return (root / "features" / model / "meta.json").is_file()
    if step == "train":
        return (_run_dir(ctx) / "best.json").is_file()
    if step == "eval":
        return (_run_dir(ctx) / "report.json").is_file()
    if step == "export":
        _, version = _export_cfg(ctx["doc"])
        return verify_sha256sums(ctx["out"] / f"{model}-v{version}")
    raise ValueError(step)


def _step_synth(ctx: dict) -> None:
    from .synth import generate

    for job in synth_jobs(ctx["doc"]):
        key, h = f"synth:{job['kind']}:{job['split']}", _h(job, ctx["hashes"]["synth"])
        if ctx["stamps"].get(key) == h and _clip_index(ctx, job).is_file():
            continue  # génération déjà faite (reprise)
        ctx["stamps"].pop(key, None)
        ctx["save"]()
        print(f"synth : {job['n']} clips {job['kind']}/{job['split']}", flush=True)
        generate(job["kind"], ctx["model"], job["n"], job["split"], ctx["root"], job["seed"],
                 voices_path=ctx["voices"], manifest_path=ctx["manifest"], extract=job["extract"])
        ctx["stamps"][key] = h
        ctx["save"]()


def _step_features(ctx: dict) -> None:
    from .features import Embedder, build_features, load_feature_cfg, models_dir

    model, cfg = load_feature_cfg(ctx["config"])
    embedder = Embedder.from_dir(models_dir(ctx["models"], ctx["root"]), cfg.n_threads, manifest=ctx["manifest"])
    build_features(model, cfg, ctx["root"], embedder=embedder, manifest=ctx["manifest"], voices_path=ctx["voices"])


def _train(config: Path, root: Path, device: str | None, resume: bool) -> None:
    from .train import train_from_config

    train_from_config(config, root, device=device, resume=resume)


def _step_train(ctx: dict) -> None:
    # `train:started` = hash of the training in progress, saved before it starts:
    # resume from `last.pt` only if it is the same hash (an interruption); otherwise
    # (config or features changed, or first launch) start from scratch.
    h = ctx["hashes"]["train"]
    resume = ctx["stamps"].get("train:started") == h
    ctx["stamps"]["train:started"] = h
    ctx["save"]()
    _train(ctx["config"], ctx["root"], ctx["device"], resume)
    ctx["stamps"].pop("train:started", None)
    ctx["save"]()


def _step_eval(ctx: dict) -> None:
    from . import evaluate as ev

    cfg = ev.load_eval_cfg(ctx["config"])
    ckpt = ev.checkpoint_of_run(ctx["root"], ctx["model"], _run_dir(ctx).name)
    ev.evaluate(ckpt, cfg, ctx["root"], models=ctx["models"], voices_path=ctx["voices"], manifest=ctx["manifest"],
                cache_dir=ctx["root"] / EVAL_CACHE)


def _step_export(ctx: dict) -> None:
    from . import evaluate as ev
    from .export import export_model

    ckpt = ev.checkpoint_of_run(ctx["root"], ctx["model"], _run_dir(ctx).name)
    license, version = _export_cfg(ctx["doc"])
    export_model(ctx["model"], ckpt, ckpt.parent / "report.json", ctx["out"], manifest=ctx["manifest"],
                 voices=_all_voices(ctx["root"], ctx["voices"]), license=license, version=version,
                 overwrite=ctx.get("overwrite", False))


PIPELINE_STEPS = {
    "synth": _step_synth,
    "features": _step_features,
    "train": _step_train,
    "eval": _step_eval,
    "export": _step_export,
}


def _cmd_all(args: argparse.Namespace) -> int:
    import json
    import logging

    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s : %(message)s")
    config = Path(args.config)
    doc = _load_doc(config)
    root = _data_root(args.data)
    ctx = {
        "config": config, "doc": doc, "model": doc["model"], "root": root, "device": args.device,
        "models": args.models, "manifest": Path(args.manifest), "voices": Path(args.voices), "out": Path(args.out),
        "overwrite": args.overwrite,
    }
    # Module code is not part of the hashes: after a code change that alters a result,
    # `--force <step>` reruns that step and every later one.
    force_from = PIPELINE_ORDER.index(args.force) if args.force else len(PIPELINE_ORDER)
    stamp_path = root / "stamps" / f"{doc['model']}.json"
    stamps = json.loads(stamp_path.read_text(encoding="utf-8")) if stamp_path.is_file() else {}

    def save() -> None:
        stamp_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = stamp_path.with_name(stamp_path.name + ".tmp")
        tmp.write_text(json.dumps(stamps, indent=1, sort_keys=True) + "\n", encoding="utf-8")
        tmp.replace(stamp_path)

    ctx.update(stamps=stamps, save=save, hashes=_step_hashes(ctx))
    for i, step in enumerate(PIPELINE_ORDER):
        if i < force_from and stamps.get(step) == ctx["hashes"][step] and _step_output_ok(step, ctx):
            print(f"{step} : à jour, sauté", flush=True)
            continue
        for later in PIPELINE_ORDER[i:]:  # cette étape et la suite sont à refaire
            stamps.pop(later, None)
        save()
        print(f"{step} : en cours", flush=True)
        PIPELINE_STEPS[step](ctx)
        stamps[step] = ctx["hashes"][step]
        save()
    print(f"{doc['model']} : chaîne complète ; modèle dans {ctx['out']}")
    return 0


def _cmd_golden(args: argparse.Namespace) -> int:
    from .features import Embedder, golden, models_dir

    embedder = Embedder.from_dir(models_dir(args.models), 1, manifest=args.manifest)
    golden(Path(args.wav), Path(args.out), embedder=embedder)
    print(f"embeddings de référence dans {args.out}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m ifa_ww")
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST, help="manifeste des jeux de données")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("licenses", help="affiche les licences et refuse toute source d'entraînement non commerciale")
    p.set_defaults(func=_cmd_licenses)

    p = sub.add_parser("fetch", help="télécharge et vérifie des jeux de données (volumineux)")
    p.add_argument("ids", nargs="*", metavar="id")
    p.add_argument("--all", action="store_true", help="tous les jeux non manuels (Chatterbox seulement s'il est activé)")
    p.add_argument("--manual", help="fichier téléchargé à la main (jeux `manual`)")
    p.add_argument("--pin", action="store_true", help="premier téléchargement : épingle les SHA-256 manquants dans le manifeste")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_fetch)

    p = sub.add_parser("synth", help="synthétise des clips (extra tts ; poids des voix dans $IFA_WW_DATA/raw)")
    p.add_argument("--model", required=True, choices=("ifa", "he_fa", "fa_stop"))
    p.add_argument("--kind", required=True, choices=("positive", "adversarial", "speech"))
    p.add_argument("--split", required=True, choices=("train", "test"))
    p.add_argument("--n", type=int, required=True, help="nombre de clips")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix")
    p.add_argument("--source", default="tts", help="sous-dossier de la source (tts, chatterbox…)")
    p.add_argument("--extract", action="store_true", help="positifs découpés dans des phrases porteuses (recommandé)")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_synth)

    p = sub.add_parser("listen", help="feuille d'écoute : positifs découpés par voix et par modèle")
    p.add_argument("--n", type=int, default=3, help="clips par voix et par modèle")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix")
    p.add_argument("--voice", action="append", help="restreindre à cette voix (répétable)")
    p.add_argument("--models", nargs="+", default=["ifa", "he_fa", "fa_stop"], choices=("ifa", "he_fa", "fa_stop"))
    p.add_argument("--out", help="dossier de sortie (défaut : $IFA_WW_DATA) ; la feuille va dans <out>/listen/")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_listen)

    p = sub.add_parser("voices-chatterbox", help="choisit des voix Common Voice FR à cloner avec Chatterbox (facultatif)")
    p.add_argument("--train", type=int, help="locuteurs d'entraînement (défaut : voices.json)")
    p.add_argument("--test", type=int, help="locuteurs de test (défaut : voices.json)")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix (section `chatterbox`)")
    p.add_argument("--out", help="fichier de sortie (défaut : $IFA_WW_DATA/voices.chatterbox.json)")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_voices_chatterbox)

    p = sub.add_parser("extract", help="extrait les archives vérifiées d'un jeu (contrôles anti-traversée, plafonds)")
    p.add_argument("ids", nargs="*", metavar="id")
    p.add_argument("--all", action="store_true", help=f"tous les jeux à archives : {', '.join(EXTRACT_ALL)}")
    p.add_argument("--max-gb", type=float, default=400.0, help="plafond décompressé par archive, en Gio (défaut : 400)")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_extract)

    p = sub.add_parser("features", help="caractéristiques mel + embedding d'un modèle (clips + négatifs)")
    p.add_argument("--config", required=True, help="configs/<modèle>.yaml")
    p.add_argument("--models", help="dossier des modèles mel / embedding (défaut : $IFA_MODELS_DIR, puis <données>/raw/openwakeword_features)")
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix (locuteurs de test exclus)")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_features)

    p = sub.add_parser("train", help="entraîne le classifieur d'un modèle (extra train ; reprise automatique)")
    p.add_argument("--config", required=True, help="configs/<modèle>.yaml")
    p.add_argument("--device", choices=("auto", "cpu", "cuda", "mps"), help="surcharge train.device")
    p.add_argument("--run", help="nom du run (défaut : train.run, « v1 ») ; dossier runs/<modèle>/<run>/")
    p.add_argument("--no-resume", dest="resume", action="store_false", help="efface le run et repart de zéro")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_train)

    p = sub.add_parser("eval", help="FA/h, faux rejets et règle de pause d'un run (extra train)")
    p.add_argument("--config", required=True, help="configs/<modèle>.yaml")
    p.add_argument("--run", help="nom du run (défaut : train.run, « v1 ») ; meilleur point de best.json")
    p.add_argument("--models", help="dossier des modèles mel / embedding (défaut : $IFA_MODELS_DIR, puis <données>/raw/openwakeword_features)")
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix (voix de test)")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_eval)

    p = sub.add_parser("export", help="exporte le meilleur point d'un run en ONNX + fiche de modèle (extra train)")
    p.add_argument("--config", required=True, help="configs/<modèle>.yaml")
    p.add_argument("--run", help="nom du run (défaut : train.run, « v1 »)")
    p.add_argument("--out", default=str(DEFAULT_OUT), help="dossier de sortie (défaut : tools/wakeword/out)")
    p.add_argument("--overwrite", action="store_true", help="replace an exported bundle from another run")
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_export)

    p = sub.add_parser("all", help="synth → features → train → eval → export ; étapes à jour sautées, reprise")
    p.add_argument("--config", required=True, help="configs/<modèle>.yaml")
    p.add_argument("--device", choices=("auto", "cpu", "cuda", "mps"), help="surcharge train.device")
    p.add_argument("--models", help="dossier des modèles mel / embedding")
    p.add_argument("--out", default=str(DEFAULT_OUT), help="dossier de sortie (défaut : tools/wakeword/out)")
    p.add_argument("--voices", type=Path, default=DEFAULT_VOICES, help="fichier des voix")
    p.add_argument("--force", nargs="?", const="synth", choices=PIPELINE_ORDER,
                   help="rerun this step (default: synth) and every later one, even if up to date (after a code change)")
    p.add_argument("--overwrite", action="store_true", help="replace an exported bundle from another run")
    p.add_argument("--data", help="dossier de données (défaut : $IFA_WW_DATA)")
    p.set_defaults(func=_cmd_all)

    p = sub.add_parser("golden", help="embeddings en flux d'un WAV, référence du test de parité Rust")
    p.add_argument("wav")
    p.add_argument("out", help="fichier JSON écrit")
    p.add_argument("--models", help="dossier des modèles mel / embedding (défaut : $IFA_MODELS_DIR, puis $IFA_WW_DATA/raw/openwakeword_features)")
    p.set_defaults(func=_cmd_golden)

    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except (
        LicenseError,
        ManifestError,
        ChecksumError,
        InsecureURLError,
        UnsafeArchiveError,
        ValueError,
        FileNotFoundError,
        RuntimeError,
    ) as e:
        print(f"erreur : {e}", file=sys.stderr)
        return 1
