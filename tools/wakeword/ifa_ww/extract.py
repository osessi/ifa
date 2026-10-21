"""Extraction sûre des archives vérifiées de `<racine>/raw/<id>/`.

Les archives téléchargées (FSD50K, MUSAN, MLS, LibriSpeech, Common Voice,
VoxPopuli) sont des données non fiables. Règles :

- seules les archives dont le SHA-256 épinglé correspond sont ouvertes ;
- noms de membres : jamais absolus, jamais de `..`, de `\\`, de lecteur
  (`C:`) ni d'octet nul ; aucun lien (symbolique ou physique), aucun fichier
  spécial ; noms en double refusés (zip) ;
- tar : en plus, `filter="data"` de `tarfile` ;
- zip : taille totale annoncée bornée avant d'écrire quoi que ce soit, copie
  bornée à la taille annoncée, CRC contrôlé par `zipfile` ;
- taille totale et nombre de membres plafonnés (`max_bytes`, `max_members`) ;
- zip en plusieurs parties (`X.z01 … X.zip`, Info-ZIP `zip -s`, FSD50K) :
  parties lues bout à bout sans copie ; le répertoire central est réécrit en
  mémoire avec des positions absolues (équivalent de `zip -s 0`) ;
- extraction dans un dossier temporaire du jeu, puis déplacement : en cas
  d'erreur rien n'est laissé ; un marqueur évite de réextraire une archive.
"""

from __future__ import annotations

import io
import json
import os
import re
import shutil
import stat
import struct
import tarfile
import zipfile
from pathlib import Path

from .fetch import ChecksumError, sha256_file
from .manifest import Dataset, file_name

DEFAULT_MAX_BYTES = 400 * 2**30  # 400 Gio décompressés par archive
DEFAULT_MAX_MEMBERS = 5_000_000
COPY_CHUNK = 1 << 20
MARKERS = ".extracted"

_TAR = (".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tar.xz")
_PART = re.compile(r"^(?P<stem>.+)\.z(?P<n>\d{2,})$")
_DRIVE = re.compile(r"^[A-Za-z]:")


class UnsafeArchiveError(Exception):
    """Archive refusée : membre dangereux, ou plafond dépassé."""


# --- Noms ------------------------------------------------------------------------------


def safe_parts(name: str) -> tuple[str, ...]:
    """Composants d'un nom de membre, ou `UnsafeArchiveError`."""
    if not name or "\0" in name or "\\" in name or name.startswith("/") or _DRIVE.match(name):
        raise UnsafeArchiveError(f"nom de membre refusé : {name!r}")
    parts = tuple(p for p in name.split("/") if p not in ("", "."))
    if ".." in parts:
        raise UnsafeArchiveError(f"nom de membre refusé (..) : {name!r}")
    return parts


def archive_groups(names: list[str]) -> list[list[str]]:
    """Archives parmi `names` : chaque tar seul ; chaque zip avec ses parties
    `.z01, .z02…` (ordre des disques), puis le `.zip` (dernier disque)."""
    names = sorted(set(names))
    groups: list[list[str]] = []
    for name in names:
        if name.endswith(".zip"):
            stem = name[:-4]
            parts = sorted((int(m["n"]), n) for n in names if (m := _PART.match(n)) and m["stem"] == stem)
            groups.append([n for _, n in parts] + [name])
        elif name.endswith(_TAR):
            groups.append([name])
    return groups


# --- Zip en plusieurs parties --------------------------------------------------------------

_ECD = struct.Struct("<4s4H2LH")
_Z64_LOC = struct.Struct("<4sLQL")
_Z64_ECD = struct.Struct("<4sQ2H2L4Q")
_CD = struct.Struct("<4s6H3L5H2L")
_MAX32, _MAX16 = 0xFFFFFFFF, 0xFFFF


class _Concat(io.RawIOBase):
    """Fichiers bout à bout jusqu'à `limit`, suivis de `tail` (en mémoire)."""

    def __init__(self, parts: list[Path], limit: int, tail: bytes):
        self._files = [open(p, "rb") for p in parts]
        self._starts: list[int] = []
        pos = 0
        for p in parts:
            self._starts.append(pos)
            pos += p.stat().st_size
        self._limit = limit
        self._tail = tail
        self._size = limit + len(tail)
        self._pos = 0

    def readable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def tell(self) -> int:
        return self._pos

    def seek(self, offset: int, whence: int = 0) -> int:
        base = {0: 0, 1: self._pos, 2: self._size}[whence]
        self._pos = max(0, base + offset)
        return self._pos

    def readinto(self, b) -> int:
        if self._pos >= self._size:
            return 0
        if self._pos >= self._limit:
            data = self._tail[self._pos - self._limit : self._pos - self._limit + len(b)]
        else:
            i = max(k for k, s in enumerate(self._starts) if s <= self._pos)
            f = self._files[i]
            end = self._starts[i + 1] if i + 1 < len(self._starts) else self._limit
            f.seek(self._pos - self._starts[i])
            data = f.read(min(len(b), min(end, self._limit) - self._pos))
        b[: len(data)] = data
        self._pos += len(data)
        return len(data)

    def close(self) -> None:
        for f in self._files:
            f.close()
        super().close()


def _read_at(f: io.RawIOBase, pos: int, n: int) -> bytes:
    f.seek(pos)
    out = b""
    while len(out) < n and (chunk := f.read(n - len(out))):
        out += chunk
    return out


def _join(parts: list[Path]) -> io.BufferedReader:
    """Vue d'une archive Info-ZIP découpée comme un zip ordinaire."""
    sizes = [p.stat().st_size for p in parts]
    starts = [sum(sizes[:i]) for i in range(len(parts))]
    total = sum(sizes)
    raw = _Concat(parts, total, b"")
    tail = _read_at(raw, max(0, total - (_MAX16 + _ECD.size)), _MAX16 + _ECD.size)
    at = tail.rfind(b"PK\x05\x06")
    if at < 0:
        raise UnsafeArchiveError(f"{parts[-1].name} : fin de répertoire central introuvable")
    ecd_pos = total - len(tail) + at
    _, disk, cd_disk, _, n_entries, cd_size, cd_offset, _ = _ECD.unpack_from(tail, at)
    disks = disk + 1
    loc = _read_at(raw, ecd_pos - _Z64_LOC.size, _Z64_LOC.size)
    if loc[:4] == b"PK\x06\x07":
        _, z64_disk, z64_offset, disks = _Z64_LOC.unpack(loc)
        rec = _read_at(raw, starts[z64_disk] + z64_offset, _Z64_ECD.size)
        if rec[:4] != b"PK\x06\x06":
            raise UnsafeArchiveError(f"{parts[-1].name} : enregistrement zip64 invalide")
        *_, cd_disk, _, n_entries, cd_size, cd_offset = _Z64_ECD.unpack(rec)
    if disks != len(parts):
        raise UnsafeArchiveError(f"{parts[-1].name} : {disks} parties annoncées, {len(parts)} présentes")
    cd_start = starts[cd_disk] + cd_offset
    cd = _read_at(raw, cd_start, cd_size)
    raw.close()

    out = bytearray()
    pos = 0
    for _ in range(n_entries):
        if cd[pos : pos + 4] != b"PK\x01\x02":
            raise UnsafeArchiveError(f"{parts[-1].name} : répertoire central corrompu")
        fields = list(_CD.unpack_from(cd, pos))
        name_len, extra_len, comment_len = fields[10], fields[11], fields[12]
        csize, usize, disk_start, offset = fields[8], fields[9], fields[13], fields[16]
        head = pos + _CD.size
        name = cd[head : head + name_len]
        extra = cd[head + name_len : head + name_len + extra_len]
        comment = cd[head + name_len + extra_len : head + name_len + extra_len + comment_len]
        pos = head + name_len + extra_len + comment_len

        kept, i = b"", 0
        big_usize = big_csize = None
        while i + 4 <= len(extra):
            tag, size = struct.unpack_from("<HH", extra, i)
            body = extra[i + 4 : i + 4 + size]
            if tag == 0x0001:
                vals, j = [], 0
                for present in (usize == _MAX32, csize == _MAX32, offset == _MAX32):
                    vals.append(struct.unpack_from("<Q", body, j)[0] if present else None)
                    j += 8 if present else 0
                big_usize, big_csize, big_offset = vals
                if big_offset is not None:
                    offset = big_offset
                if disk_start == _MAX16:
                    disk_start = struct.unpack_from("<L", body, j)[0]
            else:
                kept += extra[i : i + 4 + size]
            i += 4 + size
        if (usize == _MAX32 and big_usize is None) or (csize == _MAX32 and big_csize is None):
            raise UnsafeArchiveError(f"{parts[-1].name} : champ zip64 manquant ({name!r})")
        if disk_start >= len(parts):
            raise UnsafeArchiveError(f"{parts[-1].name} : membre sur une partie inexistante")
        absolute = starts[disk_start] + offset
        if absolute >= cd_start:
            raise UnsafeArchiveError(f"{parts[-1].name} : position de membre hors des données")
        z64 = b"".join(
            struct.pack("<Q", v)
            for v, needed in ((big_usize, usize == _MAX32), (big_csize, csize == _MAX32), (absolute, absolute >= _MAX32))
            if needed
        )
        new_extra = kept + (struct.pack("<HH", 0x0001, len(z64)) + z64 if z64 else b"")
        fields[11] = len(new_extra)
        fields[13] = 0
        fields[16] = min(absolute, _MAX32)
        out += _CD.pack(*fields) + name + new_extra + comment

    z64_pos = cd_start + len(out)
    out += _Z64_ECD.pack(b"PK\x06\x06", 44, 45, 45, 0, 0, n_entries, n_entries, len(out), cd_start)
    out += _Z64_LOC.pack(b"PK\x06\x07", 0, z64_pos, 1)
    out += _ECD.pack(
        b"PK\x05\x06", 0, 0, min(n_entries, _MAX16), min(n_entries, _MAX16),
        min(z64_pos - cd_start, _MAX32), min(cd_start, _MAX32), 0,
    )
    return io.BufferedReader(_Concat(parts, cd_start, bytes(out)), COPY_CHUNK)


def open_zip(parts: list[Path]) -> zipfile.ZipFile:
    """Zip d'une ou plusieurs parties (`X.z01 … X.zip`)."""
    if len(parts) == 1:
        return zipfile.ZipFile(parts[0])
    return zipfile.ZipFile(_join(parts))


# --- Extraction ------------------------------------------------------------------------------


def _check_counts(total: int, members: int, max_bytes: int, max_members: int, name: str) -> None:
    if total > max_bytes:
        raise UnsafeArchiveError(f"{name} : taille décompressée au-delà du plafond ({max_bytes} octets)")
    if members > max_members:
        raise UnsafeArchiveError(f"{name} : plus de {max_members} membres")


def _extract_tar(path: Path, dest: Path, max_bytes: int, max_members: int) -> None:
    total = members = 0
    with tarfile.open(path, "r|*") as tar:
        for m in tar:
            safe_parts(m.name)
            if m.issym() or m.islnk():
                raise UnsafeArchiveError(f"{path.name} : lien refusé ({m.name} → {m.linkname})")
            if not (m.isfile() or m.isdir()):
                raise UnsafeArchiveError(f"{path.name} : fichier spécial refusé ({m.name})")
            total += m.size
            members += 1
            _check_counts(total, members, max_bytes, max_members, path.name)
            try:
                tar.extract(m, dest, filter="data")
            except tarfile.FilterError as e:
                raise UnsafeArchiveError(f"{path.name} : {e}") from e


def _extract_zip(parts: list[Path], dest: Path, max_bytes: int, max_members: int) -> None:
    name = parts[-1].name
    try:
        with open_zip(parts) as z:
            infos = z.infolist()
            seen: set[tuple[str, ...]] = set()
            total = 0
            for info in infos:
                p = safe_parts(info.filename)
                mode = info.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise UnsafeArchiveError(f"{name} : lien refusé ({info.filename})")
                if stat.S_IFMT(mode) not in (0, stat.S_IFREG, stat.S_IFDIR):  # 0 : type non renseigné
                    raise UnsafeArchiveError(f"{name} : fichier spécial refusé ({info.filename})")
                if p in seen:
                    raise UnsafeArchiveError(f"{name} : membre en double ({info.filename})")
                seen.add(p)
                total += info.file_size
            _check_counts(total, len(infos), max_bytes, max_members, name)
            if total > shutil.disk_usage(dest).free:
                raise UnsafeArchiveError(f"{name} : {total} octets à extraire, espace disque insuffisant")
            for info in infos:
                p = safe_parts(info.filename)
                if not p:
                    continue
                target = dest.joinpath(*p)
                if info.is_dir():
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                written = 0
                with z.open(info) as src, open(target, "xb") as out:
                    while chunk := src.read(COPY_CHUNK):
                        written += len(chunk)
                        if written > info.file_size:
                            raise UnsafeArchiveError(f"{name} : {info.filename} dépasse sa taille annoncée")
                        out.write(chunk)
                if written != info.file_size:
                    raise UnsafeArchiveError(f"{name} : {info.filename} : {written} octets au lieu de {info.file_size}")
    except (zipfile.BadZipFile, zipfile.LargeZipFile, NotImplementedError, EOFError) as e:
        raise UnsafeArchiveError(f"{name} : archive invalide ({e})") from e


def _merge(src: Path, dst: Path) -> None:
    """Déplace `src` en `dst` ; fusionne les dossiers, remplace les fichiers."""
    if dst.is_dir() and not dst.is_symlink() and src.is_dir():
        for child in sorted(src.iterdir()):
            _merge(child, dst / child.name)
        src.rmdir()
        return
    if dst.is_symlink() or dst.is_file():
        dst.unlink()
    elif dst.exists():
        shutil.rmtree(dst)
    os.replace(src, dst)


def extract_archive(
    parts: list[Path],
    dest: Path,
    reserved: set[str],
    *,
    max_bytes: int = DEFAULT_MAX_BYTES,
    max_members: int = DEFAULT_MAX_MEMBERS,
) -> None:
    """Extrait une archive (tar, ou zip en une ou plusieurs parties) dans
    `dest`, via un dossier temporaire ; `reserved` : noms de tête interdits
    (les fichiers téléchargés)."""
    dest = Path(dest)
    staging = dest / f".extract-{parts[-1].name}"
    shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir()
    try:
        if parts[-1].name.endswith(".zip"):
            _extract_zip(parts, staging, max_bytes, max_members)
        else:
            _extract_tar(parts[0], staging, max_bytes, max_members)
        tops = sorted(staging.iterdir())
        if bad := [t.name for t in tops if t.name in reserved or t.name.startswith(".")]:
            raise UnsafeArchiveError(f"{parts[-1].name} : entrée(s) de tête réservée(s) {bad}")
        for top in tops:
            _merge(top, dest / top.name)
    finally:
        shutil.rmtree(staging, ignore_errors=True)


def extract(
    ds: Dataset,
    root: Path,
    *,
    max_bytes: int = DEFAULT_MAX_BYTES,
    max_members: int = DEFAULT_MAX_MEMBERS,
) -> Path:
    """Extrait les archives vérifiées de `ds` dans `<root>/raw/<id>/` ; rend ce dossier.

    Chaque archive (ou groupe de parties) est revérifiée (SHA-256 épinglé) puis
    extraite une fois ; un marqueur `.extracted/<archive>.json` évite de la
    réextraire."""
    raw = Path(root) / "raw" / ds.id
    if ds.manual:
        names = sorted(n for n in ds.sha256 if (raw / n).is_file())
        if not names:
            raise FileNotFoundError(f"{ds.id} : aucune archive vérifiée sous {raw} (`fetch {ds.id} --manual <archive>`)")
    else:
        names = [file_name(u) for u in ds.urls]
    groups = archive_groups(names)
    reserved = set(names) | {MARKERS}
    for group in groups:
        for n in group:
            if not (raw / n).is_file():
                raise FileNotFoundError(f"{raw / n} absent : `python -m ifa_ww fetch {ds.id}` d'abord")
        expected = {n: ds.sha256.get(n) for n in group}
        marker = raw / MARKERS / f"{group[-1]}.json"
        if marker.is_file() and json.loads(marker.read_text(encoding="utf-8")) == expected:
            continue
        for n, sha in expected.items():
            if sha is None:
                raise ChecksumError(f"{ds.id}/{n} : aucun SHA-256 épinglé")
            if (actual := sha256_file(raw / n)) != sha:
                raise ChecksumError(f"{ds.id}/{n} : SHA-256 {actual} au lieu de {sha}")
        extract_archive([raw / n for n in group], raw, reserved, max_bytes=max_bytes, max_members=max_members)
        marker.parent.mkdir(exist_ok=True)
        marker.write_text(json.dumps(expected, sort_keys=True) + "\n", encoding="utf-8")
    return raw
