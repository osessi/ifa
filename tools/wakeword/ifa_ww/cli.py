"""`python -m ifa_ww <commande>`.

Le dossier de données est donné par `--data` ou la variable `IFA_WW_DATA`.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

from .fetch import ChecksumError, InsecureURLError, fetch, pin
from .manifest import Dataset, LicenseError, ManifestError, check_training_sources, load_manifest

DEFAULT_MANIFEST = Path(__file__).resolve().parent.parent / "datasets.json"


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

    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except (LicenseError, ManifestError, ChecksumError, InsecureURLError, ValueError) as e:
        print(f"erreur : {e}", file=sys.stderr)
        return 1
