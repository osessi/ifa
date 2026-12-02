# Building Ifa

Developer notes: prerequisites, commands, speech and language models, and how each part is built.
For a quick start, see the [README](../README.md); for the contribution workflow, see [CONTRIBUTING.md](../CONTRIBUTING.md).

## Prerequisites

- Node.js 22 (see `.nvmrc`) and pnpm 10
- Rust (stable toolchain, see `rust-toolchain.toml`)
- cmake (`brew install cmake`): needed to compile whisper.cpp (crate `ifa-voice`), so by `cargo build` and `cargo test --workspace`

## Commands

```sh
pnpm install
pnpm build
pnpm test
cargo test --workspace
```

## Models

The speech pipeline models (VAD, voiceprint, whisper) and ONNX Runtime are not versioned: `scripts/models.json` lists their URLs, licences and SHA-256 hashes.

```sh
node scripts/fetch-models.mjs                # the app's development folder (printed at the end)
node scripts/fetch-models.mjs <dir>          # a folder of your choice
node scripts/fetch-models.mjs <dir> --runtime-only   # ONNX Runtime only (used by `bundle`)
```

The script checks every file and never downloads a valid file again. `pnpm --filter @ifa/desktop bundle` fetches ONNX Runtime into `apps/desktop/src-tauri/binaries/` and embeds it in the bundle's `Frameworks/`.

Tests that need the models are marked `#[ignore]`; they read the folder from `IFA_MODELS_DIR`:

```sh
node scripts/fetch-models.mjs "$IFA_MODELS_DIR"
IFA_MODELS_DIR=<dir> cargo test -p ifa-voice -- --ignored
```

### Building whisper.cpp

On Intel Macs, whisper runs on the CPU only (Metal produces inconsistent output); Metal is enabled only on `aarch64-apple-darwin`. For a distributable x86_64 binary, do not target the build machine's CPU: ask for AVX2 explicitly (the `GGML_*` variables are passed to cmake):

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

- `apps/`: applications (brain, desktop)
- `packages/`: shared packages (protocol)
- `crates/`: Rust crates

## Local model

The brain runs a small model on the machine (llama.cpp through `node-llama-cpp`) for simple
commands and routing, in a separate process (`llm-worker`) started with an empty environment: no
secret gets in, and the brain never loads a GGUF itself. Every message from this process is checked
(schema, line size, streamed text); any non-conforming output stops it. **Residual risk**: it runs
as the same user, without a sandbox; a booby-trapped GGUF exploiting llama.cpp could read the user's
files or open the network (but not the database key or the API keys, which stay in the keychain and
the brain). Planned next: a macOS `sandbox-exec` profile (read access to the models folder only, no
network) or a low-privilege service account. The tier is chosen from the hardware
(`apps/brain/src/models/local/tiers.ts`, the only place where local models are listed):

| tier | condition | model | GPU | context |
|---|---|---|---|---|
| `cpu-s` | no Metal (Intel Mac, PC) | Qwen3-1.7B Q4_K_M (≈ 1.1 GB) | no | 4,096 |
| `cpu-m` | never detected: the user's choice or the bench's suggestion | Qwen3-4B-Instruct-2507 Q4_K_M (≈ 2.5 GB) | no | 4,096 |
| `metal-s` | Apple Silicon, RAM < 16 GB | Qwen3-1.7B Q4_K_M | Metal | 4,096 |
| `metal-m` | Apple Silicon, 16 to 32 GB | Qwen3-4B-Instruct-2507 Q4_K_M | Metal | 8,192 |
| `metal-l` | Apple Silicon, RAM ≥ 32 GB | Qwen3-8B Q4_K_M (≈ 5.0 GB) | Metal | 8,192 |

Metal is only used by a native arm64 process (never under Rosetta). `auto` profile: ultra-light
(lower tier, model loaded on demand and unloaded after 120 s of inactivity) under 16 GB or on
battery, responsive (resident model) otherwise. Settings: `resources.profile`, `models.local.tier_override`,
`models.local.enabled`, `models.local.model`, `models.local.suggested_tier`.

**Nothing is downloaded without a request.** The library (`models.local.library`) offers the models
recommended for the machine; one click (`models.local.download`) downloads from Hugging Face (pinned
commit, SHA-256 and size checked, disk space controlled, resume, cancel, delete). Any GGUF can also
be added by repository + file or by a `https://huggingface.co/…/resolve/…` URL, then assigned to a
role (`{ provider: 'local', model: <id> }`). Files go to `<modelsDir>/llm/`.

`pnpm install` never compiles llama.cpp: the install script of `node-llama-cpp` is ignored
(`pnpm.ignoredBuiltDependencies`) and the platform's prebuilt binary comes from its `@node-llama-cpp/*`
packages; `node apps/brain/build.mjs` copies that single binary into the brain's package (`dist/llm-worker.mjs` loads it).

Bench (downloads the model, CPU only, no system permission):

```sh
node scripts/fetch-models.mjs <dir> --llm cpu-s
pnpm --filter @ifa/brain eval:local -- --tier cpu-s --models <dir>
IFA_LLM_DIR=<dir> pnpm --filter @ifa/brain test -- local-model   # real run (optional)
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

## Embedding model

The memory files its memories by meaning thanks to a small local embedding model (GGUF), chosen
once and for all from the *detected* tier (`apps/brain/src/memory/embedding/models.ts`, the only
place where these models are listed; commits, SHA-256 and sizes in `scripts/models.json`, group
`embedding`):

| tiers | model | dimensions | size | licence |
|---|---|---|---|---|
| `cpu-s`, `cpu-m`, `metal-s` | IBM Granite Embedding 278M multilingual Q8_0 | 768 | ≈ 0.30 GB | Apache-2.0 |
| `metal-m`, `metal-l` | Qwen3-Embedding-0.6B Q8_0 | 1,024 | ≈ 0.64 GB | Apache-2.0 |

It runs in its own `llm-worker` process (empty environment, checked output, low priority
`nice 10`), loaded on the first request and unloaded after 120 s of inactivity; 2 threads on
battery, otherwise `min(4, max(1, physical cores / 2))`; Metal only on native Apple Silicon. It
appears in the library (`models.local.library`, `group: 'embedding'`) and is only downloaded on
request (`models.local.download`, same checks), into `<modelsDir>/embedding/`. Without it, the
memory searches by words only.

```sh
node scripts/fetch-models.mjs <dir> --embedding cpu-s
IFA_EMBED_DIR=<dir> pnpm --filter @ifa/brain test -- embedding   # real run (optional)
```
