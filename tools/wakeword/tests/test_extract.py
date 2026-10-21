"""Extraction sûre des archives téléchargées (tar, zip, zip en plusieurs parties).

Archives malveillantes fabriquées dans le test : rien ne doit être écrit hors
du dossier du jeu, ni laissé à moitié extrait.
"""

from __future__ import annotations

import hashlib
import io
import json
import shutil
import stat
import subprocess
import tarfile
import zipfile
from pathlib import Path

import pytest

from ifa_ww import extract as ex
from ifa_ww.extract import UnsafeArchiveError
from ifa_ww.fetch import ChecksumError
from ifa_ww.manifest import Dataset


def _sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _ds(raw: Path, ds_id: str = "demo", manual: bool = False) -> Dataset:
    names = sorted(p.name for p in raw.iterdir() if p.is_file())
    return Dataset(
        id=ds_id,
        urls=["https://example.org/manual"] if manual else [f"https://example.org/{n}?download=1" for n in names],
        sha256={n: _sha(raw / n) for n in names},
        license="CC0-1.0",
        commercial_ok=True,
        use="train",
        attribution="test",
        manual=manual,
        clip_filter=None,
    )


def _tar(path: Path, members: list[tuple[tarfile.TarInfo, bytes | None]], mode: str = "w:gz") -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, mode) as tar:
        for info, data in members:
            if data is not None:
                info.size = len(data)
            tar.addfile(info, io.BytesIO(data) if data is not None else None)
    return path


def _file(name: str, data: bytes = b"donnees") -> tuple[tarfile.TarInfo, bytes]:
    info = tarfile.TarInfo(name)
    info.mode = 0o644
    return info, data


def _special(name: str, kind: bytes, linkname: str = "") -> tuple[tarfile.TarInfo, None]:
    info = tarfile.TarInfo(name)
    info.type = kind
    info.linkname = linkname
    return info, None


def _zip(path: Path, members: list[tuple[str | zipfile.ZipInfo, bytes]]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in members:
            z.writestr(name, data)
    return path


def _tree(root: Path) -> set[str]:
    return {p.relative_to(root).as_posix() for p in root.rglob("*")}


@pytest.fixture
def root(tmp_path: Path) -> Path:
    (tmp_path / "raw" / "demo").mkdir(parents=True)
    return tmp_path


# --- tar ----------------------------------------------------------------------------------


def test_tar_extracts_regular_files(root):
    raw = root / "raw" / "demo"
    _tar(raw / "demo.tar.gz", [_file("corpus/a/1.txt", b"un"), _file("corpus/b.txt", b"deux")])
    out = ex.extract(_ds(raw), root)
    assert out == raw
    assert (raw / "corpus" / "a" / "1.txt").read_bytes() == b"un"
    assert (raw / "corpus" / "b.txt").read_bytes() == b"deux"
    assert not [p for p in raw.iterdir() if p.name.startswith(".extract-")]


@pytest.mark.parametrize(
    "member",
    [
        _file("../evil.txt"),
        _file("corpus/../../evil.txt"),
        _file("/tmp/ifa-ww-evil.txt"),
        _special("corpus/lien", tarfile.SYMTYPE, "../../evil.txt"),
        _special("corpus/lien", tarfile.SYMTYPE, "a.txt"),  # même interne : aucun lien admis
        _special("corpus/dur", tarfile.LNKTYPE, "corpus/a.txt"),
        _special("corpus/fifo", tarfile.FIFOTYPE),
        _special("corpus/dev", tarfile.CHRTYPE),
    ],
    ids=["dotdot", "nested-dotdot", "absolute", "symlink-out", "symlink-in", "hardlink", "fifo", "chardev"],
)
def test_tar_rejects_malicious_member(root, member):
    raw = root / "raw" / "demo"
    _tar(raw / "bad.tar.gz", [_file("corpus/a.txt"), member])
    before = _tree(root)
    with pytest.raises(UnsafeArchiveError):
        ex.extract(_ds(raw), root)
    assert _tree(root) == before  # rien d'extrait, staging nettoyé, aucun marqueur
    assert not Path("/tmp/ifa-ww-evil.txt").exists()


def test_tar_size_cap(root):
    raw = root / "raw" / "demo"
    _tar(raw / "big.tar", [_file("corpus/a.bin", b"x" * 5000), _file("corpus/b.bin", b"y" * 5000)], mode="w")
    with pytest.raises(UnsafeArchiveError, match="taille"):
        ex.extract(_ds(raw), root, max_bytes=8000)
    assert not (raw / "corpus").exists()


def test_tar_member_cap(root):
    raw = root / "raw" / "demo"
    _tar(raw / "many.tar.gz", [_file(f"corpus/{i}.txt") for i in range(5)])
    with pytest.raises(UnsafeArchiveError, match="membres"):
        ex.extract(_ds(raw), root, max_members=3)


# --- zip -----------------------------------------------------------------------------------


def test_zip_extracts(root):
    raw = root / "raw" / "demo"
    _zip(raw / "demo.zip", [("FSD/1.wav", b"a" * 1000), ("FSD/sub/2.wav", b"b"), ("FSD/vide/", b"")])
    ex.extract(_ds(raw), root)
    assert (raw / "FSD" / "1.wav").read_bytes() == b"a" * 1000
    assert (raw / "FSD" / "sub" / "2.wav").read_bytes() == b"b"
    assert (raw / "FSD" / "vide").is_dir()


def _symlink_info(name: str) -> zipfile.ZipInfo:
    info = zipfile.ZipInfo(name)
    info.external_attr = (stat.S_IFLNK | 0o777) << 16
    return info


@pytest.mark.parametrize(
    "name",
    ["../evil.txt", "a/../../evil.txt", "/abs/evil.txt", "a\\..\\..\\evil.txt", "C:/evil.txt"],
    ids=["dotdot", "nested", "absolute", "backslash", "drive"],
)
def test_zip_rejects_bad_names(root, name):
    raw = root / "raw" / "demo"
    _zip(raw / "bad.zip", [("ok/a.txt", b"a"), (name, b"evil")])
    before = _tree(root)
    with pytest.raises(UnsafeArchiveError):
        ex.extract(_ds(raw), root)
    assert _tree(root) == before


@pytest.mark.parametrize("name", ["", "a/\0b", "/x", "..", "a/..", "a\\b", "c:x"])
def test_safe_parts_rejects(name):
    with pytest.raises(UnsafeArchiveError):
        ex.safe_parts(name)


def test_safe_parts_normalizes():
    assert ex.safe_parts("./a//b/./c.wav") == ("a", "b", "c.wav")
    assert ex.safe_parts("dir/") == ("dir",)


def test_zip_rejects_symlink(root):
    raw = root / "raw" / "demo"
    _zip(raw / "bad.zip", [("ok/a.txt", b"a"), (_symlink_info("ok/lien"), b"../../evil.txt")])
    with pytest.raises(UnsafeArchiveError, match="lien"):
        ex.extract(_ds(raw), root)
    assert not (raw / "ok").exists()


def test_zip_rejects_duplicate_names(root):
    raw = root / "raw" / "demo"
    path = raw / "dup.zip"
    import warnings

    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        _zip(path, [("ok/a.txt", b"a"), ("ok/a.txt", b"b")])
    with pytest.raises(UnsafeArchiveError, match="double"):
        ex.extract(_ds(raw), root)


def test_zip_size_cap(root):
    raw = root / "raw" / "demo"
    _zip(raw / "bomb.zip", [("ok/zeros.bin", b"\0" * 200_000)])  # quelques centaines d'octets compressés
    with pytest.raises(UnsafeArchiveError, match="taille"):
        ex.extract(_ds(raw), root, max_bytes=100_000)
    assert not (raw / "ok").exists()


def test_zip_lying_size_refused(root):
    raw = root / "raw" / "demo"
    path = _zip(raw / "liar.zip", [("ok/data.bin", b"z" * 4096)])
    blob = bytearray(path.read_bytes())
    # Taille décompressée annoncée dans le répertoire central : 16 au lieu de 4096.
    cd = blob.rfind(b"PK\x01\x02")
    blob[cd + 24 : cd + 28] = (16).to_bytes(4, "little")
    path.write_bytes(bytes(blob))
    with pytest.raises(UnsafeArchiveError):
        ex.extract(_ds(raw), root)
    assert not (raw / "ok").exists()


# --- zip en plusieurs parties (FSD50K) ------------------------------------------------------


needs_zip = pytest.mark.skipif(shutil.which("zip") is None, reason="Info-ZIP `zip` absent")


def _split_zip(src: Path, out: Path, *flags: str) -> list[Path]:
    """Archive découpée par Info-ZIP (`zip -s`), comme celles de FSD50K."""
    subprocess.run(["zip", "-q", "-r", "-s", "64k", *flags, str(out), src.name], cwd=src.parent, check=True,
                   stdin=subprocess.DEVNULL)
    return sorted(out.parent.glob(out.stem + ".z*"))


def _payload(dir_: Path) -> dict[str, bytes]:
    import random

    rnd = random.Random(3)
    files = {f"FSD50K.dev_audio/{i}.wav": rnd.randbytes(50_000 + 7_000 * i) for i in range(4)}
    files["FSD50K.dev_audio/petit.txt"] = b"petit"
    for name, data in files.items():
        (dir_ / name).parent.mkdir(parents=True, exist_ok=True)
        (dir_ / name).write_bytes(data)
    return files


@needs_zip
@pytest.mark.parametrize("flags", [(), ("-fz",)], ids=["zip", "zip64"])
def test_spanned_zip_is_joined(root, tmp_path, flags):
    src = tmp_path / "src"
    files = _payload(src)
    raw = root / "raw" / "demo"
    parts = _split_zip(src / "FSD50K.dev_audio", raw / "FSD50K.dev_audio.zip", *flags)
    assert len(parts) >= 3 and parts[-1].suffix == ".zip"
    ex.extract(_ds(raw), root)
    for name, data in files.items():
        assert (raw / name).read_bytes() == data


@needs_zip
def test_spanned_zip_missing_part(root, tmp_path):
    src = tmp_path / "src"
    _payload(src)
    raw = root / "raw" / "demo"
    parts = _split_zip(src / "FSD50K.dev_audio", raw / "FSD50K.dev_audio.zip")
    ds = _ds(raw)
    parts[1].unlink()
    with pytest.raises(FileNotFoundError, match="z02"):
        ex.extract(ds, root)


@needs_zip
def test_spanned_zip_member_checks_still_apply(root, tmp_path):
    src = tmp_path / "src"
    _payload(src)
    raw = root / "raw" / "demo"
    _split_zip(src / "FSD50K.dev_audio", raw / "FSD50K.dev_audio.zip")
    with pytest.raises(UnsafeArchiveError, match="taille"):
        ex.extract(_ds(raw), root, max_bytes=10_000)
    assert not (raw / "FSD50K.dev_audio").exists()


def test_archive_groups():
    names = ["X.zip", "X.z02", "X.z01", "Y.zip", "a.tar.gz", "b.tgz", "c.tar", "model.onnx", "MODEL_CARD"]
    assert ex.archive_groups(names) == [["X.z01", "X.z02", "X.zip"], ["Y.zip"], ["a.tar.gz"], ["b.tgz"], ["c.tar"]]


# --- extract(ds) : vérification, reprise, noms réservés ----------------------------------------


def test_extract_verifies_sha256(root):
    raw = root / "raw" / "demo"
    path = _tar(raw / "demo.tar.gz", [_file("corpus/a.txt")])
    ds = _ds(raw)
    path.write_bytes(path.read_bytes() + b"corrompu")
    with pytest.raises(ChecksumError):
        ex.extract(ds, root)
    assert not (raw / "corpus").exists()


def test_extract_requires_fetched_files(root):
    raw = root / "raw" / "demo"
    _tar(raw / "demo.tar.gz", [_file("corpus/a.txt")])
    ds = _ds(raw)
    (raw / "demo.tar.gz").unlink()
    with pytest.raises(FileNotFoundError, match="fetch demo"):
        ex.extract(ds, root)


def test_extract_skips_done_archive_and_merges(root):
    raw = root / "raw" / "demo"
    _tar(raw / "one.tar.gz", [_file("corpus/a.txt", b"a")])
    _tar(raw / "two.tar.gz", [_file("corpus/b.txt", b"b")])  # même dossier de tête : fusion
    ds = _ds(raw)
    ex.extract(ds, root)
    assert (raw / "corpus" / "a.txt").exists() and (raw / "corpus" / "b.txt").exists()
    (raw / "corpus" / "a.txt").write_bytes(b"modifie")
    ex.extract(ds, root)  # déjà extrait : rien n'est réécrit
    assert (raw / "corpus" / "a.txt").read_bytes() == b"modifie"


def test_extract_refuses_entry_shadowing_download(root):
    raw = root / "raw" / "demo"
    _tar(raw / "demo.tar.gz", [_file("demo.tar.gz", b"remplace l'archive")])
    with pytest.raises(UnsafeArchiveError, match="demo.tar.gz"):
        ex.extract(_ds(raw), root)
    assert tarfile.is_tarfile(raw / "demo.tar.gz")


def test_extract_manual_dataset(root):
    raw = root / "raw" / "demo"
    _tar(raw / "cv-corpus-fr.tar.gz", [_file("cv-corpus/fr/train.tsv", b"client_id\tpath\n")])
    ex.extract(_ds(raw, manual=True), root)
    assert (raw / "cv-corpus" / "fr" / "train.tsv").exists()


def test_extract_cli(root, tmp_path):
    from ifa_ww.cli import main

    raw = root / "raw" / "demo"
    _tar(raw / "demo.tar.gz", [_file("corpus/a.txt")])
    ds = _ds(raw)
    manifest = tmp_path / "datasets.json"
    manifest.write_text(
        json.dumps({"version": 1, "datasets": [{
            "id": ds.id, "urls": ds.urls, "sha256": ds.sha256, "license": ds.license, "commercial_ok": True,
            "use": "train", "attribution": "test", "manual": False, "clip_filter": None,
        }]}),
        encoding="utf-8",
    )
    assert main(["--manifest", str(manifest), "extract", "demo", "--data", str(root)]) == 0
    assert (raw / "corpus" / "a.txt").exists()
