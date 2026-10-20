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


def _cmd_fetch(args: argparse.Namespace) -> int:
    datasets = {ds.id: ds for ds in load_manifest(args.manifest)}
    check_training_sources(list(datasets.values()))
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
    report = ev.evaluate(ckpt, cfg, root, models=args.models, voices_path=args.voices, manifest=args.manifest)
    print(f"seuil recommandé : {report['threshold']}")
    print("FA/h : " + ", ".join(f"{k} {v:.3f}" for k, v in report["fa_per_hour"].items()))
    print("FRR : " + ", ".join(f"{k} {v:.3f}" for k, v in report["frr"].items()))
    print(f"rapport : {ckpt.parent / 'report.json'}")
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
    p.add_argument("ids", nargs="+", metavar="id")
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
    p.add_argument("ids", nargs="+", metavar="id")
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
