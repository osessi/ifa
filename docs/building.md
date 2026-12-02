# Building Ifa

Developer notes: prerequisites, commands, speech and language models, and how each part is built.
For a quick start, see the [README](../README.md); for the contribution workflow, see [CONTRIBUTING.md](../CONTRIBUTING.md).

## Prérequis

- Node.js 22 (voir `.nvmrc`) et pnpm 10
- Rust (toolchain stable, voir `rust-toolchain.toml`)
- cmake (`brew install cmake`) : requis à la compilation de whisper.cpp (crate `ifa-voice`), donc par `cargo build` et `cargo test --workspace`

## Commandes

```sh
pnpm install
pnpm build
pnpm test
pnpm lint
cargo test --workspace
```

## Modèles

Les modèles de la chaîne vocale (VAD, empreinte vocale, whisper) et ONNX Runtime ne sont pas versionnés : `scripts/models.json` liste leurs URL, licences et empreintes SHA-256.

```sh
node scripts/fetch-models.mjs                # dossier de développement de l'app (affiché à la fin)
node scripts/fetch-models.mjs <dossier>      # dossier au choix
node scripts/fetch-models.mjs <dossier> --runtime-only   # ONNX Runtime seul (utilisé par `bundle`)
```

Le script vérifie chaque fichier et ne retélécharge pas un fichier déjà valide. `pnpm --filter @ifa/desktop bundle` récupère ONNX Runtime dans `apps/desktop/src-tauri/binaries/` et l'embarque dans `Frameworks/` du bundle.

Les tests qui exigent les modèles sont marqués `#[ignore]` ; ils lisent le dossier dans `IFA_MODELS_DIR` :

```sh
node scripts/fetch-models.mjs "$IFA_MODELS_DIR"
IFA_MODELS_DIR=<dossier> cargo test -p ifa-voice -- --ignored
```

### Compilation de whisper.cpp

Sur Mac Intel, whisper tourne sur le processeur seul (Metal produit une sortie incohérente) ; Metal n'est activé que sur `aarch64-apple-darwin`. Pour un binaire distribuable sur x86_64, ne pas cibler le processeur de la machine de build mais demander AVX2 explicitement (les variables `GGML_*` sont transmises à cmake) :

```sh
GGML_NATIVE=OFF GGML_AVX2=ON GGML_FMA=ON GGML_F16C=ON cargo build --release
```

### sherpa-onnx (Parakeet, diarization)

On macOS, `ifa-voice` links sherpa-onnx's prebuilt static libraries. Their build script would
download them without a checksum, so every build (debug too) is refused until it links the pinned
archive (`group: "sherpa"` in `scripts/models.json`). Fetch, check and extract it once per target
folder (`pnpm --filter @ifa/desktop bundle` does it itself; the build error names the command):

```sh
node scripts/fetch-models.mjs --sherpa-libs   # into <cargo target dir>/sherpa-onnx-prebuilt
```

sherpa-onnx-sys then reuses those libraries without downloading. It only looks there when the target
folder is named `target` (the default) or set by `CARGO_TARGET_DIR`. With another `build.target-dir`,
extract into any folder and keep the printed path in a local, untracked `.cargo/config.toml`:

```sh
node scripts/fetch-models.mjs <dir> --sherpa-libs   # prints SHERPA_ONNX_LIB_DIR=<dir>/<archive>/lib
```

```toml
# .cargo/config.toml (not committed)
[env]
SHERPA_ONNX_LIB_DIR = "<the printed path>"   # absolute
```

`SHERPA_ONNX_ARCHIVE_DIR=<dir>` (the folder holding the archive) also works on a clean target; the
build then refuses any `sherpa-onnx-prebuilt` cache that does not hold the pinned archive (delete it).

The Parakeet v3 and diarization models (`group: "asr"`, about 700 MB) are downloaded by the app only
on request. Their tests (`crates/ifa-voice/tests/owner_asr.rs`) read them from `IFA_MODELS_DIR`.

## Structure

- `apps/` : applications (cerveau, bureau)
- `packages/` : paquets partagés (protocole)
- `crates/` : crates Rust

## Modèle local

Le cerveau fait tourner un petit modèle sur la machine (llama.cpp par `node-llama-cpp`) pour les
commandes simples et le routage, dans un processus séparé (`llm-worker`) lancé avec un
environnement vide : aucun secret n'y entre, et le cerveau ne charge jamais un GGUF lui-même.
Chaque message de ce processus est vérifié (schéma, taille de ligne, texte diffusé) ; toute sortie
non conforme l'arrête. **Risque résiduel** : il tourne sous le même utilisateur, sans bac à sable ;
un GGUF piégé exploitant llama.cpp pourrait lire les fichiers de l'utilisateur ou ouvrir le réseau
(mais pas la clé de la base ni les clés d'API, qui restent dans le trousseau et le cerveau). Suite
prévue : profil `sandbox-exec` macOS (lecture du seul dossier des modèles, sans réseau) ou compte
de service à faibles privilèges. Le palier est choisi d'après le matériel (`apps/brain/src/models/local/tiers.ts`,
seul endroit où figurent les modèles locaux) :

| palier | condition | modèle | GPU | contexte |
|---|---|---|---|---|
| `cpu-s` | sans Metal (Mac Intel, PC) | Qwen3-1.7B Q4_K_M (≈ 1,1 Go) | non | 4 096 |
| `cpu-m` | jamais détecté : choix de l'utilisateur ou suggestion du banc d'essai | Qwen3-4B-Instruct-2507 Q4_K_M (≈ 2,5 Go) | non | 4 096 |
| `metal-s` | Apple Silicon, RAM < 16 Go | Qwen3-1.7B Q4_K_M | Metal | 4 096 |
| `metal-m` | Apple Silicon, 16 à 32 Go | Qwen3-4B-Instruct-2507 Q4_K_M | Metal | 8 192 |
| `metal-l` | Apple Silicon, RAM ≥ 32 Go | Qwen3-8B Q4_K_M (≈ 5,0 Go) | Metal | 8 192 |

Metal n'est utilisé que par un processus arm64 natif (jamais sous Rosetta). Profil `auto` : ultraléger
(palier plus bas, modèle chargé à la demande et déchargé après 120 s d'inactivité) sous 16 Go ou sur
batterie, réactif (modèle résident) sinon. Réglages : `resources.profile`, `models.local.tier_override`,
`models.local.enabled`, `models.local.model`, `models.local.suggested_tier`.

**Rien n'est téléchargé sans demande.** La bibliothèque (`models.local.library`) propose les modèles
recommandés pour la machine ; un clic (`models.local.download`) télécharge depuis Hugging Face (commit
épinglé, SHA-256 et taille vérifiés, espace disque contrôlé, reprise, annulation, suppression). On peut
aussi ajouter n'importe quel GGUF par dépôt + fichier ou URL `https://huggingface.co/…/resolve/…`, puis
l'attribuer à un rôle (`{ provider: 'local', model: <id> }`). Fichiers dans `<modelsDir>/llm/`.

`pnpm install` ne compile jamais llama.cpp : le script d'installation de `node-llama-cpp` est ignoré
(`pnpm.ignoredBuiltDependencies`) et le binaire précompilé de la plate-forme vient de ses paquets
`@node-llama-cpp/*` ; `node apps/brain/build.mjs` copie ce seul binaire dans le paquet du cerveau (`dist/llm-worker.mjs` le charge).

Banc d'essai (télécharge le modèle, processeur seul, aucune autorisation système) :

```sh
node scripts/fetch-models.mjs <dossier> --llm cpu-s
pnpm --filter @ifa/brain eval:local -- --tier cpu-s --models <dossier>
IFA_LLM_DIR=<dossier> pnpm --filter @ifa/brain test -- local-model   # essai réel (facultatif)
```

## Daily life

Reminders, tasks, the daily recap and live notices live in the brain (`apps/brain/src/daily/`); the orb's
button opens the panel (tasks, reminders, running jobs, latest actions). Everything is set in the
**Quotidien** settings tab:

- first name and home city (greeting and weather), « Saluer au démarrage », recap on/off, day start time,
  number of items read aloud, and a switch per recap source (Gmail and WhatsApp wait for screen control);
- calendar: nothing is read until a source is ticked. « Calendrier de macOS » reads the native Calendar
  (Google, iCloud and Exchange accounts added in System Settings › Internet Accounts come with it, no key);
  the macOS permission prompt appears only when « Autoriser l’accès au Calendrier » is clicked;
- reminders: pre-alert, channel (bubble, voice, both), repeat interval, repeat until done or a fixed count;
- notifications: voice, bubble, recap or off per source; automatic silence while the camera runs, a window
  is full screen or the screen is recorded (recorder apps editable); do-not-disturb.

The **Sécurité** tab sets, per sensitive source, whether its content may reach an online model, only the
local model, or is refused. Activity tracking and screen time belong to the Memory settings.

## Modèle d'embeddings

La mémoire range ses souvenirs par le sens grâce à un petit modèle d'embeddings local (GGUF), choisi
une fois pour toutes d'après le palier *détecté* (`apps/brain/src/memory/embedding/models.ts`, seul
endroit où figurent ces modèles ; commits, SHA-256 et tailles dans `scripts/models.json`, groupe
`embedding`) :

| paliers | modèle | dimensions | taille | licence |
|---|---|---|---|---|
| `cpu-s`, `cpu-m`, `metal-s` | IBM Granite Embedding 278M multilingual Q8_0 | 768 | ≈ 0,30 Go | Apache-2.0 |
| `metal-m`, `metal-l` | Qwen3-Embedding-0.6B Q8_0 | 1 024 | ≈ 0,64 Go | Apache-2.0 |

Il tourne dans son propre processus `llm-worker` (environnement vide, sortie vérifiée, priorité
basse `nice 10`), chargé à la première demande et déchargé après 120 s d'inactivité ; 2 fils sur
batterie, sinon `min(4, max(1, cœurs physiques / 2))` ; Metal seulement sur Apple Silicon natif. Il
apparaît dans la bibliothèque (`models.local.library`, `group: 'embedding'`) et ne se télécharge que
sur demande (`models.local.download`, mêmes contrôles), dans `<modelsDir>/embedding/`. Sans lui, la
mémoire cherche par les mots seulement.

```sh
node scripts/fetch-models.mjs <dossier> --embedding cpu-s
IFA_EMBED_DIR=<dossier> pnpm --filter @ifa/brain test -- embedding   # essai réel (facultatif)
```
