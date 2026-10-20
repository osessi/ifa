# Banc d'essai : modèle local (étape 3 « Agent », Task 8)

Date : octobre 2026. Mesures faites avec `apps/brain/eval/run-local.ts` sur les 42 cas de
`apps/brain/eval/commands.fr.jsonl` (22 commandes simples couvrant les 11 outils, 10 demandes
générales dont 5 conversations, 10 demandes complexes). Les outils ne sont jamais exécutés : on
compare seulement les appels rendus par le modèle.

**Machine de mesure** : Mac Intel (Core i9 de 9e génération, 8 cœurs physiques), processeur seul
(`gpu: false`, 6 fils), aucune autorisation système. Aucune mesure sur Apple Silicon.

**Modèle** : palier `cpu-s`, Qwen3-1.7B Q4_K_M (`unsloth/Qwen3-1.7B-GGUF`, commit épinglé dans
`scripts/llm-models.json`, SHA-256 vérifié par `scripts/fetch-llm.mjs`), contexte 4 096,
node-llama-cpp 3.22.1 (binaire précompilé `mac-x64`), raisonnement Qwen3 désactivé.

**Méthode** : modèle résident, deux cas d'échauffement non mesurés, puis pour chaque cas :
classifieur (séquence 1, grammaire `{"route":…}`, 8 jetons, délai 3 s) ; pour les commandes
simples, un appel de l'agent avec les 11 outils (séquence 0, 256 jetons au plus). La latence
« commande simple » va du début du classement à l'appel d'outil rendu.

## Résultats (`cpu-s`)

| mesure | seuil | résultat |
|---|---|---|
| routage | ≥ 85 % | **90,5 %** (38/42) |
| nom d'outil | ≥ 85 % | **86,4 %** (19/22) |
| arguments (cas avec arguments attendus) | — | 85,7 % (18/21) |
| commande simple, p50 | ≤ 2,5 s | **2,66 s** |
| commande simple, p95 | — | 3,35 s |
| classifieur, p50 / p95 | — | 0,50 s / 0,71 s |
| chargement du modèle | — | 3,5 s |

Erreurs restantes : « Morceau suivant » → `music_play` au lieu de `media_control` ; « Monte le
volume » et « Coupe le son » → réponse en texte (« il faut utiliser l'outil system_volume… ») sans
appel ; deux questions de connaissance classées `simple` ; deux commandes simples classées
`general` (repli sûr : le rôle `general` les traite).

## Ce que le banc a corrigé

1. **Grammaire du classifieur** : la grammaire JSON générique de node-llama-cpp indente la sortie
   (`{\n    "route": "`) ; avec 8 jetons, la route n'était jamais écrite pour les demandes longues
   (9 échecs sur 10 demandes complexes). Remplacée par une grammaire GBNF compacte
   `{"route":"simple"|"general"|"complex"}` (≈ 6 jetons), avec lecture d'un préfixe unique si la
   sortie est coupée.
2. **Appels écrits en texte** : Qwen3-1.7B écrit parfois l'appel sans les balises du gabarit
   (`{"name": "apps_open", "arguments": {…}}`, ou le nom de l'outil puis ses arguments). Une
   réponse qui n'est **que** cet appel, vers un outil déclaré, est reprise comme appel d'outil
   (nom d'outil : 77,3 % → 86,4 %). L'appel passe ensuite par Legba comme tout autre.
3. **Consigne du classifieur** : définitions plus nettes et exemples courts (sans reprendre les
   cas du banc) : routage 64,3 % → 90,5 %.

## Décision

Le nom d'outil dépasse 85 % : selon la décision du propriétaire, `cpu-s` (Qwen3-1.7B) reste le
défaut sur Intel et aucune suggestion `cpu-m` n'est inscrite (`suggestedFor` vide dans
`tiers.ts`) ; `cpu-m` n'a donc pas été mesuré. La marge est faible (19/22) : à remesurer si les
outils ou la consigne de l'agent (Task 9) changent.

Le p50 dépasse le seuil de 0,16 s : l'appel de l'agent (≈ 2,1 s, dont l'évaluation du message et
une vingtaine de jetons générés) domine ; le préfixe (consigne et outils) reste en cache dans la
séquence de l'agent. Pistes : réduire les descriptions d'outils envoyées au modèle local, ou
lancer le classifieur et l'agent en parallèle pour les demandes probablement simples.

## Processus séparé (correction 1)

Le modèle tourne désormais dans un processus à part (`llm-worker`, environnement vide, aucun
secret), relié au cerveau par un tube. Remesuré sur la même machine, mais chargée par d'autres
travaux (charge moyenne ≈ 29) : routage 88,1 à 90,5 %, nom d'outil 86,4 % (inchangé) ;
latences bruitées (p50 commande simple 3,1 à 4,2 s, classifieur 0,57 à 0,85 s). Le surcoût du
tube (quelques lignes JSON par appel) est négligeable devant la génération ; **la latence est à
remesurer sur une machine au repos** avant de conclure sur le seuil de 2,5 s.

Pour reproduire :

```sh
node scripts/fetch-llm.mjs <dossier> --tier cpu-s
pnpm --filter @ifa/brain eval:local -- --tier cpu-s --models <dossier> --out resultats.json
```
