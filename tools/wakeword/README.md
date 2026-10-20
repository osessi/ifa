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

L'extra `chatterbox` est facultatif et incompatible avec `tts`, `train` et le groupe `dev` (il exige torch 2.6 et numpy<2) : `uv run --no-dev --extra chatterbox …`. numpy et scipy sont donc épinglés dans chaque extra et dans `dev`, pas dans les dépendances de base.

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

## Synthèse des clips

`ifa_ww/phrases.py` : positifs (`POSITIVES`), négatifs proches (`ADVERSARIAL` : « il fait », « café », « Iffa »… ; « Hé Fa » pour `ifa` et « Ifa » pour `he_fa`, pour que les deux modèles restent distincts), et `VODUN_EVAL`, des phrases ordinaires du Fa (« C'est ce que dit Ifa ») réservées à l'**évaluation** de la règle de pause, jamais générées pour l'entraînement.

`voices.json` liste les voix ; leurs poids sont des entrées de `datasets.json` (`fetch <id>`), avec la licence du jeu d'origine de la voix :

| voix | licence du jeu | split |
|---|---|---|
| Kokoro `ff_siwis` (voix « owner » des fixtures Rust de 2a) | Apache-2.0 + SIWIS CC BY 4.0 | train seulement |
| Piper `fr_FR-mls-medium`, 125 locuteurs (entraînée de zéro) | MLS CC BY 4.0 | 99 train, 26 test (dont le locuteur 1840) |
| Piper `fr_FR-mls_1840-low`, `fr_FR-gilles-low` | affinées depuis ryan-low (RyanSpeech CC BY-NC-SA) | test seulement |
| Piper `fr_FR-upmc-medium` (voix « other » des fixtures Rust) | UPMC CC BY-SA 4.0, affinée depuis lessac (Blizzard, recherche) | test seulement |
| exclues : `fr_FR-siwis-low/medium` (base NC / recherche, et même locutrice que `ff_siwis`), `fr_FR-tom-medium` (AGPL) | | |

Train et test sont disjoints par **locuteur réel** (`source_speaker`), pas seulement par voix. Une voix d'entraînement dont le jeu est réservé à l'évaluation ou porte une licence restrictive est refusée (`LicenseError`).

```sh
uv run python -m ifa_ww fetch kokoro_v1 piper_fr_fr_mls_medium            # + voix de test pour l'évaluation
uv run --extra tts python -m ifa_ww synth --model ifa --kind positive --split train --n 20000 --extract
uv run --extra tts python -m ifa_ww synth --model ifa --kind speech --split train --n 20000   # Common Voice FR extrait
uv run --extra tts python -m ifa_ww listen --n 3          # feuille d'écoute : $IFA_WW_DATA/listen/index.html
```

Clips : `$IFA_WW_DATA/clips/<modèle>/<kind>/<split>/<source>/NNNNNN.wav` (16 kHz mono) et `index.jsonl` (`file, text, voice, speed, pitch`). Chaque source (`tts` par défaut, `chatterbox`…) a son dossier : en regénérer une n'efface pas les autres ; `load_clip_index(…, weights={"tts": 1.0, "chatterbox": 0.5})` les réunit, avec un poids **explicite** par source présente. Vitesse 0,75–1,35, hauteur ±3 demi-tons (rééchantillonnage + étirement WSOLA), ponctuation variée, voix tirée uniformément dans le split. Une voix en échec est écartée sans arrêter la génération.

**Positifs découpés (`--extract`, recommandé).** Piper « babille » après un mot isolé (syllabes en trop, jusqu'à plusieurs secondes). La cible est donc dite dans une phrase porteuse (`CARRIERS` : « Alors, Ifa, écoute. »), puis découpée aux bornes des mots données par les alignements de Piper (paquet `onnx` requis : à ajouter à l'extra `tts`), sinon d'après les pauses qui l'entourent. Un découpage invraisemblable (pauses introuvables, cible de plus de 0,25 s par syllabe + 0,3 s) est refait avec une autre voix ; une voix qui rate surtout est écartée. Kokoro, net sur un mot isolé mais sans vraie pause aux virgules, dit la cible seule. `fr_FR-mls-medium` reste lente et hachée même dans une phrase : beaucoup de ses clips sont refusés.

Négatifs : les homophones d'un positif (phonèmes espeak-ng, accent tonique ignoré : « Iffa », « if a » pour `ifa`, « et fat » pour `he_fa`) en sont retirés ; `pytest -m tts` le vérifie.

Vérification manuelle : `IFA_WW_DATA=… uv run --extra tts pytest tests/test_synth.py -m tts`, puis écouter la feuille de `listen`.

Chatterbox (facultatif, désactivé : `voices.json` → `chatterbox.enabled`) : `python -m ifa_ww voices-chatterbox` choisit des locuteurs de Common Voice FR et écrit `$IFA_WW_DATA/voices.chatterbox.json` et un audit (comptes par genre et accent, sans identifiant). Référence : 2–3 clips les mieux votés, ≥ 6 s au total. Split fixé par le hachage de l'identifiant (≈ 20 % en test, indépendant de la graine), choix stratifié par genre et accent. Par clip : `torch.manual_seed` et `exaggeration` / `cfg_weight` / `temperature` tirés au sort. Générer dans l'environnement `--no-dev --extra chatterbox` avec `synth --voices $IFA_WW_DATA/voices.chatterbox.json --source chatterbox --extract`.

## Faire tourner sur le Mac mini

Complété en Task 7 (entraînement MPS, reprise après interruption, repli sur Colab).
