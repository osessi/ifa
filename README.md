# Ifa

Agent IA de bureau, construit avec Tauri 2.

- **Noyau** : Rust (Tauri 2)
- **Cerveau** : sidecar Node/TypeScript
- **Interface** : React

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

Les modèles de la chaîne vocale (VAD, mot d'éveil, empreinte vocale, whisper) et ONNX Runtime ne sont pas versionnés : `scripts/models.json` liste leurs URL, licences et empreintes SHA-256.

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

## Structure

- `apps/` : applications (cerveau, bureau)
- `packages/` : paquets partagés (protocole)
- `crates/` : crates Rust
