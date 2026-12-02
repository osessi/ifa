<div align="center">

# Ifa

**Un assistant IA de bureau qui fonctionne en local. Son univers, visuel comme conceptuel, s'inspire de la culture vodun du Bénin.**

<sub>A local-first desktop AI assistant. Its world, visual and conceptual, is inspired by the Vodun culture of Benin.<br>Alɔdómɛtɔ́ AI tavo jí tɔn e nɔ w'azɔ̌ ɖò xá ɔ mɛ é ɖé. Vodun sín aca Benin tɔn wɛ sɔ́ ayi ɖó jǐ tɔn ɖò nǔ e è nɔ mɔ lɛ é kpo nǔ e è nɔ lin lɛ é kpo mɛ.</sub>

[![CI](https://github.com/osessi/ifa/actions/workflows/ci.yml/badge.svg)](https://github.com/osessi/ifa/actions/workflows/ci.yml)
[![Licence : Apache-2.0](https://img.shields.io/badge/licence-Apache--2.0-blue.svg)](LICENSE)

[English](README.md) · **Français** · [Fɔ̀ngbè](README.fon.md)

<img src="docs/assets/demo.gif" alt="Ifa guided demo" width="100%">

</div>

Ifa vit sur votre ordinateur sous la forme d'un orbe animé. Vous l'appelez par son nom, vous lui parlez ou vous lui écrivez, et il **agit** : il ouvre vos fichiers et vos applications, utilise votre vrai navigateur, lit vos messages, vous rappelle ce qu'il faut faire et se souvient de ce que vous avez fait. Tout ce qui peut tourner sur votre machine tourne sur votre machine.

Son nom, sa voix et son apparence viennent du **Fa**, le système de divination du peuple fon du Bénin. Legba garde chaque action, Aido-Hwedo porte votre mémoire. Ce n'est pas un habillage : c'est l'âme du projet.

## Pourquoi Ifa

Beaucoup de projets font une partie de tout cela : agir sur l'ordinateur, piloter le navigateur, se souvenir, écouter en local. Ifa les réunit dans un seul assistant digne de confiance, avec une sécurité sérieuse, une vraie identité et le niveau de finition d'une application grand public.

## Fonctionnalités

- **La voix d'abord.** Ses propres mots d'éveil (« Ifa », « Hé Fa »), une reconnaissance vocale sur votre machine (whisper.cpp), et il n'obéit qu'à *votre* voix grâce à une empreinte vocale. Dites « Fa, stop » pour l'interrompre à tout moment.
- **Il agit comme un humain.** Ifa utilise n'importe quelle application ou n'importe quel site comme vous le feriez : il regarde l'écran au moment de l'action seulement, clique, tape et vérifie le résultat. Aucune extension, aucun connecteur par service.
- **La dictée partout.** Maintenez une touche, parlez, et le texte est collé dans l'application que vous utilisez.
- **Les comptes rendus de réunion.** Il enregistre vos appels et vos réunions, sépare les voix et les transcrit en local.
- **Un deuxième cerveau.** Une mémoire datée de vos conversations, de vos actions et de votre activité, où l'on cherche par le sens (« qu'est-ce que j'ai fait mardi ? ») et que l'on explore comme une constellation interactive.
- **Le quotidien.** Rappels, tâches, un court récapitulatif du matin de ce qui compte, et des annonces en direct qui savent se taire au bon moment.
- **Plusieurs façons de l'appeler.** La voix, le texte, des raccourcis clavier, des horaires, des événements, et même des tapotements sur votre bureau.
- **Legba, le gardien.** Chaque action passe par un moteur de règles : confirmation avant d'envoyer, de publier ou de supprimer ; Touch ID pour tout ce qui touche à l'argent ; protection contre l'injection de consignes ; un journal infalsifiable ; une base de données chiffrée.
- **Vos modèles, votre choix.** Il fonctionne 100 % en local avec de petits modèles (llama.cpp), ou avec le fournisseur en ligne de votre choix (Anthropic, OpenAI, OpenRouter et d'autres) avec votre propre clé. Chaque source peut rester strictement locale.
- **Extensible.** Les modules (Bô) ajoutent des outils, y compris n'importe quel serveur MCP, avec des permissions contrôlées par Legba.

## Captures d'écran

| Mémoire | Réglages |
|---|---|
| <img src="docs/assets/memory-graph.png" alt="Le graphe de la mémoire : personnes, projets, lieux et moments autour de vous"> | <img src="docs/assets/settings.png" alt="Les réglages d'Ifa, onglet Général"> |

<img src="docs/assets/orb-states.png" alt="L'orbe d'Ifa dans ses états : au repos, à l'écoute, réfléchit, consulte sa mémoire, agit, attend votre confirmation, parle" width="100%">

## État du projet

Ifa est en développement actif.

- **macOS** est la première plateforme. **Windows** est en cours, **Linux** suivra.
- Il n'existe **pas encore de version à télécharger** : aujourd'hui, Ifa se compile depuis les sources.

## Démarrage rapide (développeurs)

Il vous faut Node.js 22, pnpm 10, Rust stable et cmake (`brew install cmake`).

```sh
git clone https://github.com/osessi/ifa.git && cd ifa
pnpm install
node scripts/fetch-models.mjs --sherpa-libs
pnpm build
pnpm test && cargo test --workspace
```

Les modèles vocaux, les modèles de langage locaux et les détails par plateforme sont décrits dans [docs/building.md](docs/building.md).

## Architecture

| Partie | Technologie | Rôle |
|---|---|---|
| Noyau | Rust, Tauri 2 (`apps/desktop/src-tauri`, `crates/*`) | Audio, voix, pilotage de l'écran, dictée, coffre chiffré |
| Cerveau | Node.js, TypeScript (`apps/brain`) | Boucle de l'agent, choix des modèles, mémoire, Legba |
| Interface | React, Three.js (`apps/desktop/src`) | Orbe, panneau, graphe de la mémoire, réglages |
| Protocole | TypeScript (`packages/protocol`) | Messages entre le noyau et le cerveau |

La conception complète est décrite dans [docs/specs/2026-10-19-ifa-design.md](docs/specs/2026-10-19-ifa-design.md) (en anglais).

## Contribuer

Les contributions sont les bienvenues : signalements de bugs, idées, documentation et code. Commencez par [CONTRIBUTING.md](CONTRIBUTING.md) (en anglais), et regardez les issues marquées [`good first issue`](https://github.com/osessi/ifa/labels/good%20first%20issue).

Merci de lire le [code de conduite](CODE_OF_CONDUCT.md). Pour signaler un problème de sécurité, voir [SECURITY.md](SECURITY.md).

## Licence

Ifa est distribué sous [licence Apache 2.0](LICENSE). Il contient du code adapté de projets sous licence MIT ; voir [NOTICE](NOTICE) et [docs/third-party-origins.md](docs/third-party-origins.md).

Créé par [Sêssi](https://github.com/osessi).
