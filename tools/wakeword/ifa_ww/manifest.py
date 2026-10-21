"""Manifeste des jeux de données : sources, empreintes, licence, usage.

Règle bloquante : toute source qui entre dans l'entraînement (`use="train"`)
doit permettre l'usage commercial du modèle produit (`commercial_ok=True`).
Une source non commerciale reste admise pour l'évaluation (`use="eval"`).
Contrôle croisé : une source d'entraînement dont la chaîne de licence évoque
une clause restrictive (NC, SA, ND, recherche) est refusée même si elle est
marquée `commercial_ok`.

Toutes les URL sont en https (http admis seulement vers la boucle locale,
pour les tests).
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal
from urllib.parse import urlparse

CLIP_FILTERS = ("fsd50k", "musan")
USES = ("train", "eval")

_SHA256 = re.compile(r"^[0-9a-f]{64}$")
_MD5 = re.compile(r"^[0-9a-f]{32}$")
_ID = re.compile(r"^[a-z0-9_]+$")
_REQUIRED = {
    "id",
    "urls",
    "sha256",
    "license",
    "commercial_ok",
    "use",
    "attribution",
    "manual",
    "clip_filter",
}
_OPTIONAL = {"md5"}
# Clauses restrictives : sigles CC (mot entier, any case: « cc-by-nc-4.0 »), et mentions en clair.
_RESTRICTIVE_TAGS = re.compile(r"(?<![A-Za-z])(NC|SA|ND)(?![A-Za-z])", re.IGNORECASE)
_RESTRICTIVE_WORDS = re.compile(
    r"non[- ]?commercial|share[- ]?alike|no[- ]?deriv|research|recherche|personal use|usage personnel",
    re.IGNORECASE,
)
_LOOPBACK = {"127.0.0.1", "::1", "localhost"}


class ManifestError(ValueError):
    """Manifeste mal formé."""


class LicenseError(Exception):
    """Une donnée dont la licence l'interdit entrerait dans l'entraînement."""


@dataclass(frozen=True)
class Dataset:
    id: str
    urls: list[str]
    # Empreinte SHA-256 par nom de fichier (dernier segment du chemin de l'URL).
    sha256: dict[str, str]
    license: str
    commercial_ok: bool
    use: Literal["train", "eval"]
    # Auteur, source officielle de la licence et date de vérification.
    attribution: str
    # Téléchargement manuel (conditions à accepter sur le site du distributeur).
    manual: bool
    clip_filter: str | None
    # MD5 officiels publiés par le distributeur, contrôlés à l'épinglage.
    md5: dict[str, str] = field(default_factory=dict)


def is_secure_url(url: str) -> bool:
    """https, ou http vers la boucle locale (serveurs de test)."""
    parsed = urlparse(url)
    if parsed.scheme == "https":
        return bool(parsed.hostname)
    return parsed.scheme == "http" and parsed.hostname in _LOOPBACK


def restrictive_license(license: str) -> bool:
    """La chaîne de licence évoque-t-elle une clause NC, SA, ND ou de recherche ?"""
    return bool(_RESTRICTIVE_TAGS.search(license) or _RESTRICTIVE_WORDS.search(license))


def file_name(url: str) -> str:
    """Nom de fichier local d'une URL (dernier segment du chemin, sans requête)."""
    name = urlparse(url).path.rstrip("/").rsplit("/", 1)[-1]
    if not name or name in (".", ".."):
        raise ManifestError(f"URL sans nom de fichier : {url}")
    return name


def _check_hashes(ds_id: str, key: str, value: object, pattern: re.Pattern[str]) -> dict[str, str]:
    if not isinstance(value, dict):
        raise ManifestError(f"{ds_id} : `{key}` doit être un objet nom de fichier → empreinte")
    for name, digest in value.items():
        if not isinstance(digest, str) or not pattern.match(digest):
            raise ManifestError(f"{ds_id} : empreinte `{key}` invalide pour {name}")
    return dict(value)


def _parse(entry: object) -> Dataset:
    if not isinstance(entry, dict):
        raise ManifestError("chaque jeu de données doit être un objet")
    ds_id = entry.get("id")
    if not isinstance(ds_id, str) or not _ID.match(ds_id):
        raise ManifestError(f"identifiant invalide : {ds_id!r}")
    keys = set(entry)
    if missing := _REQUIRED - keys:
        raise ManifestError(f"{ds_id} : champs manquants {sorted(missing)}")
    if extra := keys - _REQUIRED - _OPTIONAL:
        raise ManifestError(f"{ds_id} : champs inconnus {sorted(extra)}")

    urls = entry["urls"]
    if not isinstance(urls, list) or not urls or not all(isinstance(u, str) for u in urls):
        raise ManifestError(f"{ds_id} : `urls` doit être une liste non vide de chaînes")
    if insecure := [u for u in urls if not is_secure_url(u)]:
        raise ManifestError(f"{ds_id} : URL non https refusée(s) {insecure}")
    for key in ("commercial_ok", "manual"):
        if not isinstance(entry[key], bool):
            raise ManifestError(f"{ds_id} : `{key}` doit être un booléen")
    for key in ("license", "attribution"):
        if not isinstance(entry[key], str) or not entry[key].strip():
            raise ManifestError(f"{ds_id} : `{key}` doit être une chaîne non vide")
    if entry["use"] not in USES:
        raise ManifestError(f"{ds_id} : `use` doit valoir {USES}")
    if entry["clip_filter"] is not None and entry["clip_filter"] not in CLIP_FILTERS:
        raise ManifestError(f"{ds_id} : `clip_filter` inconnu {entry['clip_filter']!r}")

    sha256 = _check_hashes(ds_id, "sha256", entry["sha256"], _SHA256)
    md5 = _check_hashes(ds_id, "md5", entry.get("md5", {}), _MD5)
    if not entry["manual"]:
        names = [file_name(u) for u in urls]
        if len(set(names)) != len(names):
            raise ManifestError(f"{ds_id} : deux URL donnent le même nom de fichier")
        for key, hashes in (("sha256", sha256), ("md5", md5)):
            if unknown := set(hashes) - set(names):
                raise ManifestError(f"{ds_id} : `{key}` cite des fichiers absents des URL {sorted(unknown)}")

    return Dataset(
        id=ds_id,
        urls=list(urls),
        sha256=sha256,
        license=entry["license"],
        commercial_ok=entry["commercial_ok"],
        use=entry["use"],
        attribution=entry["attribution"],
        manual=entry["manual"],
        clip_filter=entry["clip_filter"],
        md5=md5,
    )


def load_manifest(path: Path) -> list[Dataset]:
    try:
        doc = json.loads(Path(path).read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        raise ManifestError(f"{path} : JSON invalide ({e})") from e
    if not isinstance(doc, dict) or doc.get("version") != 1 or not isinstance(doc.get("datasets"), list):
        raise ManifestError(f"{path} : attendu {{\"version\": 1, \"datasets\": [...]}}")
    datasets = [_parse(e) for e in doc["datasets"]]
    seen: set[str] = set()
    for ds in datasets:
        if ds.id in seen:
            raise ManifestError(f"identifiant en double : {ds.id}")
        seen.add(ds.id)
    return datasets


def check_training_sources(datasets: list[Dataset]) -> None:
    """Lève `LicenseError` (en nommant la source) si une source d'entraînement
    ne permet pas l'usage commercial, ou si sa chaîne de licence évoque une
    clause restrictive alors qu'elle est marquée `commercial_ok`."""
    bad = [ds for ds in datasets if ds.use == "train" and not ds.commercial_ok]
    if bad:
        names = ", ".join(f"{ds.id} ({ds.license})" for ds in bad)
        raise LicenseError(
            f"source(s) non commerciale(s) marquée(s) pour l'entraînement : {names} ; "
            "les retirer ou les passer en use=\"eval\""
        )
    doubtful = [ds for ds in datasets if ds.use == "train" and restrictive_license(ds.license)]
    if doubtful:
        names = ", ".join(f"{ds.id} ({ds.license})" for ds in doubtful)
        raise LicenseError(
            f"licence restrictive (NC, SA, ND ou recherche) pour une source d'entraînement "
            f"marquée commercial_ok : {names} ; vérifier la licence ou passer en use=\"eval\""
        )


def record_sha256(path: Path, ds_id: str, hashes: dict[str, str]) -> None:
    """Écrit des empreintes SHA-256 dans le manifeste (épinglage)."""
    path = Path(path)
    doc = json.loads(path.read_text(encoding="utf-8"))
    for entry in doc["datasets"]:
        if entry.get("id") == ds_id:
            entry["sha256"] = {**entry.get("sha256", {}), **hashes}
            break
    else:
        raise ManifestError(f"jeu inconnu dans {path} : {ds_id}")
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)
