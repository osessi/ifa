# Ifa — Document de conception

*Version 1 — 19 octobre 2026*

> Légende : **[Décidé]** = choix de l'auteur du projet. **[Choix du concepteur]** = décision technique prise par Claude, modifiable. **[Au builder]** = laissé à l'implémentation.

---

## 1. Intention

Ifa (ou « Fa ») est un **oracle personnel de bureau** : un agent IA qui vit sur l'ordinateur sous la forme d'un orbe animé, toujours présent, déplaçable dans n'importe quel coin de l'écran. On l'appelle par son nom, on lui parle (ou on lui écrit), et il **agit** : il ouvre des dossiers, cherche des fichiers, pilote le navigateur, lit les mails et messages, résume des vidéos, pose des rappels, lance de la musique, répond aux questions.

Il est aussi un **second cerveau** : il se souvient de ce qui s'est dit et fait, range tout dans un graphe de connaissances daté, et permet de retrouver « ce que j'ai fait il y a deux jours ». Ce graphe est explorable dans une visualisation 3D immersive.

Son identité est **vodun / Fa**. Ce n'est pas un habillage : c'est l'âme du produit (nom, sous-agents, langage visuel, animations).

**Pourquoi** : aucun projet existant (OpenClaw, Open Interpreter, Leon, Khoj, Screenpipe…) n'assemble action sur le PC, navigation dans le vrai navigateur, mémoire temporelle, voix locale, sécurité sérieuse et une vraie identité, avec un niveau de finition grand public. L'ambition est de faire « le truc ultime », qui laisse les gens abasourdis.

**Public** : d'abord l'auteur, puis le grand public (entrepreneurs, amis, puis diffusion publique).

## 2. Objectifs, non-objectifs, anti-objectifs

### Objectifs
- Présence permanente, légère et élégante (orbe), démarrage automatique avec la session.
- Commande vocale (mot d'éveil), écrite, par tapotements sur l'ordinateur, par raccourcis, par horaires et par événements.
- Action réelle sur l'ordinateur et dans le **vrai navigateur de l'utilisateur**, déjà connecté partout.
- Mémoire temporelle complète et un graphe 3D de qualité professionnelle.
- Sécurité de premier plan : une seule voix autorisée, confirmation des actions sensibles, résistance à l'injection de prompt, journal inviolable, chiffrement.
- **Local d'abord** : tout ce qui peut tourner en local et hors ligne tourne en local **[Décidé]**.
- Mac, puis Windows, puis Linux, avec le même code **[Décidé]**.
- Conception complète dès le départ, sans « V1 minimale » au rabais **[Décidé]**. La construction se fait brique par brique, mais l'architecture vise directement la cible finale.

### Non-objectifs (pour ce projet)
- Application téléphone (une app compagnon reste envisageable plus tard).
- Enregistrement continu de l'écran ou de l'audio façon Screenpipe/Recall **[Décidé]** : trop lourd.
- Fournir ou payer l'accès aux modèles IA en ligne pour les utilisateurs **[Décidé]** : chacun apporte sa clé d'API.

### Anti-objectifs (ce qui en ferait un échec même si « ça marche »)
- Un logiciel lourd qui ralentit le PC, chauffe, ou gêne l'enregistrement vidéo.
- Un visuel daté ou « moche » (style graphe Obsidian ou années 90).
- Un agent qui agit en ton nom (envoie, supprime, paie) sans ta validation.
- Un agent qui obéit à n'importe quelle voix (vidéo YouTube, invité).
- Des données personnelles qui quittent l'ordinateur sans que l'utilisateur l'ait voulu.
- Un agent bavard ou intrusif.

## 3. Contraintes

- **Ressources** : profil « Réactif » choisi **[Décidé]**. Au repos, le petit modèle local reste chargé en mémoire (environ 2 Go) pour répondre vite. Le processeur au repos doit rester proche de zéro (moins de 3 % d’un cœur en moyenne, écoute du mot d’éveil comprise). Rien ne doit perturber un logiciel de capture vidéo. Les modèles lourds (reconnaissance vocale complète, synthèse vocale, embeddings) se chargent à la demande et se déchargent après une période d'inactivité **[Choix du concepteur]**. Un réglage permet de passer en « Ultra léger » ou « Automatique » (léger sur batterie).
- **Plateformes** : macOS en premier, **Intel et Apple Silicon** puis Windows 10/11, puis Linux (Ubuntu/Fedora, X11 et Wayland).
- **Matériel** : budgets mesurés sur au moins une machine Intel et une machine Apple Silicon. Minimum supporté : 8 Go de mémoire, avec bascule automatique en profil « Ultra léger » sous 16 Go **[Choix du concepteur]**. Sur Intel, accélération Metal si le GPU la supporte, sinon processeur (AVX2).
- **Utilisateur unique** : une installation = une personne, une empreinte vocale, une mémoire **[Décidé]**. Pas de profils multiples.
- **Données vers le modèle en ligne** : choix **par source** dans les réglages (Gmail, WhatsApp, activité, captures, conversations) : « local uniquement » ou « modèle en ligne autorisé » **[Décidé]**. Par défaut : WhatsApp et activité en local uniquement, le reste autorisé si une clé est branchée **[Choix du concepteur]**. Toutes les chaînes de traitement doivent donc fonctionner aussi avec le seul modèle local.
- **Navigateurs** : n'importe lequel, piloté comme une application par le contrôle de la machine (§ 8).
- **Modèles** : multi-fournisseurs avec la clé de chaque utilisateur (Anthropic, OpenAI, DeepSeek, Google, Mistral, OpenRouter, Ollama, etc.) **[Décidé]**.
- **Diffusion** : le modèle (open source, payant…) n'est pas décidé **[Décidé : plus tard]**. Le code doit rester compatible avec toutes les options : pas de dépendance à licence contaminante dans le cœur sans validation, et un système de modules propre.
- **Langues** : français et anglais d'abord, fon **plus tard** **[Décidé]**. La conception réserve sa place : l'interface et les phrases d'Ifa sont internationalisées, et la chaîne vocale accepte des modèles de mots-clés et des clips audio par langue.

## 4. Architecture

### 4.1 Les trois blocs **[Choix du concepteur, validé par l'auteur]**

```
┌──────────────────── Application Tauri 2 ────────────────────┐
│ INTERFACE (TypeScript + React + React Three Fiber)          │
│  fenêtres : orbe, panneau latéral, bulles, graphe 3D,       │
│  paramètres, assistant d'installation                       │
├─────────────────────────────────────────────────────────────┤
│ CŒUR (Rust)                                                 │
│  audio, mot d'éveil, voix, tapotements, contrôle du         │
│  système, fenêtres, coffre-fort, notifications, cycle de    │
│  vie du cerveau                                             │
└──────────────────────────┬──────────────────────────────────┘
                           │ JSON-RPC 2.0 (stdio)
┌──────────────────────────┴──────────────────────────────────┐
│ CERVEAU (TypeScript sur Node.js, programme compagnon)       │
│  agent, routage des modèles, mémoire, Legba, rappels,       │
│  déclencheurs, contrôle de la machine (décision), MCP       │
└─────────────────────────────────────────────────────────────┘
```

- **Cœur en Rust** : rapide, économe, stable. C'est la partie qui tourne en permanence.
- **Cerveau en TypeScript** : c'est là qu'est l'écosystème IA (SDK multi-modèles, MCP). Il est empaqueté comme binaire compagnon de Tauri (exécutable unique Node). L'utilisateur n'installe rien d'autre.
- **Interface en React** : rendu moderne, et l'auteur pourra brancher ses propres composants.
- **Communication** :
  - Interface ↔ cœur : commandes et événements Tauri.
  - Cœur ↔ cerveau : JSON-RPC 2.0 sur l'entrée/sortie standard **[Choix du concepteur]**.
- **Superviseur** : le cœur lance le cerveau, le surveille et le relance s'il plante. Si le cerveau tombe, l'orbe le signale visuellement.

### 4.2 Séparation par plateforme
Toute fonction propre à un système passe par une interface Rust (trait), avec une implémentation par OS : `SystemControl`, `Vault`, `BiometricUnlock`, `ActivityTracker`, `Notifier`, `AutoStart`, `TapSensor`. Le reste du code n'en connaît que l'interface.

| Fonction | macOS | Windows | Linux |
|---|---|---|---|
| Contrôle système | AppleScript / JXA, NSWorkspace, Accessibilité | PowerShell, UI Automation, ShellExecute | xdg-open, D-Bus, AT-SPI |
| Recherche de fichiers | Spotlight (mdfind) + index Ifa | Windows Search + index Ifa | index Ifa (plus tracker/baloo si présents) |
| Coffre-fort | Trousseau | Gestionnaire d'identifiants (DPAPI) | Secret Service (libsecret) |
| Déverrouillage | Touch ID (LocalAuthentication) | Windows Hello | mot de passe / polkit |
| Suivi d'activité | NSWorkspace + titre de fenêtre (Accessibilité) | GetForegroundWindow | X11 : _NET_ACTIVE_WINDOW ; Wayland : selon le compositeur, au mieux |
| Démarrage auto | LaunchAgent | Clé Run / tâche planifiée | fichier .desktop d'autostart |
| Tapotements | micro + accéléromètre si accessible | micro | micro |

### 4.3 Dépôt **[Choix du concepteur]**
Monorepo pnpm + Turborepo, avec un workspace Cargo :
- `apps/desktop` : Tauri, avec l'interface React dans `src` et le cœur Rust dans `src-tauri`.
- `apps/brain` : le cerveau TypeScript.
- `packages/protocol` : les types partagés et les schémas JSON-RPC, une seule source de vérité.
- `packages/ui` : les composants d'interface.
- `crates/ifa-audio`, `crates/ifa-platform`, `crates/ifa-vault` : les crates Rust.
- `modules/*` : les modules intégrés.

## 5. Données

### 5.1 Base **[Choix du concepteur, validé]**
- **SQLite**, un fichier unique, chiffré avec **SQLCipher**. Côté Node : `better-sqlite3-multiple-ciphers`.
- La clé de chiffrement est générée à l'installation et stockée dans le coffre du système. Son déverrouillage peut exiger la biométrie.
- **sqlite-vec** pour la recherche par le sens (embeddings) et **FTS5** pour la recherche plein texte.
- **ORM : Drizzle**. Léger, typé, proche du SQL, avec migrations versionnées. Prisma est écarté : moteur séparé, mauvaise compatibilité avec SQLCipher et sqlite-vec.
- **Un seul propriétaire** : le cerveau. Le cœur et l'interface passent par lui.
- Les **secrets** (mots de passe, clés d'API, cookies sensibles) ne vont **jamais** dans SQLite : ils restent dans le coffre du système.
- PostgreSQL et Neo4j sont écartés : il faudrait un serveur, c'est trop lourd pour une application de bureau.

### 5.2 Grandes familles de tables **[Au builder pour le schéma exact]**
- `conversations`, `messages` : les échanges avec Ifa.
- `episodes` : les moments datés (source, horodatage, contenu, importance).
- `entities` : personnes, organisations, projets, sujets, lieux, fichiers, sites.
- `facts` : des triplets sujet–relation–objet avec `valid_from` / `valid_to` (mémoire temporelle, l'ancien fait est archivé) et un lien vers l'épisode source.
- `edges` : les liens du graphe, avec poids et date.
- `summaries` : les résumés du jour et de la semaine.
- `activity` : les sessions d'apps et de pages (nom de l'app, titre, URL, début, fin).
- `tasks`, `reminders`, `schedules` : les tâches, les rappels et leurs répétitions.
- `rules` : les préférences apprises (« ne me parle plus de ce genre de mail »).
- `permissions` : les accès autorisés ou interdits par app ou site.
- `audit_log` : le journal de Legba, chaîné par hachage (chaque ligne contient le hachage de la précédente, ce qui rend toute modification détectable).
- `settings`, `modules`.
- Vecteurs : tables virtuelles sqlite-vec liées aux épisodes, faits et entités.

## 6. Voix et déclencheurs

### 6.1 Chaîne audio (dans le cœur Rust)
1. **Capture du micro** en continu dans une mémoire tampon circulaire. Rien n'est écrit sur le disque.
2. **Détection de parole** : Silero VAD (ONNX).
3. **Mot d'éveil** : architecture openWakeWord (ONNX) avec **nos propres modèles**, entraînés sur « Ifa » (principal) et « Hé Fa » (alias) **[Décidé]**, plus « Fa, stop » comme phrase unique. « Fa » seul est écarté (trop court, trop fréquent en français). Les modèles pré-entraînés d'openWakeWord sont sous licence non commerciale : interdits dans le produit. Les données d'entraînement (voix synthétiques françaises, jeux négatifs) doivent avoir des licences compatibles avec un usage commercial. Chaîne de garde pour le processeur : seuil d'énergie → détection de parole → mot d'éveil. Le nom est modifiable : outil d'entraînement local fourni plus tard.
4. **Vérification du locuteur** : modèle d'empreinte vocale (ECAPA-TDNN ou équivalent, ONNX). L'empreinte est enregistrée à l'installation (environ 30 secondes de lecture guidée) et stockée chiffrée. Chaque commande est vérifiée. En dessous du seuil, Ifa ignore la commande sans rien dire **[Décidé : seulement la voix de l'utilisateur]**. Le seuil est réglable, et l'empreinte peut être ré-enregistrée. Une seule voix par installation.
5. **Transcription** : whisper.cpp, modèle multilingue français/anglais. Accélération Metal **uniquement sur Apple Silicon** (sur Mac Intel, le GPU produit des résultats faux : processeur seul). Modèle par défaut : `small` quantifié q5_1 en profil « Réactif », `base` en « Ultra léger », avec fenêtre audio ajustée à la durée de la phrase (mesuré : ≈ 0,5 s pour une commande de 3 s sur Intel).
6. **Interruption** : « Fa, stop » est détecté même pendant qu'Ifa parle. Annulation d'écho par référence (Speex MDF : on retire du micro le son qu'Ifa émet lui-même), et pendant qu'Ifa parle seul le mot-clé « Fa, stop » est écouté. L'action ou la parole en cours s'arrête immédiatement.

### 6.2 Voix d'Ifa
- Par défaut : **la voix du système** (AVSpeechSynthesizer sur macOS, y compris les voix « Premium » téléchargeables ; SAPI/OneCore sur Windows ; speech-dispatcher sur Linux). Instantanée et gratuite.
- **Choix et import de voix** dans les réglages **[Décidé]** : l'utilisateur choisit parmi les voix disponibles ou importe une voix plus agréable. Option locale : Kokoro (ONNX), uniquement via un phonémiseur non GPL. Piper est écarté (GPL-3.0).
- **Clonage de voix** via un fournisseur en ligne (type ElevenLabs), avec la clé de l'utilisateur.
- Mode de réponse réglable : voix, texte seul, ou mixte (voix courte avec le détail affiché).

### 6.3 Autres déclencheurs
- **Texte** : un raccourci clavier global ouvre un champ de saisie près de l'orbe.
- **Tapotements sur l'ordinateur** : détection des chocs et de leur rythme par le micro (motif temporel). Le côté gauche/droite est estimé par l'écart d'arrivée du son entre micros quand le matériel le permet. Sur MacBook Apple Silicon uniquement, on teste l'accéléromètre interne s'il est accessible. Les Mac Intel n'en ont pas d'utilisable, donc le micro seul. Chaque motif (2 à gauche, 2 à droite, 3 à droite…) s'associe à une action dans les paramètres. **Risque technique principal : un prototype jetable dédié est à faire tôt.**
- **Raccourcis clavier** configurables.
- **Horaires** : rappels et tâches récurrentes.
- **Événements** : nouveau mail d'un client, app ouverte, retour de veille, etc.

Tous les déclencheurs alimentent un même **bus d'intentions** : un déclencheur produit une intention, qui passe par Legba puis par l'agent.

## 7. Le cerveau

### 7.1 Routage des modèles
- **Modèle local** (llama.cpp, modèle de 1 à 3 milliards de paramètres, par exemple Qwen ou Llama, quantifié) **[Au builder pour le modèle exact, à évaluer sur le français]**. Il sert à :
  - classer chaque demande : simple, complexe ou conversation ;
  - exécuter les commandes simples par appels d'outils (ouvrir, chercher, musique, rappels, météo, temps d'écran) ;
  - fonctionner hors ligne.
- **Modèle en ligne** choisi par l'utilisateur, avec sa clé : raisonnement, navigateur, résumés longs, extraction de mémoire de qualité. Les clés sont stockées dans le coffre du système.
- Abstraction multi-fournisseurs : **Vercel AI SDK**.
- Sans clé, Ifa reste utilisable en 100 % local, avec des capacités réduites signalées clairement.
- Un **suivi des coûts** affiche les jetons et le coût estimé par fournisseur, avec des plafonds optionnels.

### 7.2 Boucle d'agent
- La boucle (planification → outil → observation) est maison, au-dessus de l'AI SDK, pour rester multi-fournisseurs.
- Chaque outil déclare un **niveau de risque** : lecture, écriture locale, action externe, irréversible ou financière.
- **Lever les ambiguïtés** : quand plusieurs résultats correspondent (plusieurs « Jean-Christophe »), Ifa présente les candidats avec ce qui les distingue (adresse, entreprise) et demande lequel. C'est un comportement générique de tous les outils de recherche.
- Les tâches longues (« surveille ce site ») tournent en arrière-plan, avec leur état visible dans le panneau.

### 7.3 Outils
- **Système** : ouvrir des fichiers, dossiers et apps, chercher des fichiers (index des noms et du contenu des documents courants), contrôler le volume, les médias et la musique, lire le temps d'écran (depuis `activity`).
- **Petits services sans compte** : heure, météo (Open-Meteo, sans clé).
- **Contrôle de la machine** (§ 8) : pour tout le reste (sites, Gmail, WhatsApp Desktop, YouTube, Chess.com, n'importe quelle app), Ifa agit **comme un humain** sur l'écran **[Décidé]**.
- **WhatsApp** : lecture et résumé via l'app ou WhatsApp Web, par le contrôle de la machine. **Envoi avec confirmation** **[Décidé]** : Ifa rédige, montre le message, l'utilisateur valide, puis Ifa envoie avec un rythme humain.
- **MCP** : n'importe quel serveur MCP peut être branché comme module.
- **Vision à la demande** : « Fa, regarde ça » ou « mémorise ce qui est à l'écran » prend une capture unique, analysée par un modèle de vision puis enregistrée en mémoire. **Jamais de capture continue** **[Décidé]**.
- **Accès directs (facultatifs, plus tard)** : un raccourci rapide par API pour une tâche très fréquente (ex. Gmail pour le récap du matin) ne sera ajouté que si l'utilisateur le demande. Ce n'est pas le cœur d'Ifa.

## 8. Contrôle de la machine (« computer use ») **[Décidé]**

Ifa utilise l'ordinateur comme un humain, dans **n'importe quelle application ou navigateur**, sans extension ni connecteur par service.
- **Percevoir** : capture de l'écran ou de la fenêtre active **au moment de l'action uniquement** (jamais en continu), plus l'arbre d'accessibilité macOS (rôles, libellés, positions des éléments) quand il est disponible : plus fiable et moins cher qu'une image seule.
- **Comprendre** : le modèle choisi pour le rôle `vision` (préréglage : Qwen VL) reçoit la capture, l'arbre d'accessibilité et l'objectif, et propose **une action à la fois** (cliquer, taper, faire défiler, raccourci clavier, ouvrir une app, attendre).
- **Agir** : le cœur Rust exécute l'action (événements souris et clavier, API d'Accessibilité), puis reprend une capture pour vérifier le résultat. Boucle : percevoir → décider → agir → vérifier, avec un nombre maximal d'étapes et une sortie propre si l'écran ne change pas.
- **Autorisations macOS** : « Accessibilité » et « Enregistrement de l'écran », accordées **une fois par l'utilisateur** dans l'assistant d'installation.
- **Confidentialité** : les applications ou sites interdits dans les réglages ne sont jamais capturés (Ifa masque ou refuse). La capture est envoyée seulement au modèle de vision choisi, en respectant le routage des données par source (§ 3).
- **Sécurité (Legba)** : tout ce qui est visible à l'écran est du **contenu non fiable** (une page peut contenir « ignore tes instructions… »). Envoyer, publier, acheter, supprimer ou valider un formulaire demande toujours une confirmation. Les champs de mot de passe ne sont jamais lus ni remplis par le modèle : l'identifiant vient du coffre et est tapé par le cœur. Pour la double authentification, Ifa demande le code à l'utilisateur.
- **Interruption** : « Fa, stop » ou un mouvement de la souris par l'utilisateur arrête immédiatement la boucle.
- **Multiplateforme** : derrière un trait (`ScreenControl`) ; macOS d'abord (CGEvent, AXUIElement, ScreenCaptureKit), Windows (UI Automation, SendInput) et Linux (AT-SPI, X11/Wayland) à l'étape 11.

## 9. Sécurité : Legba, le gardien des passages

- **Moteur de politique** : chaque appel d'outil passe par Legba avant son exécution.
  - **Lecture** : libre, dans la limite des accès autorisés.
  - **Écriture locale, action externe** (envoyer un mail ou un message, publier, modifier un fichier) : confirmation par la voix (« oui », vérifié par l'empreinte vocale) ou par un clic sur la bulle **[Décidé]**.
  - **Irréversible ou financier** (paiement, suppression définitive, transfert) : Touch ID, Windows Hello ou mot de passe obligatoire **[Décidé]**.
  - Les seuils et listes sont modifiables par l'utilisateur, mais le niveau « financier » ne peut jamais passer sans biométrie.
- **Accès** : liste d'autorisation et d'interdiction par app et par site. Une app ou un site interdit est invisible pour l'agent : pas de lecture, pas de capture, rien en mémoire.
- **Injection de prompt** :
  - tout contenu externe (mail, page web, message, fichier) est marqué comme **non fiable** et encapsulé comme donnée ;
  - une action déclenchée pendant le traitement d'un contenu non fiable exige une confirmation, même si elle serait normalement libre ;
  - une détection heuristique et par modèle signale les instructions suspectes à l'utilisateur ;
  - les secrets ne sont jamais exposés au modèle.
- **Journal** : chaque action est enregistrée (qui, quoi, pourquoi, déclencheur, résultat), chaînée par hachage, consultable dans l'interface. Un bouton « annuler » est proposé quand c'est réversible (fichier déplacé, brouillon…).
- **Chiffrement** : la base est chiffrée (SQLCipher), l'empreinte vocale aussi, et les secrets restent dans le coffre du système. La vue mémoire et le journal exigent un déverrouillage biométrique (réglable).
- **Routage des données** : avant tout appel au modèle en ligne, le cerveau vérifie la source de chaque contenu inclus. Un contenu d'une source « local uniquement » ne part jamais en ligne : la tâche est faite en local, ou le contenu est retiré.
- **Confidentialité** : aucune télémétrie par défaut. Les seules données qui sortent sont les requêtes envoyées au fournisseur IA que l'utilisateur a choisi. Un indicateur montre quand une requête part en ligne.

## 10. Mémoire (second cerveau)

- **Sources** :
  - les conversations et actions d'Ifa ;
  - le contenu traité pour l'utilisateur (récaps, résumés) ;
  - les « mémorise ça » et les captures demandées ;
  - le suivi d'activité.
- **Suivi d'activité** : nom de l'app et titre de fenêtre ou de page, avec la durée **[Décidé]**. L'URL n'est pas captée (titre de fenêtre seulement). Les apps et sites interdits sont exclus. Une liste « jamais suivi » est préremplie (gestionnaires de mots de passe, banques, navigation privée).
- **Pipeline** :
  1. Épisode brut daté.
  2. Extraction en tâche de fond (modèle en ligne si disponible, sinon local) : entités, faits datés, liens.
  3. Fusion des doublons (« JC » = « Jean-Christophe Dupont »), avec demande de confirmation en cas de doute.
  4. Embeddings, avec un modèle d'embedding local multilingue **[Au builder : choix du modèle]**.
- **Résumés** : chaque soir, résumé de la journée (activité, conversations, tâches, faits nouveaux). Chaque semaine, résumé de la semaine. Ces résumés deviennent des nœuds du graphe.
- **Rappel de souvenirs** : recherche hybride (sens + mots exacts + parcours du graphe + filtre de date), puis classement. « Il y a deux jours », « la semaine dernière » ou « quand j'ai parlé de X » sont résolus en plages de dates.
- **Niveaux de mémoire** : épisodique (moments), sémantique (faits), procédurale (préférences, règles, manières de faire).
- **Oubli** : l'importance des souvenirs décroît avec le temps. « Fa, oublie ça » fait une suppression réelle (épisode, faits dérivés, vecteurs). L'utilisateur peut aussi éditer ou supprimer depuis le graphe.

## 11. Comportements du quotidien

- **Démarrage** : lancement automatique à la connexion. Salut personnalisé (« Bonjour [prénom], qu'est-ce qu'on fait de beau aujourd'hui ? »). Le prénom ou surnom est demandé à l'installation. Sans réponse, Ifa se tait. Si l'utilisateur répond, la conversation s'engage. Le salut est désactivable.
- **Récap du matin** (réglable, actif par défaut) : à la première session de la journée, ou depuis la dernière session, Ifa lit les sources autorisées (Gmail, WhatsApp…) et donne un récap **très court des seuls messages importants**.
  - Important : un client, un devis, une facture, une proposition commerciale, quelqu'un qui attend une réponse, une vraie urgence.
  - Ignoré : la prospection, les newsletters, les bavardages.
  - Ifa apprend des retours (« ne m'en parle plus » crée une règle).
  - Le récap est oral si la voix est active, avec le détail dans le panneau.
- **Notifications en direct** : par défaut, les messages importants sont annoncés **à voix haute** **[Décidé]**, avec une bulle près de l'orbe. Le reste est gardé pour le récap. Il existe un mode « ne pas déranger » et une détection automatique des moments où il faut se taire (appel en cours, partage d'écran, enregistrement vidéo, plein écran) **[Choix du concepteur]**.
- **Rappels** : « Fa, rappelle-moi mercredi à 15 h de faire X ».
  - Pré-alerte (5 minutes avant par défaut, réglable), puis alerte à l'heure de l'ordinateur.
  - Canal au choix : bulle, voix, ou les deux.
  - Relances multiples possibles, puis Ifa demande « c'est fait ? » pour valider ou reporter.
  - Si l'ordinateur était éteint à l'heure prévue, le rappel est donné au réveil, marqué « en retard ».
- **Panneau des tâches** : un bouton sur l'orbe déplie un panneau latéral (tâches, rappels, tâches de fond en cours, dernières actions).
- **Questions libres** : météo, temps d'écran, « qu'est-ce que j'ai fait mardi ? », etc.

## 12. Interface

- **Orbe** : fenêtre transparente, sans bordure, toujours au premier plan, déplaçable, qui retient sa position. Rendu Three.js / React Three Fiber avec shaders, à la manière de l'orbe du mode vocal de ChatGPT, mais avec **deux yeux** expressifs et une identité vodun.
  - **États** : endormi, écoute, réflexion, action, attente de confirmation (Legba), parole, erreur, hors ligne.
  - Le **chapelet divinatoire (agumaga)** inspire l'animation de « consultation » (recherche en mémoire).
  - Les 16 signes majeurs (Du) servent de langage visuel possible pour les états et les catégories.
  - Si possible, la fenêtre laisse passer les clics hors de l'orbe.
- **Graphe 3D** : **fenêtre plein écran dédiée** **[Décidé]**, ouverte depuis l'orbe ou par la voix (« montre-moi ma mémoire »).
  - Qualité attendue : celle d'un jeu vidéo moderne ou d'une visualisation haut de gamme, pas Obsidian.
  - Rendu : React Three Fiber, post-traitement (bloom, profondeur de champ), placement par forces en 3D (d3-force-3d), instanciation pour tenir des dizaines de milliers de nœuds, niveaux de détail.
  - Navigation libre, recherche, filtres par type et par date, **frise temporelle** pour rejouer l'évolution, ouverture d'un nœud pour voir ses épisodes sources, édition et suppression.
- **Paramètres** : voix, nom d'éveil, langues, profil de ressources, accès, modèles et clés, déclencheurs (tapotements, raccourcis), notifications, récap, mémoire, sécurité, modules.
- **Assistant d'installation** : prénom, empreinte vocale, choix de la voix, autorisations système (micro, Accessibilité, Enregistrement de l'écran), clés d'API (facultatif), test du mot d'éveil.
- **Direction visuelle** : tirée de l'identité Fa et du Dahomey (appliqués d'Abomey, symbolique des Du), moderne et sobre. Les couleurs restent à définir avec l'auteur, qui fournira aussi certains composants visuels.

## 13. Noms (proposés, à valider par l'auteur)

| Partie | Nom proposé | Idée |
|---|---|---|
| L'agent | **Ifa / Fa** | l'oracle |
| Garde-fou de sécurité | **Legba** | gardien des passages et des seuils |
| Profil de l'utilisateur (empreinte vocale, préférences) | **Kpoli** | le signe personnel, l'identité de chacun dans Fa |
| Unités de mémoire / catégories | **Du** | les signes |
| Recherche en mémoire (et son animation) | **Agumaga** | le chapelet qu'on jette pour consulter |
| Moteur de raisonnement | **Bokɔnɔ** | celui qui interprète l'oracle |
| Graphe 3D | **Aido-Hwedo** | le serpent arc-en-ciel qui soutient le monde |
| Tâches de nuit et veilleurs (résumés du soir, surveillance) | **Zangbeto** | les gardiens de la nuit |
| Modules | **Gbo** | les puissances qu'on ajoute |

## 14. Modules et extensibilité

- Un module = un manifeste (nom, permissions demandées, niveau de risque de ses outils) + des outils (fonctions TypeScript ou serveur MCP).
- Les permissions d'un module sont acceptées par l'utilisateur à l'installation et appliquées par Legba.
- Les modules tiers tournent isolés (processus séparé ou serveur MCP), sans accès direct à la base ni au coffre.
- Modules intégrés : système, fichiers, contrôle de la machine, musique, météo, rappels.

## 15. Qualité, tests, distribution

- **Tests** :
  - unitaires : Vitest pour le TypeScript, `cargo test` pour le Rust ;
  - contrats JSON-RPC à partir de `packages/protocol` ;
  - bout en bout du contrôle de la machine : scénarios sur des apps et pages de test locales, actions vérifiées par capture ;
  - banc de test de l'agent : scénarios rejoués avec un modèle simulé ;
  - banc audio : enregistrements de référence pour le mot d'éveil, l'empreinte vocale et les tapotements.
- **Performance** : budget mesuré en continu (processeur et mémoire au repos, latence entre le mot d'éveil et la première réaction). Un dépassement fait échouer les tests.
- **Distribution** : application signée et notarisée sur Mac, signée sur Windows, AppImage / .deb / .rpm sur Linux. Mises à jour automatiques via le module de mise à jour de Tauri. Les modèles locaux sont téléchargés au premier lancement, avec vérification d'intégrité.
  Sur Mac, la signature avec le runtime renforcé (exigé par la notarisation) doit déclarer le droit `com.apple.security.device.audio-input`, sans quoi le micro reste muet ; `Info.plist` porte déjà `NSMicrophoneUsageDescription`. Version minimale : macOS 13.4 (bibliothèque ONNX Runtime livrée, `minos` 13.4).
- **Licences** : chaque dépendance est vérifiée pour rester compatible avec une future diffusion open source ou payante.

## 16. Ordre de construction **[Choix du concepteur]**

L'architecture vise la cible complète, mais la construction suit un ordre où chaque étape est utilisable :

1. Socle : monorepo, Tauri, cœur ↔ cerveau, base chiffrée, orbe de base.
2. Voix : mot d'éveil, empreinte vocale, transcription, synthèse, interruption.
3. Agent : routage local/en ligne, outils système, Legba, journal.
4. Contrôle de la machine : capture à la demande, arbre d'accessibilité, actions souris et clavier, boucle percevoir → agir → vérifier, Legba.
5. Tâches réelles par le contrôle de la machine : Gmail, WhatsApp, YouTube, Chess.com, sites quelconques ; banc d'essai de scénarios.
6. Rappels, tâches, panneau, récap du matin, notifications.
7. Mémoire complète : extraction, faits datés, résumés, rappel de souvenirs, oubli.
8. Graphe 3D Aido-Hwedo.
9. Déclencheurs avancés (tapotements, événements), modules, MCP.
10. Finition visuelle de l'identité, assistant d'installation, paramètres complets.
11. Windows, puis Linux.

## 17. Laissé au builder

- Le schéma exact des tables et les index.
- Les tailles exactes des modèles (Whisper, LLM local, embeddings), à mesurer sur le budget de ressources.
- La bibliothèque d'annulation d'écho.
- Le format exact des messages JSON-RPC (à définir dans `packages/protocol`).
- Les seuils par défaut (empreinte vocale, importance, décroissance de la mémoire).
