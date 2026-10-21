# Fiche de modèle — `{{file}}`

Modèle de mot d'éveil d'Ifa, architecture openWakeWord (classifieur « dnn » sur les caractéristiques mel + embedding d'openWakeWord v0.5.1).

| | |
|---|---|
| Phrase | « {{phrase}} » |
| Langue | français |
| Modèle | `{{model}}`, version {{version}} |
| Entrée / sortie | `x` : `[1, 16, 96]` float32 (16 derniers embeddings) → `score` : `[1, 1]` float32 (0..1) |
| Caractéristiques | `{{features}}` |
| Seuil recommandé | **{{threshold}}** (métadonnée ONNX `ifa.threshold`) |
| Licence du modèle | {{license}} (fichier `LICENSE`) |
| Point de contrôle | `{{checkpoint}}` (run `{{run}}`) |
| Manifeste des données | SHA-256 `{{manifest_sha256}}` |

## Usage prévu

{{usage}}

## Métriques

Mesurées par `python -m ifa_ww eval` (`report.json`, joint), dans les conditions du moteur : état mel / embedding continu sur le flux, jamais remis à zéro au bord d'un énoncé.

{{metrics}}

## Données d'entraînement

Sources (toutes permettent l'usage commercial ; contrôle bloquant `check_training_sources`) :

{{train_sources}}

Sources d'évaluation seulement (jamais lues par l'entraînement) :

{{eval_sources}}

## Voix de synthèse

Les positifs, négatifs proches et phrases génériques sont synthétisés par ces voix. Voix `test` : jamais en entraînement (locuteurs disjoints).

{{voices}}

## Caractéristiques : statut de licence

{{features_license}}

## Attributions

{{attributions}}

## Limites

{{limits}}
