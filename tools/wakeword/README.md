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
uv run --extra tts --extra train pytest   # + tests d'entraînement (torch)
```

Use the same extras for every command once the full pipeline is installed (`uv run --extra tts --extra train …`): `uv run` syncs the environment to the extras it is given, so switching extras between commands reinstalls packages.

torch 2.14 n'existe que pour macOS Apple Silicon, Linux et Windows : sur un Mac Intel, l'extra `train` ne s'installe pas et `tests/test_train.py` est ignoré (train on an Apple Silicon Mac or Colab).

Test de parité des caractéristiques avec openWakeWord (facultatif, marqueur `models`) : `IFA_MODELS_DIR=<dossier contenant melspectrogram.onnx et embedding_model.onnx> uv run --extra parity pytest tests/test_features.py`. L'extra `parity` installe le paquet `openwakeword` (Apache-2.0) comme simple référence : jamais livré, et ses modèles pré-entraînés ne sont jamais téléchargés.

L'extra `chatterbox` est facultatif et incompatible avec `tts`, `train` et le groupe `dev` (il exige torch 2.6 et numpy<2) : `uv run --no-dev --extra chatterbox …`. numpy et scipy sont donc épinglés dans chaque extra et dans `dev`, pas dans les dépendances de base.

## Données et licences

Les données ne sont **jamais** dans le dépôt. Leur dossier est donné par la variable `IFA_WW_DATA` (ou `--data`) ; les archives vont dans `$IFA_WW_DATA/raw/<id>/`.

`datasets.json` décrit chaque source : URL, SHA-256, MD5 officiel quand il existe, licence, usage (`train` / `eval`), attribution avec la page officielle et la date de vérification.

- Toute source d'**entraînement** doit permettre l'usage commercial du modèle produit (CC0, CC BY, Apache-2.0, MIT, domaine public). Une source non commerciale est au plus `use: "eval"`. Le contrôle est bloquant : `licenses` et `fetch` refusent de continuer et nomment la source fautive. Contrôle croisé : une source d'entraînement dont la licence mentionne NC, SA, ND ou un usage de recherche est refusée même marquée `commercial_ok`.
- Jeux à licence variable : filtrage clip par clip, par liste blanche. FSD50K : seuls les clips CC0 et CC BY (d'après `*_clips_info_FSD50K.json`). MUSAN : seuls les sous-dossiers relus (`noise/free-sound`, `noise/sound-bible`, `speech/librivox`, `speech/us-gov`), d'après leur `LICENSE` ; `music/` et tout dossier inconnu sont exclus.
- Piper (GPL-3.0) et espeak-ng (GPL, phonémiseur de kokoro-onnx) sont des outils d'**entraînement uniquement** : jamais liés au produit ni livrés. Les modèles openWakeWord pré-entraînés (CC BY-NC-SA) ne sont jamais téléchargés.
- Aucune voix système (voix Apple comprises) ne sert à produire des données.

```sh
uv run --extra tts --extra train python -m ifa_ww licenses                         # table des sources + contrôle
uv run --extra tts --extra train python -m ifa_ww fetch openslr26_sim_rir          # téléchargement vérifié
uv run --extra tts --extra train python -m ifa_ww fetch common_voice_fr --manual <archive téléchargée>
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
uv run --extra tts --extra train python -m ifa_ww fetch kokoro_v1 piper_fr_fr_mls_medium            # + voix de test pour l'évaluation
uv run --extra tts --extra train python -m ifa_ww synth --model ifa --kind positive --split train --n 20000 --extract
uv run --extra tts --extra train python -m ifa_ww synth --model ifa --kind speech --split train --n 20000   # Common Voice FR extrait
uv run --extra tts --extra train python -m ifa_ww listen --n 3          # feuille d'écoute : $IFA_WW_DATA/listen/index.html
```

Clips : `$IFA_WW_DATA/clips/<modèle>/<kind>/<split>/<source>/NNNNNN.wav` (16 kHz mono) et `index.jsonl` (`file, text, voice, speed, pitch`). Chaque source (`tts` par défaut, `chatterbox`…) a son dossier : en regénérer une n'efface pas les autres ; `load_clip_index(…, weights={"tts": 1.0, "chatterbox": 0.5})` les réunit, avec un poids **explicite** par source présente. Vitesse 0,75–1,35, hauteur ±3 demi-tons (rééchantillonnage + étirement WSOLA), ponctuation variée, voix tirée uniformément dans le split. Une voix en échec est écartée sans arrêter la génération.

**Positifs découpés (`--extract`, recommandé).** Piper « babille » après un mot isolé (syllabes en trop, jusqu'à plusieurs secondes). La cible est donc dite dans une phrase porteuse (`CARRIERS` : « Alors, Ifa, écoute. »), puis découpée aux bornes des mots données par les alignements de Piper (paquet `onnx`, inclus dans l'extra `tts`), sinon d'après les pauses qui l'entourent. Un découpage invraisemblable (pauses introuvables, cible de plus de 0,25 s par syllabe + 0,3 s) est refait avec une autre voix ; une voix qui rate surtout est écartée. Kokoro, net sur un mot isolé mais sans vraie pause aux virgules, dit la cible seule. `fr_FR-mls-medium` reste lente et hachée même dans une phrase : beaucoup de ses clips sont refusés.

Négatifs : les homophones d'un positif (phonèmes espeak-ng, accent tonique ignoré : « Iffa », « if a » pour `ifa`, « et fat » pour `he_fa`) en sont retirés ; `pytest -m tts` le vérifie.

Vérification manuelle : `IFA_WW_DATA=… uv run --extra tts --extra train pytest tests/test_synth.py -m tts`, puis écouter la feuille de `listen`.

Chatterbox (facultatif, désactivé : `voices.json` → `chatterbox.enabled`) : `python -m ifa_ww voices-chatterbox` choisit des locuteurs de Common Voice FR et écrit `$IFA_WW_DATA/voices.chatterbox.json` et un audit (comptes par genre et accent, sans identifiant). Référence : 2–3 clips les mieux votés, ≥ 6 s au total. Split fixé par le hachage de l'identifiant (≈ 20 % en test, indépendant de la graine), choix stratifié par genre et accent. Par clip : `torch.manual_seed` et `exaggeration` / `cfg_weight` / `temperature` tirés au sort. Générer dans l'environnement `--no-dev --extra chatterbox` avec `synth --voices $IFA_WW_DATA/voices.chatterbox.json --source chatterbox --extract`.

## Extraction des archives

```sh
uv run --extra tts --extra train python -m ifa_ww extract fsd50k musan mls_fr librispeech_360 common_voice_fr
```

Les archives sont des données non fiables. `extract` revérifie le SHA-256 épinglé de chaque archive, puis l'extrait dans `$IFA_WW_DATA/raw/<id>/` en passant par un dossier temporaire (rien n'est laissé en cas d'erreur ; un marqueur `.extracted/` évite de réextraire). Refusés : noms absolus, `..`, `\`, lecteurs `C:`, liens symboliques ou physiques, fichiers spéciaux, noms en double, entrée qui écraserait une archive téléchargée. tar : `filter="data"` en plus. zip : taille annoncée contrôlée avant d'écrire, copie bornée, CRC vérifié. Plafond de 400 Gio décompressés et de 5 millions de membres par archive (`--max-gb`). Les zip en plusieurs parties de FSD50K (`.z01 … .zip`) sont lus bout à bout sans copie ni outil externe. Les RIR d'OpenSLR 26 se lisent directement dans leur zip (pas d'extraction).

## Caractéristiques

Les modèles mel et embedding d'openWakeWord v0.5.1 sont une entrée du manifeste (`fetch openwakeword_features`), avec les mêmes SHA-256 que `scripts/models.json` côté app ; `Embedder` refuse tout autre fichier. Licence : le dépôt openWakeWord est sous Apache-2.0 et l'embedding est la réimplémentation du `speech_embedding` Apache-2.0 de Google, mais l'auteur n'a pas encore confirmé par écrit la licence de ces deux fichiers (le README place les modèles pré-entraînés sous CC BY-NC-SA) : à suivre avant la diffusion des modèles.

```sh
uv run --extra tts --extra train python -m ifa_ww fetch openwakeword_features
uv run --extra tts --extra train python -m ifa_ww features --config configs/ifa.yaml   # modèles : --models, sinon $IFA_MODELS_DIR, sinon $IFA_WW_DATA/raw/openwakeword_features
uv run --extra tts --extra train python -m ifa_ww golden <fichier.wav> <sortie.json> --models <dossier des modèles>
```

- **Lot** (entraînement) : fenêtre de `total` échantillons (2 s), mel sur tout le clip à l'échelle int16, `x / 10 + 2`, fenêtres de 76 trames au pas de 8, 16 derniers embeddings → `[16, 96]`.
- **Flux** (évaluation, et référence de `OwwWake` en Rust) : morceaux de 1280 échantillons, mel sur le morceau et 480 échantillons de contexte (tampon brut initialisé à 0), tampon mel initialisé à 1, dernier morceau partiel complété de zéros. La fenêtre du classifieur démarre amorcée par les 16 derniers embeddings de 4 s de bruit déterministe (`xorshift32`, graine `0x1FA`). Identique à `AudioFeatures` d'openWakeWord dont le tampon brut serait préchargé de 480 zéros ; avec son tampon brut vide d'origine, seuls les 9 premiers embeddings diffèrent (son 1er morceau ne donne que 5 trames mel).
- **`features`** : écrit `$IFA_WW_DATA/features/<modèle>/{positive,adversarial,speech}_{train,val}.npy` (float16 `[N, 16, 96]`, lisibles en memmap), les négatifs en embeddings par fichier `negative_{train,val}_emb.npy` (float16 `[M, 96]`) + `negative_{train,val}_offsets.npy` (début de chaque fichier), refenêtrés à la lecture au pas `hop` (`load_negative_set` ; 16 fois moins de place que des fenêtres : ≈ 2,5 Go pour 300 h au lieu de ≈ 40 Go par modèle), et `meta.json` (comptes, heures de négatifs = fenêtres × pas, fichiers utilisés, hash du manifeste). Fichiers cachés et `__MACOSX/` ignorés. Clips du split `train` seulement (placés en fin de fenêtre puis augmentés) ; négatifs : Common Voice FR (`train.tsv`, locuteurs de test exclus), MLS (`train/` seulement, locuteurs de `dev`/`test` et des voix Piper de test exclus), LibriSpeech 360, FSD50K `dev` filtré, MUSAN `noise` et `speech` filtrés. Une source `use: "eval"` est refusée en la nommant. Validation (5 %) drawn per speaker (clips: voice id; Common Voice: hashed `client_id`; MLS / LibriSpeech: speaker folder; noise sources: per file), so no voice is on both sides.
- **`golden`** : embeddings en flux d'un WAV 16 kHz mono 16 bits, en JSON, pour le test de parité Rust (Task 9).
- Toutes les fenêtres d'entraînement sont calculées sur de l'audio réel en continu : aucune ne suppose un état remis à zéro. Le moteur doit donc garder l'état mel / embedding en continu sur le flux du micro (pas de remise à zéro par segment du VAD).

## Entraînement

```sh
uv run --extra tts --extra train python -m ifa_ww train --config configs/ifa.yaml              # device: auto (CUDA, sinon MPS, sinon CPU)
uv run --extra tts --extra train python -m ifa_ww train --config configs/ifa.yaml --device mps
uv run --extra tts --extra train python -m ifa_ww train --config configs/ifa.yaml --no-resume  # repart de zéro
```

- Classifieur `WakeNet` : architecture « dnn » d'openWakeWord (`Flatten` → `Linear(1536, 32)` → `LayerNorm` → `ReLU` → 1 bloc `Linear`/`LayerNorm`/`ReLU` → `Linear(32, 1)` → `Sigmoid`), entrée `[B, 16, 96]`, sortie `[B, 1]`.
- Section `train:` de `configs/<modèle>.yaml` : 50 000 étapes ; lots de 64 positifs, 64 adverses, 128 phrases, 1024 fenêtres de négatifs (tirés avec remise, sur CPU, puis float32 vers le device) ; Adam, taux 1e-4 avec montée sur 20 % puis cosinus ; entropie croisée pondérée sur les exemples « difficiles » du lot, poids des négatifs de 1 à 1500, comme openWakeWord.
- Toutes les 1000 étapes : rappel sur `positive_val` et fausses détections par heure sur `negative_val` au seuil 0,5 (détections séparées d'au moins 2 s), `metrics.jsonl`, `step_<n>.pt` et `last.pt` dans `$IFA_WW_DATA/runs/<modèle>/<run>/`. Meilleur point (`best.json`) = rappel maximal sous `target_fa_per_hour` (0,5 pour `ifa` et `he_fa`, 1,0 pour `fa_stop`) ; si aucun ne l'atteint, le moins de fausses détections, avec un avertissement.
- **Reprise** : relancer la même commande reprend depuis `last.pt` (modèle, optimiseur, ordonnanceur, générateurs aléatoires, étape) ; sur CPU, le résultat est identique à un entraînement sans interruption. Une config ou des caractéristiques différentes sont refusées (changer `run` ou `--no-resume`).
- MPS : le modèle n'utilise que `Linear`, `LayerNorm`, `ReLU` et `Sigmoid`. Si une version de torch manquait une opération : `PYTORCH_ENABLE_MPS_FALLBACK=1`.

## Évaluation

```sh
uv run --extra tts --extra train python -m ifa_ww eval --config configs/ifa.yaml [--run v1]   # cache des embeddings : $IFA_WW_DATA/cache/eval_streams/
```

Évalue le meilleur point du run (`best.json`) et écrit `$IFA_WW_DATA/runs/<modèle>/<run>/report.json`. Prérequis : `fetch` + `extract` de `voxpopuli_fr`, `mls_fr`, `librispeech_test_clean`, `fsd50k` ; positifs des voix de test (`synth --kind positive --split test --extract`) ; pour `fa_stop`, la parole de la voix d'Ifa (`synth --kind speech --split train`) ; voix de test Piper / Kokoro téléchargées (phrases vodun synthétisées à la volée).

- **Conditions du moteur** : l'état mel / embedding suit tout le flux (jamais de remise à zéro au milieu), les 5 premiers scores d'un flux valent 0. Fichiers longs scorés d'un bout à l'autre ; fichiers courts d'un même dossier mis bout à bout (≤ 1 h par flux). Chaque positif est scoré dans un flux amorce (≥ 2 s, grille quelconque) + clip + queue (≥ 0,6 s), le fond de la condition (bruit, voix d'Ifa, « silence bruité ») mêlé en un seul signal continu.
- **Morceaux retenus** (règle commune avec le moteur Rust) : pour une portée `[a, b)` en échantillons du flux, les morceaux dont la fin `e` vérifie `a < e ≤ b + 240 ms`.
- `fa_per_hour` (`fr` : VoxPopuli ≥ 20 h + MLS test ; `en` : LibriSpeech test-clean ; `noise` : FSD50K `eval` CC0 / CC BY, 2 h), détections séparées d'au moins 2 s ; `fa_detections` (nombre brut au seuil) et `fa_per_hour_upper95` (borne de Poisson à 95 %). Le tirage des fichiers ne dépend que de leur chemin relatif au dossier de données.
- `frr` des positifs des voix de test : `clean`, `noise_10db`, `noise_0db`, `far_field` (RIR synthétiques à 3–5 m, convolution complète) et, pour `fa_stop`, `echo_0db` / `echo_-6db` (par-dessus la voix d'Ifa : phrases `ff_siwis` tenues à l'écart de l'entraînement, `sha256(texte normalisé) % 10 == 0`, que `training_echo` exclut et que `eval_echo` rend seules).
- `ifa`, `he_fa` : `vodun_accept_rate` (phrases `VODUN_EVAL` dites par les voix de test, acceptées après la règle de pause, et sans elle) et `frr_pause_rule` (`clean`, `noise_10db`, `noise_0db` : `frr` = FRR totale avec la règle, `rule_only` = part des positifs détectés mais refusés par la seule règle). Limites de parole : Silero VAD v6.2 (fichier ONNX du paquet `silero-vad`, même SHA-256 que l'app, ou `$IFA_MODELS_DIR/silero_vad.onnx`), sans la porte d'énergie du moteur, et un segmenteur identique à `Segmenter` en Rust (ouverture et parole à ≥ 0,5).
- `real_frr` si `$IFA_WW_DATA/real/<modèle>/` contient des enregistrements réels de la phrase (jamais dans le dépôt) ; avec `frr_pause_rule` pour `ifa` et `he_fa`.
- Mémoire : un flux de FA/h à la fois (≤ `max_stream_s`, 1 h ≈ 230 Mo en float32, quelques copies) ou un fichier VoxPopuli entier (une session de plusieurs heures : prévoir ≈ 1–3 Go) ; des positifs, seuls les scores et les segments sont gardés, jamais l'audio.
- `curve` : seuil → FA/h par jeu et FRR par condition ; `threshold` = plus petit seuil dont la FA/h est ≤ `target_fa_per_hour` sur chacun des trois jeux (sinon le moins de FA/h, `meets_target: false`).

## Export et fiche de modèle

```sh
uv run --extra tts --extra train python -m ifa_ww export --config configs/ifa.yaml [--run v1] [--out out]
```

Écrit `out/<modèle>-v1/` (dossier `out/` ignoré par git) :

- `ifa_wake_<modèle>_v1.onnx` : graphe écrit à la main depuis les poids (opset 17, indépendant de l'exporteur de torch), entrée `x` `[1, 16, 96]` float32, sortie `score` `[1, 1]` float32 (contrat de `OnnxClassifier`) ; métadonnées `ifa.model`, `ifa.phrase`, `ifa.version`, `ifa.threshold` (seuil recommandé de `report.json`), `ifa.features`, `ifa.manifest_sha256`, `ifa.license`. Vérifié : onnxruntime 1.23.2 et PyTorch donnent le même score à 1e-5 sur 64 fenêtres aléatoires.
- `MODEL_CARD.md` (gabarit `MODEL_CARD.template.md`) : phrase, langue, usage prévu, métriques, sources et voix avec leurs licences, attributions CC BY, statut de licence des modèles de caractéristiques openWakeWord, limites connues.
- `LICENSE` (section `export.license` de la config, texte dans `licenses/`), `report.json`, `SHA256SUMS`.

## Chaîne complète : `all`

```sh
uv run --extra tts --extra train python -m ifa_ww all --config configs/ifa.yaml [--device auto]
```

synth (section `synth` : clips par genre et split) → features → train → eval → export. Chaque étape a une empreinte (sa section de config, les fichiers qu'elle lit, l'empreinte de l'étape précédente), notée dans `$IFA_WW_DATA/stamps/<modèle>.json` quand elle réussit ; une étape à jour dont la sortie existe est sautée. Une section modifiée relance son étape et toutes les suivantes (`--device` ne compte pas). Interrompue, la commande se relance telle quelle : les générations de clips déjà faites sont gardées, l'entraînement reprend depuis `last.pt` (il repart de zéro seulement si sa config a changé). Les embeddings des flux de FA/h sont gardés dans `$IFA_WW_DATA/cache/eval_streams/` : les deux modèles suivants ne recalculent que leurs scores.

Resume rules: before training starts, `all` records the training hash as `train:started`; an interrupted run resumes from `last.pt` only if that hash is unchanged, otherwise (config or features changed upstream) training starts from scratch. The hashes cover config sections and input files (manifest, voices, `phrases.py`, `$IFA_WW_DATA/voices.chatterbox.json`), not module code: after a code change that alters a result, rerun with `--force <step>` (that step and every later one; `--force` alone starts at `synth`). The evaluation cache key includes `STREAM_VERSION` and the pinned SHA-256 of the feature models; an unreadable cache entry is recomputed. `export` refuses to replace a bundle from another run unless `--overwrite` is given.

## Run on an Apple Silicon Mac

On an Apple Silicon Mac (MPS); the development machine only drives the run and receives the models.

1. **Prérequis** : Mac Apple Silicon, macOS 14 ou plus récent, outils de ligne de commande Xcode (`xcode-select --install`), [uv](https://docs.astral.sh/uv/) ; un disque avec **≈ 200 Go libres** pour `IFA_WW_DATA`.
2. **Installation** :
   ```sh
   git clone <URL du dépôt> && cd <dépôt>/tools/wakeword
   uv sync --frozen --extra tts --extra train
   uv run --extra tts --extra train pytest      # une fois, avec le torch épinglé, avant le premier run (tests MPS compris)
   ```
3. **Données** :
   ```sh
   export IFA_WW_DATA=<dossier sur le disque de données>
   uv run --extra tts --extra train python -m ifa_ww fetch --all --pin       # premier téléchargement : épingle les SHA-256 (committer datasets.json)
   uv run --extra tts --extra train python -m ifa_ww fetch common_voice_fr --manual <archive téléchargée à la main>
   uv run --extra tts --extra train python -m ifa_ww extract --all
   ```
   Common Voice FR se télécharge à la main (compte Mozilla Data Collective, conditions acceptées). Les modèles mel / embedding d'openWakeWord viennent avec `fetch --all` (`openwakeword_features`).
4. **Lancer**, dans `tmux` et sous `caffeinate -i` (sinon la veille interrompt le calcul) :
   ```sh
   tmux new -s ifa-ww
   caffeinate -i uv run --extra tts --extra train python -m ifa_ww all --config configs/ifa.yaml --device auto
   caffeinate -i uv run --extra tts --extra train python -m ifa_ww all --config configs/he_fa.yaml --device auto
   caffeinate -i uv run --extra tts --extra train python -m ifa_ww all --config configs/fa_stop.yaml --device auto
   ```
   Interruption (coupure, veille) : relancer la même commande, elle reprend où elle s'était arrêtée.
5. **Pilotage depuis un autre poste** : connexion SSH (Réglages Système → Général → Partage → Session à distance), puis `tmux attach -t ifa-ww`. Seuls les dossiers `out/<modèle>-v1/` reviennent sur la machine de développement (`scp -r`), jamais les données.
6. **Ordres de grandeur** (estimés ; à remplacer ici par les mesures du premier run) : synthèse ≈ 2–4 h par modèle (Piper sur CPU) ; caractéristiques de ≈ 300 h de négatifs ≈ 1–2 h (CPU multicœur) ; entraînement de 50 000 étapes < 1 h sur MPS ; évaluation ≈ 30–40 min pour le premier modèle (≈ 27 h de FA/h scorées en flux), bien moins pour les suivants (cache des embeddings). Mémoire : quelques Go au plus (voir « Évaluation »).
7. **Secours Colab** : mêmes commandes dans une cellule (`--device cuda`), `IFA_WW_DATA` sur un disque monté ; aucune donnée personnelle sur Colab (pas d'enregistrements réels).

## Shipping the models to the app (owner session, after Task 8)

The app switches to the trained models by itself once they are pinned; until then it keeps the
transcript detector, with no error. Each model must have a file and a SHA-256 pin, otherwise
it is ignored (`ifa_voice::wake_detector`).

1. Host the three exported files (`out/<model>-v1/ifa_wake_<model>_v1.onnx`) at their final URL.
2. Add one entry per model to `scripts/models.json`, with the SHA-256 from `SHA256SUMS`:

   ```json
   { "id": "ifa_wake_ifa_v1", "url": "<url>", "sha256": "<sha256>", "license": "<licence>", "file": "ifa_wake_ifa_v1.onnx" }
   ```

   Same for `ifa_wake_he_fa_v1` and `ifa_wake_fa_stop_v1`.
3. `node scripts/fetch-models.mjs` downloads and verifies them; rebuild the app, because the
   pins are built into it.
4. With `IFA_MODELS_DIR` set, run the trained-model tests:
   `cargo test -p ifa-voice --test engine -- --ignored owner_pause vodun no_pause` and
   `cargo test -p ifa-voice --test wake -- --ignored real_models_wake_on_fixture`.

A pinned model that fails its checks (other SHA-256, wrong `ifa.model`, missing or invalid
`ifa.threshold`, input other than `[1, 16, 96]`) is refused. The app then falls back to the
transcript detector and says so in the voice settings.
