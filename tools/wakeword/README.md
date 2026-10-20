# tools/wakeword

Chaîne reproductible qui entraîne les modèles de mot d'éveil d'Ifa (« Ifa », « Hé Fa », « Fa, stop ») sur l'architecture openWakeWord. C'est un **outil de développement** : rien de ce dossier n'est livré avec le produit, seuls les modèles ONNX exportés le sont.

Étapes (voir `docs/plans/2026-10-21-etape-2b-eveil.md`) : téléchargement sous manifeste de licences → synthèse de positifs → augmentation → caractéristiques → entraînement → évaluation → export.

## Installation

Python 3.11 et [uv](https://docs.astral.sh/uv/). Les dépendances sont épinglées exactement (`pyproject.toml` + `uv.lock`) ; l'environnement vit dans `tools/wakeword/.venv` (ignoré par git).

```sh
cd tools/wakeword
uv sync                             # outils de base + pytest
uv sync --extra tts --extra train   # synthèse (piper-tts, kokoro-onnx) et entraînement (torch)
uv run pytest                       # aucun téléchargement de données ni de modèle
```

L'extra `chatterbox` est facultatif et incompatible avec `tts` et `train` (il exige d'autres versions de torch et numpy) : l'installer seul.

## Données et licences

Les données ne sont **jamais** dans le dépôt. Leur dossier est donné par la variable `IFA_WW_DATA` (ou `--data`) ; les archives vont dans `$IFA_WW_DATA/raw/<id>/`.

`datasets.json` décrit chaque source : URL, SHA-256, MD5 officiel quand il existe, licence, usage (`train` / `eval`), attribution avec la page officielle et la date de vérification.

- Toute source d'**entraînement** doit permettre l'usage commercial du modèle produit (CC0, CC BY, Apache-2.0, MIT, domaine public). Une source non commerciale est au plus `use: "eval"`. Le contrôle est bloquant : `licenses` et `fetch` refusent de continuer et nomment la source fautive. Contrôle croisé : une source d'entraînement dont la licence mentionne NC, SA, ND ou un usage de recherche est refusée même marquée `commercial_ok`.
- Jeux à licence variable : filtrage clip par clip, par liste blanche. FSD50K : seuls les clips CC0 et CC BY (d'après `*_clips_info_FSD50K.json`). MUSAN : seuls les sous-dossiers relus (`noise/free-sound`, `noise/sound-bible`, `speech/librivox`, `speech/us-gov`), d'après leur `LICENSE` ; `music/` et tout dossier inconnu sont exclus.
- Piper (GPL-3.0) et espeak-ng (GPL, phonémiseur de kokoro-onnx) sont des outils d'**entraînement uniquement** : jamais liés au produit ni livrés. Les modèles openWakeWord pré-entraînés (CC BY-NC-SA) ne sont jamais téléchargés.
- Aucune voix système (voix Apple comprises) ne sert à produire des données.

```sh
uv run python -m ifa_ww licenses                         # table des sources + contrôle
uv run python -m ifa_ww fetch openslr26_sim_rir          # téléchargement vérifié
uv run python -m ifa_ww fetch common_voice_fr --manual <archive téléchargée>
```

Le téléchargement se fait dans `<nom>.part`, renommé seulement si le SHA-256 correspond ; un fichier déjà vérifié n'est pas retéléchargé. Les URL sont en https, redirections comprises (tout passage à http est refusé). Un fichier `--manual` est copié, jamais lié, et la copie est rehachée avant d'être mise en place.

**Épinglage.** Un fichier sans SHA-256 dans le manifeste est refusé. Au premier téléchargement, `fetch <id> --pin` contrôle le MD5 officiel quand le distributeur en publie un, calcule le SHA-256 et l'écrit dans `datasets.json`, à committer ensuite. Vérifier aussi, à ce moment, que la licence de la page officielle n'a pas changé, et mettre à jour la date dans `attribution`.

Common Voice se télécharge à la main sur Mozilla Data Collective (compte et acceptation des conditions : pas de rediffusion, pas d'identification des locuteurs), puis se passe à `fetch --manual`.

Les gros jeux font plusieurs dizaines de Go (MLS français opus ≈ 17 Go, LibriSpeech 360 ≈ 23 Go, FSD50K ≈ 30 Go, MUSAN ≈ 11 Go) : prévoir l'espace disque.

## Faire tourner sur le Mac mini

Complété en Task 7 (entraînement MPS, reprise après interruption, repli sur Colab).
