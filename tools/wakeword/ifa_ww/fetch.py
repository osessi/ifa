"""Téléchargement vérifié vers `<racine>/raw/<id>/`.

- Téléchargement en flux dans `<nom>.part`, renommé sous le nom final
  seulement si le SHA-256 épinglé correspond : jamais de fichier partiel ou
  non vérifié sous le nom final.
- Un fichier déjà présent et vérifié n'est pas retéléchargé.
- Un fichier sans empreinte épinglée est refusé ; l'épinglage (`pin`, commande
  `fetch --pin`) se fait une fois, au premier téléchargement, en contrôlant le
  MD5 officiel quand le distributeur en publie un, puis le manifeste est committé.
- https seulement, redirections comprises (aucun passage de https à http).
- Un fichier manuel est copié (jamais lié) et la copie est rehachée avant
  d'être mise en place.
"""

from __future__ import annotations

import hashlib
import os
import sys
import urllib.request
from collections.abc import Callable
from pathlib import Path

from .manifest import Dataset, file_name, is_secure_url, record_sha256

CHUNK = 1 << 20
TIMEOUT_S = 60
USER_AGENT = "ifa-ww/0.1"


class ChecksumError(Exception):
    """Empreinte absente ou différente de celle du manifeste."""


class InsecureURLError(Exception):
    """URL ou redirection hors https."""


class _SecureRedirect(urllib.request.HTTPRedirectHandler):
    """Refuse toute redirection hors https, et tout passage de https à http."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        downgrade = req.full_url.startswith("https:") and not newurl.startswith("https:")
        if downgrade or not is_secure_url(newurl):
            raise InsecureURLError(f"redirection refusée (https exigé) : {req.full_url} → {newurl}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


_OPENER = urllib.request.build_opener(_SecureRedirect)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(CHUNK):
            h.update(chunk)
    return h.hexdigest()


def _download(url: str, part: Path) -> tuple[str, str]:
    """Télécharge `url` dans `part` ; rend (sha256, md5) du contenu reçu."""
    if not is_secure_url(url):
        raise InsecureURLError(f"URL refusée (https exigé) : {url}")
    sha, md5 = hashlib.sha256(), hashlib.md5()
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    show = sys.stderr.isatty()
    try:
        with _OPENER.open(req, timeout=TIMEOUT_S) as resp, open(part, "wb") as out:
            total = int(resp.headers.get("Content-Length") or 0)
            done = 0
            while chunk := resp.read(CHUNK):
                out.write(chunk)
                sha.update(chunk)
                md5.update(chunk)
                done += len(chunk)
                if show and total:
                    print(f"\r  {part.name[:-5]} : {done * 100 // total} %", end="", file=sys.stderr)
            if show and total:
                print(file=sys.stderr)
            if total and done != total:
                raise ChecksumError(f"{url} : {done} octets reçus sur {total}")
    except BaseException:
        part.unlink(missing_ok=True)
        raise
    return sha.hexdigest(), md5.hexdigest()


def _is_verified(dest: Path, expected: str | None) -> bool:
    if expected is None or not dest.exists():
        return False
    if sha256_file(dest) == expected:
        return True
    dest.unlink()  # corrompu ou d'une autre version : retéléchargé
    return False


def _check_digests(ds: Dataset, name: str, part: Path, sha: str, md5: str, *, pinning: bool) -> None:
    expected = ds.sha256.get(name)
    if expected is not None and sha != expected:
        part.unlink(missing_ok=True)
        raise ChecksumError(f"{ds.id}/{name} : SHA-256 {sha} au lieu de {expected}")
    if expected is None and not pinning:
        part.unlink(missing_ok=True)
        raise ChecksumError(f"{ds.id}/{name} : aucun SHA-256 épinglé (épingler avec `fetch --pin`)")
    official = ds.md5.get(name)
    if official is not None and md5 != official:
        part.unlink(missing_ok=True)
        raise ChecksumError(f"{ds.id}/{name} : md5 {md5} au lieu du md5 officiel {official}")


def _copy_manual(src: Path, part: Path, expected: str) -> None:
    """Copie `src` dans `part` (jamais de lien : le fichier de l'utilisateur
    pourrait changer ensuite) en hachant la copie ; refuse si elle diffère."""
    h = hashlib.sha256()
    try:
        with open(src, "rb") as f, open(part, "wb") as out:
            while chunk := f.read(CHUNK):
                out.write(chunk)
                h.update(chunk)
        if h.hexdigest() != expected:
            raise ChecksumError(
                f"{src.name} : la copie (SHA-256 {h.hexdigest()}) diffère du fichier vérifié ({expected})"
            )
    except BaseException:
        part.unlink(missing_ok=True)
        raise


def _fetch(
    ds: Dataset,
    root: Path,
    manual_file: Path | None,
    on_pin: Callable[[str, str], None] | None = None,
) -> Path:
    """`on_pin` (épinglage) reçoit (nom, sha256) de chaque fichier non encore
    épinglé, dès qu'il est vérifié : une interruption ne perd rien."""
    pinning = on_pin is not None
    raw = Path(root) / "raw" / ds.id
    raw.mkdir(parents=True, exist_ok=True)

    if ds.manual:
        if manual_file is None:
            raise ValueError(
                f"{ds.id} se télécharge à la main ({ds.urls[0]}) : passer le fichier avec --manual"
            )
        manual_file = Path(manual_file)
        sha = sha256_file(manual_file)
        matches = [n for n, d in ds.sha256.items() if d == sha]
        if matches:
            name = matches[0]
        elif ds.sha256 or not pinning:
            raise ChecksumError(
                f"{ds.id} : {manual_file.name} (SHA-256 {sha}) ne correspond à aucune empreinte épinglée"
                + ("" if ds.sha256 else " (épingler avec `fetch --pin`)")
            )
        else:
            name = manual_file.name
        dest = raw / name
        if not _is_verified(dest, sha):
            part = raw / (name + ".part")
            _copy_manual(manual_file, part, sha)
            os.replace(part, dest)
        if on_pin is not None and name not in ds.sha256:
            on_pin(name, sha)
        return raw

    names = [file_name(u) for u in ds.urls]
    if not pinning and (missing := [n for n in names if n not in ds.sha256]):
        raise ChecksumError(f"{ds.id} : aucun SHA-256 épinglé pour {missing} (épingler avec `fetch --pin`)")
    for url, name in zip(ds.urls, names):
        dest = raw / name
        if _is_verified(dest, ds.sha256.get(name)):
            continue
        part = raw / (name + ".part")
        sha, md5 = _download(url, part)
        _check_digests(ds, name, part, sha, md5, pinning=pinning)
        os.replace(part, dest)
        if on_pin is not None and name not in ds.sha256:
            on_pin(name, sha)
    return raw


def fetch(ds: Dataset, root: Path, manual_file: Path | None = None) -> Path:
    """Télécharge et vérifie tous les fichiers de `ds` ; rend `<root>/raw/<id>/`."""
    return _fetch(ds, root, manual_file)


def pin(ds: Dataset, root: Path, manifest_path: Path, manual_file: Path | None = None) -> dict[str, str]:
    """Premier téléchargement : vérifie les fichiers déjà épinglés, calcule le
    SHA-256 des autres (après contrôle du MD5 officiel s'il existe) et l'écrit
    dans le manifeste. Rend les empreintes nouvellement épinglées."""
    pinned: dict[str, str] = {}

    def record(name: str, sha: str) -> None:
        record_sha256(manifest_path, ds.id, {name: sha})
        pinned[name] = sha

    _fetch(ds, root, manual_file, on_pin=record)
    return pinned
