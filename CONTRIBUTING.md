# Contributing to Ifa

Thank you for your interest in Ifa. Bug reports, ideas, documentation and code are all welcome.

By taking part, you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Bugs and ideas:** open an issue with the matching template. Search existing issues first.
- **Security issues:** never in a public issue. See [SECURITY.md](SECURITY.md).
- **Larger changes:** open an issue or a discussion first, so we can agree on the approach before you write the code.
- Issues labelled [`good first issue`](https://github.com/osessi/ifa/labels/good%20first%20issue) are a good place to start.

## Project layout

| Path | What it is |
|---|---|
| `apps/desktop` | The desktop app: Tauri 2 core in Rust (`src-tauri`) and the React interface (`src`) |
| `apps/brain` | The agent's brain, a Node/TypeScript sidecar |
| `crates/*` | Rust crates: voice, dictation, meetings, screen, taps, vault, platform |
| `packages/protocol` | Messages shared by the desktop app and the brain |
| `tools/wakeword` | Development tool that trains the wake-word models (not shipped) |
| `docs` | Design document, release guide, third-party code origins |

## Setting up

You need Node.js 22 (see `.nvmrc`), pnpm 10, Rust stable and cmake (`brew install cmake` on macOS).

```sh
pnpm install
node scripts/fetch-models.mjs --sherpa-libs   # once per target folder, required by the Rust build
pnpm build
```

The full build notes (speech models, whisper.cpp, sherpa-onnx) are in [docs/building.md](docs/building.md).

## Checks to run before a pull request

```sh
pnpm lint
pnpm test
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests that need the speech models are marked `#[ignore]`; see [docs/building.md](docs/building.md) to run them.

## Pull requests

- One pull request, one topic. Small pull requests are reviewed faster.
- Add or update tests with every change in behaviour.
- Commit messages follow `type(scope): description`, in English, for example `fix(dictation): paste into Electron apps`. Types: `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore`.
- The CI must be green before review.

## Third-party code

Ifa only reuses code under permissive licences (MIT, Apache-2.0, BSD and similar). Code under the GPL, the AGPL or any non-commercial licence must never be copied into this repository, not even as a starting point.

Every file that contains ported or adapted code gets a row in [docs/third-party-origins.md](docs/third-party-origins.md): upstream file, commit, licence and copyright line. A test checks this.

## Licence of contributions

Ifa is licensed under the [Apache License 2.0](LICENSE). As stated in section 5 of the licence, any contribution you submit is licensed under the same terms. No separate agreement is needed.
