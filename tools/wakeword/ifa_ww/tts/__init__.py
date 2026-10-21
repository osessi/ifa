"""Moteurs de synthèse. Chaque module expose
`synth(voice, text, speed, root) -> (audio float32 mono, fréquence)`, où les
poids du modèle sont dans `<root>/raw/<voice.model>/` (téléchargés par
`python -m ifa_ww fetch <voice.model>`).

Les moteurs réels sont importés à la demande : les tests n'en ont pas besoin.
Piper (GPL-3.0) et espeak-ng (GPL) : outils d'entraînement uniquement.
"""

from __future__ import annotations

import importlib
from pathlib import Path

BACKENDS = ("piper", "kokoro", "chatterbox", "fake")


def get_backend(name: str):
    if name not in BACKENDS:
        raise ValueError(f"moteur de synthèse inconnu : {name!r}")
    return importlib.import_module(f"{__name__}.{name}")


def model_dir(root: Path | None, model: str) -> Path:
    """Dossier des poids d'un modèle ; erreur claire s'il n'est pas téléchargé."""
    if root is None:
        raise FileNotFoundError("dossier de données inconnu : définir IFA_WW_DATA")
    path = Path(root) / "raw" / model
    if not path.is_dir():
        raise FileNotFoundError(f"poids absents dans {path} : `python -m ifa_ww fetch {model}`")
    return path
