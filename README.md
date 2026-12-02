<div align="center">

# Ifa

**A local-first desktop AI assistant. Its world, visual and conceptual, is inspired by the Vodun culture of Benin.**

<sub>Un assistant IA de bureau qui fonctionne en local. Son univers, visuel comme conceptuel, s'inspire de la culture vodun du Bénin.<br>Alɔdómɛtɔ́ AI tavo jí tɔn e nɔ w'azɔ̌ ɖò xá ɔ mɛ é ɖé. Vodun sín aca Benin tɔn wɛ sɔ́ ayi ɖó jǐ tɔn ɖò nǔ e è nɔ mɔ lɛ é kpo nǔ e è nɔ lin lɛ é kpo mɛ.</sub>

[![CI](https://github.com/osessi/ifa/actions/workflows/ci.yml/badge.svg)](https://github.com/osessi/ifa/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**English** · [Français](README.fr.md) · [Fɔ̀ngbè](README.fon.md)

<img src="docs/assets/demo.gif" alt="Ifa guided demo" width="100%">

</div>

Ifa lives on your computer as an animated orb. You call it by name, speak or type to it, and it **acts**: it opens your files and apps, uses your real browser, reads your messages, reminds you of things and remembers what you did. Everything that can run on your machine runs on your machine.

Its name, its voice and its look come from **Fa**, the divination system of the Fon people of Benin. Legba guards every action, Aido-Hwedo holds your memory. This is not a skin: it is the soul of the project.

## Why Ifa

Many projects do one part of this: act on the computer, drive the browser, remember, listen locally. Ifa brings them together in one assistant you can trust, with serious security, a real identity and a level of polish you would expect from a consumer app.

## Features

- **Voice first.** Its own wake words (« Ifa », « Hé Fa »), speech recognition on your machine (whisper.cpp), and only *your* voice is obeyed, thanks to a voiceprint. Say « Fa, stop » to interrupt it at any time.
- **Acts like a human.** Ifa uses any app or website the way you would: it looks at the screen at the moment of the action only, clicks, types and checks the result. No extension, no per-service connector.
- **Dictation everywhere.** Hold a key, speak, and the text is pasted into the app you are using.
- **Meeting notes.** Records your calls and meetings, separates the speakers and transcribes them locally.
- **A second brain.** A dated memory of your conversations, actions and activity, searchable by meaning (« what did I do on Tuesday? »), and explorable as an interactive constellation.
- **Daily life.** Reminders, tasks, a short morning recap of what matters, and live notices that know when to stay quiet.
- **Many ways to call it.** Voice, text, keyboard shortcuts, schedules, events, even knocks on your desk.
- **Legba, the guardian.** Every action goes through a policy engine: confirmation before sending, publishing or deleting; Touch ID for anything financial; protection against prompt injection; a tamper-evident log; an encrypted database.
- **Your models, your choice.** Works 100 % locally with small models (llama.cpp), or with the online provider you pick (Anthropic, OpenAI, OpenRouter and others) using your own key. Each source can be kept local only.
- **Extensible.** Modules (Bô) add tools, including any MCP server, with their permissions checked by Legba.

## Screenshots

| Memory | Settings |
|---|---|
| <img src="docs/assets/memory-graph.png" alt="The memory graph: people, projects, places and moments around you"> | <img src="docs/assets/settings.png" alt="Ifa's settings, General tab"> |

<img src="docs/assets/orb-states.png" alt="Ifa's orb in its states: sleeping, listening, thinking, consulting its memory, acting, waiting for confirmation, speaking" width="100%">

The interface is in French for now.

## Status

Ifa is in active development.

- **macOS** is the first platform. **Windows** is in progress, **Linux** will follow.
- There is **no downloadable release yet**: today, Ifa is built from source.

## Quick start (developers)

You need Node.js 22, pnpm 10, Rust stable and cmake (`brew install cmake`).

```sh
git clone https://github.com/osessi/ifa.git && cd ifa
pnpm install
node scripts/fetch-models.mjs --sherpa-libs
pnpm build
pnpm test && cargo test --workspace
```

Speech models, local language models and platform details are covered in [docs/building.md](docs/building.md).

## Architecture

| Part | Technology | Role |
|---|---|---|
| Core | Rust, Tauri 2 (`apps/desktop/src-tauri`, `crates/*`) | Audio, voice, screen control, dictation, encrypted vault |
| Brain | Node.js, TypeScript (`apps/brain`) | Agent loop, model routing, memory, Legba |
| Interface | React, Three.js (`apps/desktop/src`) | Orb, panel, memory graph, settings |
| Protocol | TypeScript (`packages/protocol`) | Messages between the core and the brain |

The full design is described in [docs/specs/2026-10-19-ifa-design.md](docs/specs/2026-10-19-ifa-design.md).

## Contributing

Contributions are welcome: bug reports, ideas, documentation and code. Start with [CONTRIBUTING.md](CONTRIBUTING.md), and look for issues labelled [`good first issue`](https://github.com/osessi/ifa/labels/good%20first%20issue).

Please read the [Code of Conduct](CODE_OF_CONDUCT.md). To report a security issue, see [SECURITY.md](SECURITY.md).

## License

Ifa is licensed under the [Apache License 2.0](LICENSE). It includes code adapted from MIT-licensed projects; see [NOTICE](NOTICE) and [docs/third-party-origins.md](docs/third-party-origins.md).

Created by [Sêssi](https://github.com/osessi).
