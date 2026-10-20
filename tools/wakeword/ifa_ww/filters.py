"""Filtres par clip pour les jeux dont la licence varie d'un fichier à l'autre.

Principe : liste blanche, échec fermé. Un clip n'entre dans l'entraînement que
si sa licence est explicitement reconnue comme permettant l'usage commercial
(CC0, domaine public, CC BY). Tout le reste (CC BY-NC, Sampling+, licence
absente ou inconnue) est écarté.

Les chemins rendus sont relatifs à `<racine>/raw/<id>/`.
"""

from __future__ import annotations

import json
import re
from collections.abc import Callable
from pathlib import Path

from .manifest import Dataset, LicenseError

# FSD50K : URL de licence Freesound par clip (`*_clips_info_FSD50K.json`).
_FSD50K_OK = re.compile(r"^https?://creativecommons\.org/(publicdomain/zero/1\.0|licenses/by/\d\.\d)/?$")

# MUSAN : sous-dossiers retenus (`music/` exclu : licences hétérogènes, dont BY-SA et NC).
# Liste blanche des sous-dossiers dont le fichier LICENSE a été lu : un dossier
# inconnu (autre version de l'archive) est écarté même s'il a un LICENSE.
MUSAN_KINDS = ("noise", "speech")
MUSAN_SUBFOLDERS = {"noise": ("free-sound", "sound-bible"), "speech": ("librivox", "us-gov")}
_MUSAN_ENTRY_OK = re.compile(r"^(public domain|cc0( 1\.0)?|(cc )?(attribution|by)( \d\.\d)?)$")
_MUSAN_SEPARATOR = re.compile(r"^={10,}\s*$")


def _fsd50k(raw: Path) -> set[str]:
    infos = sorted(raw.rglob("*_clips_info_FSD50K.json"))
    if not infos:
        raise LicenseError(f"fsd50k : aucun *_clips_info_FSD50K.json sous {raw} (métadonnées non extraites ?)")
    allowed: set[str] = set()
    for info in infos:
        split = info.name.split("_clips_info_FSD50K.json")[0]  # "dev" ou "eval"
        clips = json.loads(info.read_text(encoding="utf-8"))
        for clip_id, meta in clips.items():
            if _FSD50K_OK.match(str(meta.get("license", "")).strip()):
                allowed.add(f"FSD50K.{split}_audio/{clip_id}.wav")
    return allowed


def _normalize(text: str) -> str:
    return " ".join(text.lower().split())


def _musan_licensed_stems(license_file: Path) -> set[str] | None:
    """Rend les noms (sans extension) admis d'après un fichier LICENSE de MUSAN,
    ou None si le fichier couvre tout le dossier d'une licence admise."""
    lines = license_file.read_text(encoding="utf-8", errors="replace").splitlines()
    per_file = [l for l in lines if l.strip().lower().startswith("license:")]
    if not per_file:
        # Déclaration globale du dossier (free-sound, librivox, us-gov).
        return None if "public domain" in _normalize(" ".join(lines)) else set()
    stems: set[str] = set()
    block: list[str] = []
    for line in [*lines, "=" * 10]:
        if not _MUSAN_SEPARATOR.match(line):
            block.append(line.strip())
            continue
        licenses = [l.split(":", 1)[1] for l in block if l.lower().startswith("license:")]
        # Une entrée peut répéter sa ligne License: ; toutes doivent être admises.
        if licenses and all(_MUSAN_ENTRY_OK.match(_normalize(l)) for l in licenses):
            stems.update(l for l in block if re.fullmatch(r"[a-z]+(-[a-z]+)+-\d+", l))
        block = []
    return stems


def _musan(raw: Path) -> set[str]:
    base = next((d for d in (raw / "musan", raw) if any((d / k).is_dir() for k in MUSAN_KINDS)), None)
    if base is None:
        raise LicenseError(f"musan : dossiers {MUSAN_KINDS} introuvables sous {raw} (archive non extraite ?)")
    allowed: set[str] = set()
    for kind in MUSAN_KINDS:
        for sub in sorted(p for p in (base / kind).glob("*") if p.is_dir()):
            if sub.name not in MUSAN_SUBFOLDERS[kind]:
                continue  # dossier non relu : exclu
            license_file = sub / "LICENSE"
            if not license_file.is_file():
                continue  # licence inconnue : exclu
            stems = _musan_licensed_stems(license_file)
            for wav in sub.glob("*.wav"):
                if stems is None or wav.stem in stems:
                    allowed.add(wav.relative_to(raw).as_posix())
    return allowed


_FILTERS: dict[str, Callable[[Path], set[str]]] = {"fsd50k": _fsd50k, "musan": _musan}


def allowed_clips(ds: Dataset, root: Path) -> set[str]:
    """Clips de `ds` admis à l'entraînement, relatifs à `<root>/raw/<id>/`."""
    if ds.clip_filter is None:
        raise ValueError(f"{ds.id} : pas de filtre par clip (licence uniforme pour tout le jeu)")
    return _FILTERS[ds.clip_filter](Path(root) / "raw" / ds.id)
