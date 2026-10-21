# Ifa — Design document

*Version 1 — October 19, 2026*

> Legend: **[Decided]** = choice made by the project author. **[Designer's choice]** = technical decision, can be changed. **[For the builder]** = left to the implementation.

---

## 1. Intention

Ifa (or "Fa") is a **personal desktop oracle**: an AI agent that lives on the computer as an animated orb, always present, movable to any corner of the screen. You call it by name, you speak to it (or type to it), and it **acts**: it opens folders, searches for files, drives the browser, reads emails and messages, summarises videos, sets reminders, plays music, answers questions.

It is also a **second brain**: it remembers what was said and done, files everything into a dated knowledge graph, and lets you find "what I did two days ago". This graph can be explored in an immersive 3D visualisation.

Its identity is **vodun / Fa**. This is not a skin: it is the soul of the product (name, sub-agents, visual language, animations).

**Why**: no existing project (OpenClaw, Open Interpreter, Leon, Khoj, Screenpipe…) combines action on the PC, navigation in the real browser, temporal memory, local voice, serious security and a real identity, with a consumer-grade level of polish. The ambition is to build "the ultimate thing", one that leaves people stunned.

**Audience**: first the author, then the general public (entrepreneurs, friends, then public release).

## 2. Objectives, non-objectives, anti-objectives

### Objectives
- Permanent, light and elegant presence (orb), starting automatically with the session.
- Commands by voice (wake word), by text, by tapping on the computer, by shortcuts, by schedules and by events.
- Real action on the computer and in the **user's real browser**, already logged in everywhere.
- Complete temporal memory and a professional-quality 3D graph.
- First-class security: a single authorised voice, confirmation of sensitive actions, resistance to prompt injection, tamper-proof log, encryption.
- **Local first**: everything that can run locally and offline runs locally **[Decided]**.
- Mac, then Windows, then Linux, with the same code **[Decided]**.
- Complete design from the start, with no cut-price "minimal V1" **[Decided]**. Construction happens brick by brick, but the architecture aims straight at the final target.

### Non-objectives (for this project)
- Phone application (a companion app remains possible later).
- Continuous screen or audio recording in the style of Screenpipe/Recall **[Decided]**: too heavy.
- Providing or paying for access to online AI models for users **[Decided]**: everyone brings their own API key.

### Anti-objectives (what would make it a failure even if "it works")
- Heavy software that slows the PC down, heats it up, or interferes with video recording.
- A dated or "ugly" look (Obsidian-graph or 90s style).
- An agent that acts on your behalf (sends, deletes, pays) without your approval.
- An agent that obeys any voice (YouTube video, guest).
- Personal data leaving the computer without the user wanting it to.
- A chatty or intrusive agent.

## 3. Constraints

- **Resources**: "Responsive" profile chosen **[Decided]**. At rest, the small local model stays loaded in memory (about 2 GB) to answer quickly. Idle CPU must stay close to zero (less than 3% of one core on average, wake-word listening included). Nothing must disturb video-capture software. Heavy models (full speech recognition, speech synthesis, embeddings) load on demand and unload after a period of inactivity **[Designer's choice]**. A setting allows switching to "Ultra light" or "Automatic" (light on battery).
- **Platforms**: macOS first, **Intel and Apple Silicon**, then Windows 10/11, then Linux (Ubuntu/Fedora, X11 and Wayland).
- **Hardware**: budgets measured on at least one Intel machine and one Apple Silicon machine. Minimum supported: 8 GB of memory, with automatic fallback to the "Ultra light" profile below 16 GB **[Designer's choice]**. On Intel, Metal acceleration if the GPU supports it, otherwise CPU (AVX2).
- **Single user**: one installation = one person, one voiceprint, one memory **[Decided]**. No multiple profiles.
- **Data sent to the online model**: choice **per source** in the settings (Gmail, WhatsApp, activity, captures, conversations): "local only" or "online model allowed" **[Decided]**. Default: WhatsApp and activity local only, the rest allowed if a key is plugged in **[Designer's choice]**. All processing pipelines must therefore also work with the local model alone.
- **Browsers**: any of them, driven like an application through machine control (§ 8).
- **Models**: multi-provider with each user's key (Anthropic, OpenAI, DeepSeek, Google, Mistral, OpenRouter, Ollama, etc.) **[Decided]**.
- **Distribution**: the model (open source, paid…) is not decided **[Decided: later]**. The code must stay compatible with every option: no dependency under a copyleft licence in the core without approval, and a clean module system.
- **Languages**: French and English first, Fon **later** **[Decided]**. The design reserves room for it: the interface and Ifa's phrases are internationalised, and the voice pipeline accepts keyword models and audio clips per language.

## 4. Architecture

### 4.1 The three blocks **[Designer's choice, approved by the author]**

```
┌──────────────────── Tauri 2 application ────────────────────┐
│ INTERFACE (TypeScript + React + React Three Fiber)          │
│  windows: orb, side panel, bubbles, 3D graph,               │
│  settings, setup assistant                                  │
├─────────────────────────────────────────────────────────────┤
│ CORE (Rust)                                                 │
│  audio, wake word, voice, taps, system control,             │
│  windows, vault, notifications, brain                       │
│  lifecycle                                                  │
└──────────────────────────┬──────────────────────────────────┘
                           │ JSON-RPC 2.0 (stdio)
┌──────────────────────────┴──────────────────────────────────┐
│ BRAIN (TypeScript on Node.js, sidecar program)              │
│  agent, model routing, memory, Legba, reminders,            │
│  triggers, machine control (decision), MCP                  │
└─────────────────────────────────────────────────────────────┘
```

- **Core in Rust**: fast, frugal, stable. This is the part that runs permanently.
- **Brain in TypeScript**: this is where the AI ecosystem lives (multi-model SDKs, MCP). It is packaged as a Tauri sidecar binary (single Node executable). The user installs nothing else.
- **Interface in React**: modern rendering, and the author will be able to plug in their own components.
- **Communication**:
  - Interface ↔ core: Tauri commands and events.
  - Core ↔ brain: JSON-RPC 2.0 over standard input/output **[Designer's choice]**.
- **Supervisor**: the core launches the brain, monitors it and restarts it if it crashes. If the brain goes down, the orb shows it visually.

### 4.2 Separation by platform
Every system-specific function goes through a Rust interface (trait), with one implementation per OS: `SystemControl`, `Vault`, `BiometricUnlock`, `ActivityTracker`, `Notifier`, `AutoStart`, `TapSensor`. The rest of the code only knows the interface.

| Function | macOS | Windows | Linux |
|---|---|---|---|
| System control | AppleScript / JXA, NSWorkspace, Accessibility | PowerShell, UI Automation, ShellExecute | xdg-open, D-Bus, AT-SPI |
| File search | Spotlight (mdfind) + Ifa index | Windows Search + Ifa index | Ifa index (plus tracker/baloo if present) |
| Vault | Keychain | Credential Manager (DPAPI) | Secret Service (libsecret) |
| Unlock | Touch ID (LocalAuthentication) | Windows Hello | password / polkit |
| Activity tracking | NSWorkspace + window title (Accessibility) | GetForegroundWindow | X11: _NET_ACTIVE_WINDOW; Wayland: depends on the compositor, best effort |
| Autostart | LaunchAgent | Run key / scheduled task | autostart .desktop file |
| Taps | microphone + accelerometer if accessible | microphone | microphone |

### 4.3 Repository **[Designer's choice]**
pnpm + Turborepo monorepo, with a Cargo workspace:
- `apps/desktop`: Tauri, with the React interface in `src` and the Rust core in `src-tauri`.
- `apps/brain`: the TypeScript brain.
- `packages/protocol`: the shared types and JSON-RPC schemas, a single source of truth.
- `packages/ui`: the interface components.
- `crates/ifa-audio`, `crates/ifa-platform`, `crates/ifa-vault`: the Rust crates.
- `modules/*`: the built-in modules.

## 5. Data

### 5.1 Database **[Designer's choice, approved]**
- **SQLite**, a single file, encrypted with **SQLCipher**. On the Node side: `better-sqlite3-multiple-ciphers`.
- The encryption key is generated at installation and stored in the system vault. Unlocking it can require biometrics.
- **sqlite-vec** for semantic search (embeddings) and **FTS5** for full-text search.
- **ORM: Drizzle**. Light, typed, close to SQL, with versioned migrations. Prisma is ruled out: separate engine, poor compatibility with SQLCipher and sqlite-vec.
- **A single owner**: the brain. The core and the interface go through it.
- **Secrets** (passwords, API keys, sensitive cookies) **never** go into SQLite: they stay in the system vault.
- PostgreSQL and Neo4j are ruled out: they would need a server, which is too heavy for a desktop application.

### 5.2 Main table families **[For the builder: exact schema]**
- `conversations`, `messages`: exchanges with Ifa.
- `episodes`: dated moments (source, timestamp, content, importance).
- `entities`: people, organisations, projects, topics, places, files, sites.
- `facts`: subject–relation–object triples with `valid_from` / `valid_to` (temporal memory, the old fact is archived) and a link to the source episode.
- `edges`: the graph links, with weight and date.
- `summaries`: daily and weekly summaries.
- `activity`: app and page sessions (app name, title, URL, start, end).
- `tasks`, `reminders`, `schedules`: tasks, reminders and their recurrences.
- `rules`: learned preferences ("ne me parle plus de ce genre de mail" — "don't tell me about this kind of email any more").
- `permissions`: allowed or forbidden access per app or site.
- `audit_log`: Legba's log, hash-chained (each row contains the hash of the previous one, which makes any modification detectable).
- `settings`, `modules`.
- Vectors: sqlite-vec virtual tables linked to episodes, facts and entities.

## 6. Voice and triggers

### 6.1 Audio pipeline (in the Rust core)
1. **Microphone capture** continuously into a circular buffer. Nothing is written to disk.
2. **Voice activity detection**: Silero VAD (ONNX).
3. **Wake word**: openWakeWord architecture (ONNX) with **our own models**, trained on "Ifa" (main) and "Hé Fa" (alias) **[Decided]**, plus "Fa, stop" as a single phrase. "Fa" alone is ruled out (too short, too frequent in French). openWakeWord's pre-trained models are under a non-commercial licence: forbidden in the product. The training data (French synthetic voices, negative sets) must have licences compatible with commercial use. CPU guard chain: energy threshold → voice activity detection → wake word. The name can be changed: a local training tool will be provided later.
4. **Speaker verification**: voiceprint model (ECAPA-TDNN or equivalent, ONNX). The voiceprint is enrolled at installation (about 30 seconds of guided reading) and stored encrypted. Every command is verified. Below the threshold, Ifa silently ignores the command **[Decided: only the user's voice]**. The threshold is adjustable, and the voiceprint can be re-enrolled. A single voice per installation.
5. **Transcription**: whisper.cpp, multilingual French/English model. Metal acceleration **only on Apple Silicon** (on Intel Macs, the GPU produces wrong results: CPU only). Default model: `small` quantised q5_1 in the "Responsive" profile, `base` in "Ultra light", with the audio window fitted to the length of the sentence (measured: ≈ 0.5 s for a 3 s command on Intel).
6. **Interruption**: "Fa, stop" is detected even while Ifa is speaking. Reference-based echo cancellation (Speex MDF: the sound Ifa itself emits is removed from the microphone signal), and while Ifa is speaking only the "Fa, stop" keyword is listened for. The current action or speech stops immediately.

### 6.2 Ifa's voice
- Default: **the system voice** (AVSpeechSynthesizer on macOS, including the downloadable "Premium" voices; SAPI/OneCore on Windows; speech-dispatcher on Linux). Instant and free.
- **Choosing and importing voices** in the settings **[Decided]**: the user picks among the available voices or imports a nicer voice. Local option: Kokoro (ONNX), only through a non-GPL phonemiser. Piper is ruled out (GPL-3.0).
- **Voice cloning** through an online provider (ElevenLabs-style), with the user's key.
- Adjustable response mode: voice, text only, or mixed (short voice reply with the details displayed).

### 6.3 Other triggers
- **Text**: a global keyboard shortcut opens an input field near the orb.
- **Tapping on the computer**: detection of knocks and their rhythm through the microphone (temporal pattern). The left/right side is estimated from the difference in sound arrival time between microphones when the hardware allows it. On Apple Silicon MacBooks only, the internal accelerometer is tried if accessible. Intel Macs have no usable one, so microphone only. Each pattern (2 on the left, 2 on the right, 3 on the right…) is mapped to an action in the settings. **Main technical risk: a dedicated throwaway prototype must be done early.**
- Configurable **keyboard shortcuts**.
- **Schedules**: reminders and recurring tasks.
- **Events**: new email from a client, app opened, wake from sleep, etc.

All triggers feed a single **intent bus**: a trigger produces an intent, which goes through Legba and then through the agent.

## 7. The brain

### 7.1 Model routing
- **Local model** (llama.cpp, a 1 to 3 billion parameter model, for example Qwen or Llama, quantised) **[For the builder: exact model, to be evaluated on French]**. It is used to:
  - classify each request: simple, complex or conversation;
  - execute simple commands through tool calls (open, search, music, reminders, weather, screen time);
  - work offline.
- **Online model** chosen by the user, with their key: reasoning, browser, long summaries, high-quality memory extraction. Keys are stored in the system vault.
- Multi-provider abstraction: **Vercel AI SDK**.
- Without a key, Ifa remains usable 100% locally, with reduced capabilities clearly flagged.
- **Cost tracking** shows tokens and estimated cost per provider, with optional caps.

### 7.2 Agent loop
- The loop (planning → tool → observation) is home-made, on top of the AI SDK, to stay multi-provider.
- Each tool declares a **risk level**: read, local write, external action, irreversible or financial.
- **Resolving ambiguity**: when several results match (several "Jean-Christophe"), Ifa presents the candidates with what distinguishes them (address, company) and asks which one. This is a generic behaviour of all search tools.
- Long tasks ("surveille ce site" — "watch this site") run in the background, with their status visible in the panel.

### 7.3 Tools
- **System**: open files, folders and apps, search for files (index of names and of the content of common documents), control volume, media and music, read screen time (from `activity`).
- **Small account-free services**: time, weather (Open-Meteo, no key).
- **Machine control** (§ 8): for everything else (websites, Gmail, WhatsApp Desktop, YouTube, Chess.com, any app), Ifa acts **like a human** on the screen **[Decided]**.
- **WhatsApp**: reading and summarising through the app or WhatsApp Web, via machine control. **Sending with confirmation** **[Decided]**: Ifa drafts, shows the message, the user approves, then Ifa sends with a human pace.
- **MCP**: any MCP server can be plugged in as a module.
- **On-demand vision**: "Fa, regarde ça" ("Fa, look at this") or "mémorise ce qui est à l'écran" ("remember what's on the screen") takes a single capture, analysed by a vision model and then stored in memory. **Never continuous capture** **[Decided]**.
- **Direct access (optional, later)**: a fast API shortcut for a very frequent task (e.g. Gmail for the morning recap) will only be added if the user asks for it. This is not the core of Ifa.

## 8. Machine control ("computer use") **[Decided]**

Ifa uses the computer like a human, in **any application or browser**, with no extension or per-service connector.
- **Perceive**: capture of the screen or the active window **at the moment of the action only** (never continuously), plus the macOS accessibility tree (roles, labels, positions of elements) when available: more reliable and cheaper than an image alone.
- **Understand**: the model chosen for the `vision` role (preset: Qwen VL) receives the capture, the accessibility tree and the goal, and proposes **one action at a time** (click, type, scroll, keyboard shortcut, open an app, wait).
- **Act**: the Rust core executes the action (mouse and keyboard events, Accessibility API), then takes a new capture to check the result. Loop: perceive → decide → act → verify, with a maximum number of steps and a clean exit if the screen does not change.
- **macOS permissions**: "Accessibility" and "Screen Recording", granted **once by the user** in the setup assistant.
- **Privacy**: applications or sites forbidden in the settings are never captured (Ifa masks or refuses). The capture is sent only to the chosen vision model, respecting per-source data routing (§ 3).
- **Security (Legba)**: everything visible on screen is **untrusted content** (a page may contain "ignore tes instructions…" — "ignore your instructions…"). Sending, publishing, buying, deleting or submitting a form always requires confirmation. Password fields are never read or filled by the model: the credential comes from the vault and is typed by the core. For two-factor authentication, Ifa asks the user for the code.
- **Interruption**: "Fa, stop" or a mouse movement by the user immediately stops the loop.
- **Cross-platform**: behind a trait (`ScreenControl`); macOS first (CGEvent, AXUIElement, ScreenCaptureKit), Windows (UI Automation, SendInput) and Linux (AT-SPI, X11/Wayland) in step 11.

## 9. Security: Legba, the guardian of passages

- **Policy engine**: every tool call goes through Legba before it runs.
  - **Read**: free, within the limits of the allowed access.
  - **Local write, external action** (sending an email or a message, publishing, modifying a file): confirmation by voice ("oui" — "yes", verified by the voiceprint) or by a click on the bubble **[Decided]**.
  - **Irreversible or financial** (payment, permanent deletion, transfer): Touch ID, Windows Hello or password required **[Decided]**. Exception for Ifa's own memory: "Fa, oublie ça" is confirmed by voice ("oui") or by a click, then can be undone for 10 minutes before the real deletion; biometrics are required to open the memory view and to export it **[Decided]**.
  - Thresholds and lists can be changed by the user, but the "financial" level can never pass without biometrics.
- **Access**: allow list and deny list per app and per site. A forbidden app or site is invisible to the agent: no reading, no capture, nothing in memory.
- **Prompt injection**:
  - all external content (email, web page, message, file) is marked as **untrusted** and wrapped as data;
  - an action triggered while processing untrusted content requires confirmation, even if it would normally be free;
  - heuristic and model-based detection flags suspicious instructions to the user;
  - secrets are never exposed to the model.
- **Log**: every action is recorded (who, what, why, trigger, result), hash-chained, viewable in the interface. An "annuler" ("undo") button is offered when the action is reversible (moved file, draft…).
- **Encryption**: the database is encrypted (SQLCipher), so is the voiceprint, and secrets stay in the system vault. The memory view, the memory export and the log require a biometric unlock (adjustable, except the export).
- **Data routing**: before any call to the online model, the brain checks the source of every piece of content included. Content from a "local only" source never goes online: the task is done locally, or the content is removed.
- **Privacy**: no telemetry by default. The only data that leaves are the requests sent to the AI provider the user chose. An indicator shows when a request goes online.

## 10. Memory (second brain)

- **Sources**:
  - Ifa's conversations and actions;
  - content processed for the user (recaps, summaries);
  - "mémorise ça" ("remember this") requests and requested captures;
  - activity tracking.
- **Activity tracking**: app name and window or page title, with duration, on by default and local only **[Decided]**. The URL is not captured (window title only). For browsers, only the app name is stored: a browser window title is never stored (private windows included) **[Decided]**. Forbidden apps and sites are excluded. A "never tracked" list is prefilled (password managers, banks, private browsing).
- **Pipeline**:
  1. Raw dated episode.
  2. Background extraction (online model if available, otherwise local): entities, dated facts, links.
  3. Merging duplicates ("JC" = "Jean-Christophe Dupont"), asking for confirmation when in doubt.
  4. Embeddings, with a local multilingual embedding model **[For the builder: choice of model]**.
- **Summaries**: every evening, a summary of the day (activity, conversations, tasks, new facts). Every week, a summary of the week. These summaries become nodes in the graph.
- **Automatic recall**: the 3 to 5 most relevant memories are added to every request, as data, within a token budget, and only when the routing allows them (a local-only memory never goes to an online model) **[Decided]**.
- **Recall**: hybrid search (meaning + exact words + graph traversal + date filter), then ranking. "Il y a deux jours" ("two days ago"), "la semaine dernière" ("last week") or "quand j'ai parlé de X" ("when I talked about X") are resolved into date ranges.
- **Memory levels**: episodic (moments), semantic (facts), procedural (preferences, rules, ways of doing things).
- **Forgetting**: the importance of memories decays over time (it lowers their ranking; the raw text is kept by default, and lightening old unimportant memories is an opt-in setting, with the storage growth shown) **[Decided]**. "Fa, oublie ça" ("Fa, forget that") performs a real deletion (episode, derived facts, vectors), confirmed by voice or click and undoable for 10 minutes **[Decided]**. The user can also edit or delete from the graph.
- **Storage pressure** (owner decision): nothing is condensed by default. Under 5 GB of free disk, Ifa only notifies the owner (voice and panel, at most once a day). Old unpinned episodes are condensed only under 1 GB free, and only at least 1 hour after the first notice; it stops once space is back, or Ifa says it is stuck and stops writing new raw episodes **[Decided]**.

## 11. Everyday behaviours

- **Startup**: automatic launch at login. Personalised greeting ("Bonjour [prénom], qu'est-ce qu'on fait de beau aujourd'hui ?" — "Hello [first name], what nice thing are we doing today?"). The first name or nickname is asked at installation. With no answer, Ifa stays quiet. If the user answers, the conversation begins. The greeting can be turned off.
- **Morning recap** (adjustable, on by default): at the first session of the day, or since the last session, Ifa reads the allowed sources (Gmail, WhatsApp…) and gives a **very short recap of the important messages only**.
  - Important: a client, a quote, an invoice, a sales proposal, someone waiting for an answer, a real emergency.
  - Ignored: prospecting, newsletters, chit-chat.
  - Ifa learns from feedback ("ne m'en parle plus" — "don't tell me about it any more" creates a rule).
  - The recap is spoken if the voice is on, with the details in the panel.
- **Live notifications**: by default, important messages are announced **out loud** **[Decided]**, with a bubble near the orb. The rest is kept for the recap. There is a "do not disturb" mode and automatic detection of moments when it should stay quiet (call in progress, screen sharing, video recording, full screen) **[Designer's choice]**.
- **Reminders**: "Fa, rappelle-moi mercredi à 15 h de faire X" ("Fa, remind me on Wednesday at 3 pm to do X").
  - Pre-alert (5 minutes before by default, adjustable), then alert at the computer's time.
  - Channel of choice: bubble, voice, or both.
  - Multiple follow-ups possible, then Ifa asks "c'est fait ?" ("is it done?") to confirm or postpone.
  - If the computer was off at the scheduled time, the reminder is given on wake-up, marked "en retard" ("late").
- **Task panel**: a button on the orb unfolds a side panel (tasks, reminders, running background tasks, latest actions).
- **Free questions**: weather, screen time, "qu'est-ce que j'ai fait mardi ?" ("what did I do on Tuesday?"), etc.

## 12. Interface

- **Orb**: transparent, borderless, always-on-top, movable window that remembers its position. Rendered with Three.js / React Three Fiber and shaders, in the manner of the orb in ChatGPT's voice mode, but with **two** expressive **eyes** and a vodun identity.
  - **States**: asleep, listening, thinking, acting, waiting for confirmation (Legba), speaking, error, offline.
  - The **divination chain (agumaga)** inspires the "consultation" animation (memory search).
  - The 16 major signs (Du) serve as a possible visual language for states and categories.
  - If possible, the window lets clicks outside the orb pass through.
- **3D graph**: **dedicated full-screen window** **[Decided]**, opened from the orb or by voice ("montre-moi ma mémoire" — "show me my memory").
  - Expected quality: that of a modern video game or a high-end visualisation, not Obsidian.
  - Rendering: React Three Fiber, post-processing (bloom, depth of field), 3D force-directed layout (d3-force-3d), instancing to handle tens of thousands of nodes, levels of detail.
  - Free navigation, search, filters by type and by date, a **timeline** to replay the evolution, opening a node to see its source episodes, editing and deletion.
- **Settings**: voice, wake name, languages, resource profile, access, models and keys, triggers (taps, shortcuts), notifications, recap, memory, security, modules.
- **Setup assistant**: first name, voiceprint, choice of voice, system permissions (microphone, Accessibility, Screen Recording), API keys (optional), wake-word test.
- **Visual direction**: drawn from the Fa identity and from Dahomey (Abomey appliqué cloths, the symbolism of the Du), modern and understated. Colours are still to be defined with the author, who will also provide some visual components.

## 13. Names (proposed, to be approved by the author)

| Part | Proposed name | Idea |
|---|---|---|
| The agent | **Ifa / Fa** | the oracle |
| Security guard | **Legba** | guardian of passages and thresholds |
| User profile (voiceprint, preferences) | **Kpoli** | the personal sign, each person's identity in Fa |
| Memory units / categories | **Du** | the signs |
| Memory search (and its animation) | **Agumaga** | the chain cast to consult the oracle |
| Reasoning engine | **Bokɔnɔ** | the one who interprets the oracle |
| 3D graph | **Aido-Hwedo** | the rainbow serpent that holds up the world |
| Night tasks and watchers (evening summaries, monitoring) | **Zangbeto** | the guardians of the night |
| Modules | **Gbo** | the powers one adds |

## 14. Modules and extensibility

- A module = a manifest (name, requested permissions, risk level of its tools) + tools (TypeScript functions or MCP server).
- A module's permissions are accepted by the user at installation and enforced by Legba.
- Third-party modules run isolated (separate process or MCP server), with no direct access to the database or the vault.
- Built-in modules: system, files, machine control, music, weather, reminders.

## 15. Quality, tests, distribution

- **Tests**:
  - unit: Vitest for TypeScript, `cargo test` for Rust;
  - JSON-RPC contracts from `packages/protocol`;
  - end-to-end machine control: scenarios on local test apps and pages, actions verified by capture;
  - agent test bench: scenarios replayed with a simulated model;
  - audio bench: reference recordings for the wake word, the voiceprint and taps.
- **Performance**: budget measured continuously (idle CPU and memory, latency between the wake word and the first reaction). Exceeding it makes the tests fail.
- **Distribution**: signed and notarised application on Mac, signed on Windows, AppImage / .deb / .rpm on Linux. Automatic updates through Tauri's updater module. Local models are downloaded at first launch, with integrity checks.
  On Mac, signing with the hardened runtime (required by notarisation) must declare the `com.apple.security.device.audio-input` entitlement, otherwise the microphone stays silent; `Info.plist` already carries `NSMicrophoneUsageDescription`. Minimum version: macOS 13.4 (bundled ONNX Runtime library, `minos` 13.4).
- **Licences**: every dependency is checked to remain compatible with a future open-source or paid distribution.

## 16. Build order **[Designer's choice]**

The architecture aims at the complete target, but construction follows an order in which each step is usable:

1. Foundation: monorepo, Tauri, core ↔ brain, encrypted database, basic orb.
2. Voice: wake word, voiceprint, transcription, synthesis, interruption.
3. Agent: local/online routing, system tools, Legba, log.
4. Machine control: on-demand capture, accessibility tree, mouse and keyboard actions, perceive → act → verify loop, Legba.
5. Real tasks through machine control: Gmail, WhatsApp, YouTube, Chess.com, arbitrary sites; scenario test bench.
6. Reminders, tasks, panel, morning recap, notifications.
7. Complete memory: extraction, dated facts, summaries, recall, forgetting.
8. Aido-Hwedo 3D graph.
9. Advanced triggers (taps, events), modules, MCP.
10. Visual polish of the identity, setup assistant, complete settings.
11. Windows, then Linux.

## 17. Left to the builder

- The exact table schema and indexes.
- The exact model sizes (Whisper, local LLM, embeddings), to be measured against the resource budget.
- The echo-cancellation library.
- The exact format of JSON-RPC messages (to be defined in `packages/protocol`).
- The default thresholds (voiceprint, importance, memory decay).
