"""Manifeste de licences, téléchargement vérifié, filtres par clip.

Aucun test ne télécharge de vrai jeu de données : les téléchargements passent
par un serveur `http.server` local qui sert un dossier de `tmp_path`.
"""

from __future__ import annotations

import functools
import hashlib
import http.server
import json
import threading
from pathlib import Path

import pytest

from ifa_ww.fetch import ChecksumError, InsecureURLError, fetch, pin, sha256_file
from ifa_ww.filters import allowed_clips
from ifa_ww.manifest import (
    Dataset,
    LicenseError,
    ManifestError,
    check_training_sources,
    load_manifest,
)

REPO_MANIFEST = Path(__file__).resolve().parent.parent / "datasets.json"
PAYLOAD = b"donnees de test\n" * 1000


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _entry(**over) -> dict:
    base = {
        "id": "jeu_test",
        "urls": ["https://example.org/a/jeu.tar.gz"],
        "sha256": {"jeu.tar.gz": "0" * 64},
        "md5": {},
        "license": "CC0-1.0",
        "commercial_ok": True,
        "use": "train",
        "attribution": "Jeu de test, licence vérifiée le 2026-10-20.",
        "manual": False,
        "clip_filter": None,
    }
    base.update(over)
    return base


def _write_manifest(path: Path, *entries: dict) -> Path:
    path.write_text(json.dumps({"version": 1, "datasets": list(entries)}), encoding="utf-8")
    return path


def _ds(**over) -> Dataset:
    e = _entry(**over)
    return Dataset(
        id=e["id"],
        urls=e["urls"],
        sha256=e["sha256"],
        license=e["license"],
        commercial_ok=e["commercial_ok"],
        use=e["use"],
        attribution=e["attribution"],
        manual=e["manual"],
        clip_filter=e["clip_filter"],
        md5=e["md5"],
    )


@pytest.fixture
def http_root(tmp_path):
    """Serveur HTTP local servant `tmp_path/www` ; rend (dossier, url de base)."""
    www = tmp_path / "www"
    www.mkdir()

    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    handler = functools.partial(Quiet, directory=str(www))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield www, f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()


# --- Manifeste et licences -------------------------------------------------


def test_manifest_loads_all_fields(tmp_path):
    entry = _entry(
        id="fsd_like",
        urls=["https://example.org/x/a.zip", "https://example.org/x/b.zip?download=1"],
        sha256={"a.zip": "a" * 64, "b.zip": "b" * 64},
        md5={"a.zip": "c" * 32},
        license="CC0-1.0 OR CC-BY-3.0 (par clip)",
        use="eval",
        manual=False,
        clip_filter="fsd50k",
    )
    [ds] = load_manifest(_write_manifest(tmp_path / "m.json", entry))
    assert ds == Dataset(
        id="fsd_like",
        urls=["https://example.org/x/a.zip", "https://example.org/x/b.zip?download=1"],
        sha256={"a.zip": "a" * 64, "b.zip": "b" * 64},
        license="CC0-1.0 OR CC-BY-3.0 (par clip)",
        commercial_ok=True,
        use="eval",
        attribution="Jeu de test, licence vérifiée le 2026-10-20.",
        manual=False,
        clip_filter="fsd50k",
        md5={"a.zip": "c" * 32},
    )


@pytest.mark.parametrize(
    "bad",
    [
        {"use": "test"},
        {"commercial_ok": "yes"},
        {"clip_filter": "inconnu"},
        {"sha256": {"jeu.tar.gz": "pas-un-sha"}},
        {"sha256": {"autre.tar.gz": "0" * 64}},
        {"champ_en_trop": 1},
    ],
)
def test_manifest_rejects_malformed_entry(tmp_path, bad):
    with pytest.raises(ManifestError):
        load_manifest(_write_manifest(tmp_path / "m.json", _entry(**bad)))


def test_manifest_rejects_duplicate_ids(tmp_path):
    with pytest.raises(ManifestError, match="jeu_test"):
        load_manifest(_write_manifest(tmp_path / "m.json", _entry(), _entry()))


def test_nc_source_rejected_for_training():
    nc = _ds(id="jeu_nc", license="CC-BY-NC-4.0", commercial_ok=False, use="train")
    with pytest.raises(LicenseError, match="jeu_nc"):
        check_training_sources([_ds(id="propre"), nc])


def test_nc_source_allowed_for_eval():
    nc = _ds(id="jeu_nc", license="CC-BY-NC-4.0", commercial_ok=False, use="eval")
    check_training_sources([_ds(id="propre"), nc])


def test_repo_manifest_is_clean():
    datasets = load_manifest(REPO_MANIFEST)
    check_training_sources(datasets)
    ids = {d.id for d in datasets}
    assert ids == {
        "common_voice_fr",
        "mls_fr",
        "librispeech_360",
        "fsd50k",
        "musan",
        "openslr26_sim_rir",
        "voxpopuli_fr",
        "librispeech_test_clean",
        # Poids des voix de synthèse (voices.json).
        "piper_fr_fr_gilles_low",
        "piper_fr_fr_mls_medium",
        "piper_fr_fr_mls_1840_low",
        "piper_fr_fr_upmc_medium",
        "kokoro_v1",
        "chatterbox_mtl",
        # Modèles mel + embedding d'openWakeWord v0.5.1 (caractéristiques).
        "openwakeword_features",
    }


# --- Filtres par clip ------------------------------------------------------


def test_nc_clip_rejected_from_training(tmp_path):
    ds = _ds(id="fsd50k", clip_filter="fsd50k")
    meta = tmp_path / "raw" / "fsd50k" / "FSD50K.metadata"
    meta.mkdir(parents=True)
    clips = {
        "1001": {"license": "http://creativecommons.org/publicdomain/zero/1.0/"},
        "1002": {"license": "http://creativecommons.org/licenses/by/3.0/"},
        "1003": {"license": "http://creativecommons.org/licenses/by-nc/3.0/"},
    }
    (meta / "dev_clips_info_FSD50K.json").write_text(json.dumps(clips), encoding="utf-8")
    assert allowed_clips(ds, tmp_path) == {
        "FSD50K.dev_audio/1001.wav",
        "FSD50K.dev_audio/1002.wav",
    }


def test_fsd50k_sampling_plus_rejected(tmp_path):
    ds = _ds(id="fsd50k", clip_filter="fsd50k")
    meta = tmp_path / "raw" / "fsd50k" / "FSD50K.metadata"
    meta.mkdir(parents=True)
    clips = {"2001": {"license": "http://creativecommons.org/licenses/sampling+/1.0/"}}
    (meta / "eval_clips_info_FSD50K.json").write_text(json.dumps(clips), encoding="utf-8")
    assert allowed_clips(ds, tmp_path) == set()


def test_fsd50k_without_metadata_fails_closed(tmp_path):
    ds = _ds(id="fsd50k", clip_filter="fsd50k")
    (tmp_path / "raw" / "fsd50k").mkdir(parents=True)
    with pytest.raises(LicenseError, match="fsd50k"):
        allowed_clips(ds, tmp_path)


def _touch(path: Path, text: str = "") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _fake_musan(root: Path) -> Path:
    base = root / "raw" / "musan" / "musan"
    # Licence globale de dossier (domaine public).
    _touch(base / "noise/free-sound/LICENSE", "All selected recordings were marked as in the Public Domain\n")
    _touch(base / "noise/free-sound/noise-free-sound-0000.wav")
    # Licence par fichier, dont une entrée non commerciale et un fichier non listé.
    _touch(
        base / "noise/sound-bible/LICENSE",
        "noise-sound-bible-0001\nTitle: Pluie\nLicense: Attribution 3.0 \nhttp://example.org/1\n"
        "========================================================================\n"
        "noise-sound-bible-0002\nTitle: Vent\nLicense: Public Domain\nRecorded by X\nLicense: Public Domain \n"
        "========================================================================\n"
        "noise-sound-bible-0003\nTitle: Porte\nLicense: Attribution Noncommercial 3.0\n",
    )
    for i in range(1, 5):
        _touch(base / f"noise/sound-bible/noise-sound-bible-000{i}.wav")
    _touch(base / "speech/librivox/LICENSE", "All LibriVox recordings are\nin the Public Domain.\n")
    _touch(base / "speech/librivox/speech-librivox-0000.wav")
    # Dossier sans LICENSE : exclu.
    _touch(base / "speech/inconnu/speech-inconnu-0000.wav")
    # Musique : toujours exclue, même sous licence permissive.
    _touch(base / "music/fma/LICENSE", "music-fma-0000\nCC BY 4.0\n")
    _touch(base / "music/fma/music-fma-0000.wav")
    return base


def test_musan_music_excluded(tmp_path):
    _fake_musan(tmp_path)
    ds = _ds(id="musan", clip_filter="musan")
    assert allowed_clips(ds, tmp_path) == {
        "musan/noise/free-sound/noise-free-sound-0000.wav",
        "musan/noise/sound-bible/noise-sound-bible-0001.wav",
        "musan/noise/sound-bible/noise-sound-bible-0002.wav",
        "musan/speech/librivox/speech-librivox-0000.wav",
    }


def test_dataset_without_filter_has_no_clip_list(tmp_path):
    with pytest.raises(ValueError):
        allowed_clips(_ds(clip_filter=None), tmp_path)


# --- Téléchargement vérifié ------------------------------------------------


def test_fetch_downloads_and_verifies(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    ds = _ds(urls=[f"{base}/jeu.tar.gz"], sha256={"jeu.tar.gz": _sha(PAYLOAD)})
    out = fetch(ds, tmp_path / "data")
    assert out == tmp_path / "data" / "raw" / "jeu_test"
    assert (out / "jeu.tar.gz").read_bytes() == PAYLOAD
    assert sorted(p.name for p in out.iterdir()) == ["jeu.tar.gz"]


def test_fetch_rejects_bad_checksum(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    ds = _ds(urls=[f"{base}/jeu.tar.gz"], sha256={"jeu.tar.gz": "f" * 64})
    with pytest.raises(ChecksumError, match="jeu.tar.gz"):
        fetch(ds, tmp_path / "data")
    raw = tmp_path / "data" / "raw" / "jeu_test"
    assert not (raw / "jeu.tar.gz").exists()
    assert list(raw.iterdir()) == []  # pas de fichier partiel non plus


def test_fetch_skips_verified_file(tmp_path):
    raw = tmp_path / "data" / "raw" / "jeu_test"
    raw.mkdir(parents=True)
    (raw / "jeu.tar.gz").write_bytes(PAYLOAD)
    # Port 9 (discard) en local : toute tentative réseau échouerait.
    ds = _ds(urls=["http://127.0.0.1:9/jeu.tar.gz"], sha256={"jeu.tar.gz": _sha(PAYLOAD)})
    assert fetch(ds, tmp_path / "data") == raw
    assert (raw / "jeu.tar.gz").read_bytes() == PAYLOAD


def test_fetch_replaces_corrupted_file(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    raw = tmp_path / "data" / "raw" / "jeu_test"
    raw.mkdir(parents=True)
    (raw / "jeu.tar.gz").write_bytes(b"corrompu")
    ds = _ds(urls=[f"{base}/jeu.tar.gz"], sha256={"jeu.tar.gz": _sha(PAYLOAD)})
    fetch(ds, tmp_path / "data")
    assert (raw / "jeu.tar.gz").read_bytes() == PAYLOAD


def test_fetch_refuses_unpinned_file(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    ds = _ds(urls=[f"{base}/jeu.tar.gz"], sha256={})
    with pytest.raises(ChecksumError, match="--pin"):
        fetch(ds, tmp_path / "data")
    assert not (tmp_path / "data" / "raw" / "jeu_test" / "jeu.tar.gz").exists()


def test_fetch_manual_requires_file(tmp_path):
    ds = _ds(manual=True, urls=["https://example.org/page"], sha256={"cv.tar.gz": _sha(PAYLOAD)})
    with pytest.raises(ValueError, match="--manual"):
        fetch(ds, tmp_path / "data")


def test_fetch_manual_verifies_file(tmp_path):
    good = tmp_path / "cv.tar.gz"
    good.write_bytes(PAYLOAD)
    ds = _ds(manual=True, urls=["https://example.org/page"], sha256={"cv.tar.gz": _sha(PAYLOAD)})
    out = fetch(ds, tmp_path / "data", manual_file=good)
    assert (out / "cv.tar.gz").read_bytes() == PAYLOAD

    bad = tmp_path / "autre.tar.gz"
    bad.write_bytes(b"autre contenu")
    with pytest.raises(ChecksumError):
        fetch(ds, tmp_path / "data2", manual_file=bad)
    assert list((tmp_path / "data2" / "raw" / "jeu_test").iterdir()) == []


# --- Épinglage au premier téléchargement -----------------------------------


def test_pin_records_sha256_in_manifest(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    manifest = _write_manifest(
        tmp_path / "m.json",
        _entry(urls=[f"{base}/jeu.tar.gz"], sha256={}, md5={"jeu.tar.gz": hashlib.md5(PAYLOAD).hexdigest()}),
    )
    [ds] = load_manifest(manifest)
    pinned = pin(ds, tmp_path / "data", manifest)
    assert pinned == {"jeu.tar.gz": _sha(PAYLOAD)}
    [reloaded] = load_manifest(manifest)
    assert reloaded.sha256 == {"jeu.tar.gz": _sha(PAYLOAD)}
    assert sha256_file(tmp_path / "data" / "raw" / "jeu_test" / "jeu.tar.gz") == _sha(PAYLOAD)


def test_pin_rejects_official_md5_mismatch(tmp_path, http_root):
    www, base = http_root
    (www / "jeu.tar.gz").write_bytes(PAYLOAD)
    manifest = _write_manifest(
        tmp_path / "m.json",
        _entry(urls=[f"{base}/jeu.tar.gz"], sha256={}, md5={"jeu.tar.gz": "0" * 32}),
    )
    [ds] = load_manifest(manifest)
    with pytest.raises(ChecksumError, match="md5"):
        pin(ds, tmp_path / "data", manifest)
    [reloaded] = load_manifest(manifest)
    assert reloaded.sha256 == {}
    assert list((tmp_path / "data" / "raw" / "jeu_test").iterdir()) == []


# --- Durcissements (revue de la Task 1) ------------------------------------


@pytest.mark.parametrize(
    "license",
    ["CC-BY-NC-4.0", "CC-BY-SA-4.0", "CC BY-ND 4.0", "CC BY-NC-SA 3.0", "Research only", "licence de recherche",
     "cc-by-nc-4.0", "cc-by-sa-4.0"],
)
def test_restrictive_license_string_rejected_even_if_marked_commercial(license):
    ds = _ds(id="jeu_douteux", license=license, commercial_ok=True, use="train")
    with pytest.raises(LicenseError, match="jeu_douteux"):
        check_training_sources([ds])


@pytest.mark.parametrize("license", ["CC0-1.0", "CC-BY-4.0", "Apache-2.0", "MIT", "CC0-1.0 / CC-BY-3.0 par clip"])
def test_permissive_license_string_accepted(license):
    check_training_sources([_ds(license=license)])


def test_restrictive_license_allowed_for_eval():
    check_training_sources([_ds(license="CC-BY-SA-4.0", commercial_ok=False, use="eval")])


def test_musan_only_known_subfolders(tmp_path):
    base = _fake_musan(tmp_path)
    # Dossier inconnu avec une déclaration « public domain » : écarté quand même.
    _touch(base / "noise/nouveau/LICENSE", "All recordings are in the Public Domain\n")
    _touch(base / "noise/nouveau/noise-nouveau-0000.wav")
    ds = _ds(id="musan", clip_filter="musan")
    assert not any("nouveau" in c for c in allowed_clips(ds, tmp_path))


@pytest.mark.parametrize(
    "url",
    ["http://example.org/a/jeu.tar.gz", "ftp://example.org/a/jeu.tar.gz", "file:///tmp/jeu.tar.gz"],
)
def test_manifest_requires_https(tmp_path, url):
    with pytest.raises(ManifestError, match="https"):
        load_manifest(_write_manifest(tmp_path / "m.json", _entry(urls=[url])))


def test_fetch_refuses_insecure_url(tmp_path):
    ds = _ds(urls=["http://example.org/a/jeu.tar.gz"], sha256={"jeu.tar.gz": _sha(PAYLOAD)})
    with pytest.raises(InsecureURLError, match="https"):
        fetch(ds, tmp_path / "data")
    assert not (tmp_path / "data" / "raw" / "jeu_test" / "jeu.tar.gz").exists()


def test_fetch_refuses_redirect_to_insecure_url(tmp_path):
    www = tmp_path / "www"
    www.mkdir()

    class Redirect(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(302)
            self.send_header("Location", "http://example.invalid/jeu.tar.gz")
            self.end_headers()

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Redirect)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        url = f"http://127.0.0.1:{server.server_address[1]}/jeu.tar.gz"
        ds = _ds(urls=[url], sha256={"jeu.tar.gz": _sha(PAYLOAD)})
        with pytest.raises(InsecureURLError, match="example.invalid"):
            fetch(ds, tmp_path / "data")
    finally:
        server.shutdown()
        server.server_close()
    assert list((tmp_path / "data" / "raw" / "jeu_test").iterdir()) == []


def test_redirect_from_https_to_http_refused():
    import urllib.request

    from ifa_ww.fetch import _SecureRedirect

    req = urllib.request.Request("https://example.org/jeu.tar.gz")
    with pytest.raises(InsecureURLError, match="http://example.org"):
        _SecureRedirect().redirect_request(req, None, 302, "Found", {}, "http://example.org/jeu.tar.gz")
    with pytest.raises(InsecureURLError):
        _SecureRedirect().redirect_request(req, None, 302, "Found", {}, "http://127.0.0.1/jeu.tar.gz")


def test_fetch_manual_copies_instead_of_linking(tmp_path):
    src = tmp_path / "cv.tar.gz"
    src.write_bytes(PAYLOAD)
    ds = _ds(manual=True, urls=["https://example.org/page"], sha256={"cv.tar.gz": _sha(PAYLOAD)})
    dest = fetch(ds, tmp_path / "data", manual_file=src) / "cv.tar.gz"
    assert dest.stat().st_ino != src.stat().st_ino
    assert dest.stat().st_nlink == 1
    src.write_bytes(b"modifie apres coup")
    assert dest.read_bytes() == PAYLOAD


def test_fetch_manual_rehashes_copy(tmp_path, monkeypatch):
    """Le fichier source change entre son hachage et sa copie : la copie est
    rehachée et refusée."""
    import ifa_ww.fetch as fetch_mod

    src = tmp_path / "cv.tar.gz"
    src.write_bytes(b"contenu change entre-temps")
    ds = _ds(manual=True, urls=["https://example.org/page"], sha256={"cv.tar.gz": _sha(PAYLOAD)})
    monkeypatch.setattr(fetch_mod, "sha256_file", lambda path: _sha(PAYLOAD))
    with pytest.raises(ChecksumError, match="copie"):
        fetch(ds, tmp_path / "data", manual_file=src)
    assert list((tmp_path / "data" / "raw" / "jeu_test").iterdir()) == []
