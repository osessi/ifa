"""Phrases des trois modèles de mot d'éveil.

- `POSITIVES[m]` : ce que le modèle `m` doit reconnaître (ponctuation variée,
  pour varier l'intonation de la synthèse).
- `ADVERSARIAL[m]` : négatifs proches phonétiquement, communs aux trois
  modèles, plus des négatifs propres à chacun (« Hé Fa » pour `ifa` et
  réciproquement, pour que les deux modèles restent distincts).
- `CARRIERS[m]` : phrases porteuses (« Alors, {}, écoute. ») ; la cible y est
  dite entre deux pauses, puis découpée (Piper « babille » sur un mot isolé).
- `VODUN_EVAL` : phrases ordinaires du vocabulaire du Fa qui commencent ou
  finissent par « Ifa », « Et Fa » ou « le Fa ». **Évaluation seulement** :
  elles mesurent si la règle de pause empêche le réveil en pleine phrase ;
  elles n'entrent jamais dans l'entraînement.
"""

from __future__ import annotations

import re
import unicodedata

POSITIVES: dict[str, list[str]] = {
    "ifa": ["Ifa", "Ifa.", "Ifa !", "Ifa ?"],
    "he_fa": ["Hé Fa", "Hé, Fa", "Hé Fa !"],
    "fa_stop": ["Fa, stop", "Fa stop !", "Ifa, stop", "Fa, stop."],
}

_ADVERSARIAL_COMMON = [
    "il fait",
    "il fa",
    "en fait",
    "facile",
    "café",
    "effacer",
    "effet",
    "Iffa",
    "Ifé",
    "if a",
    "le Fa",
    "du Fa",
    "Fadu",
    "Fâ",
    "hé ça va",
    "et fat",
    "fade",
]

# Homophones d'un positif (phonèmes espeak-ng, accent tonique ignoré) : pas
# des négatifs de ce modèle. « Iffa », « if a » = /ifa/ ; « et fat » = /efa/.
_HOMOPHONES = {"ifa": {"Iffa", "if a"}, "he_fa": {"et fat"}}

ADVERSARIAL: dict[str, list[str]] = {
    "ifa": [*(p for p in _ADVERSARIAL_COMMON if p not in _HOMOPHONES["ifa"]), "Hé Fa"],
    "he_fa": [*(p for p in _ADVERSARIAL_COMMON if p not in _HOMOPHONES["he_fa"]), "Ifa"],
    "fa_stop": [
        *_ADVERSARIAL_COMMON,
        "ça stoppe",
        "va, stop",
        "fast-food",
        "Fa, stade",
        "arrête",
        # Wake words and « Ifa, <command> » openings: the stop model must not fire on them.
        "Ifa",
        "Hé Fa",
        "Ifa, écoute",
        "Ifa, ouvre mes documents",
        "Ifa, quelle heure est-il",
    ],
}

# Phrases porteuses : `{}` reçoit la cible (un positif sans ponctuation finale),
# entre deux virgules. Aucune ponctuation de fin de phrase avant la fin : Piper
# synthétise chaque phrase à part, la cible serait de nouveau isolée.
_CARRIERS_CALL = [
    "Alors, {}, écoute.",
    "Bon, {}, tu es là ?",
    "Oui, {}, c'est moi.",
    "Dis donc, {}, réponds-moi.",
    "Bonjour, {}, j'ai une question.",
    "Euh, {}, on commence.",
]
CARRIERS: dict[str, list[str]] = {
    "ifa": _CARRIERS_CALL,
    "he_fa": _CARRIERS_CALL,
    "fa_stop": [
        "Non, {}, ça suffit.",
        "Attends, {}, merci.",
        "Bon, {}, c'est bon.",
        "Oui, {}, arrête-toi là.",
        "Euh, {}, plus tard.",
        "Pardon, {}, je t'écoute.",
    ],
}

VODUN_EVAL: list[str] = [
    "Ifa est un système de divination.",
    "Ifa parle par la voix du babalawo.",
    "Ifa enseigne la patience et la mesure.",
    "Ifa a été inscrit au patrimoine de l'humanité.",
    "Ifa se consulte avant les grandes décisions.",
    "Ifa répond par les signes du chapelet.",
    "Ifa connaît le chemin de chacun.",
    "Ifa compte deux cent cinquante-six signes.",
    "Ifa dit que la saison sera bonne.",
    "Et Fa dit que la route est ouverte.",
    "Et Fa a parlé ce matin.",
    "Et Fa demande une offrande.",
    "Et Fa a choisi le signe de la naissance.",
    "Et Fa nous a mis en garde.",
    "Et Fa voit plus loin que nous.",
    "Le Fa a désigné le nom de l'enfant.",
    "Le Fa se consulte au lever du jour.",
    "Le Fa est la parole d'Orunmila.",
    "Le Fa ne ment jamais.",
    "Mon grand-père connaissait bien le Fa.",
    "Nous avons interrogé le Fa.",
    "Le bokonon a consulté le Fa.",
    "Toute la famille respecte le Fa.",
    "Au Bénin, on consulte encore le Fa.",
    "Je suis allé consulter Ifa.",
    "C'est ce que dit Ifa.",
    "On ne décide rien sans Ifa.",
    "Les anciens écoutent Ifa.",
    "Le devin a interrogé Ifa.",
    "Cette sagesse vient d'Ifa.",
    "Il faut demander conseil à Ifa.",
    "Le roi a fait appel à Ifa.",
    "Ma mère a confiance en Ifa.",
    "Chaque signe raconte une histoire d'Ifa.",
]

MODELS = tuple(POSITIVES)

_NON_WORD = re.compile(r"[^a-z0-9]+")
# Mots qui feraient d'une phrase générique un quasi-positif.
_WAKE_TOKENS = {"ifa", "fa"}


def normalize(text: str) -> str:
    """Minuscules, sans accents ni ponctuation, espaces simples."""
    decomposed = unicodedata.normalize("NFKD", text.lower())
    bare = "".join(c for c in decomposed if not unicodedata.combining(c))
    return _NON_WORD.sub(" ", bare).strip()


def carrier_targets(model: str) -> list[str]:
    """Positifs de `model` sans ponctuation finale, sans doublon."""
    return list(dict.fromkeys(p.rstrip(" .!?…") for p in POSITIVES[model]))


def mentions_wake_word(text: str) -> bool:
    """La phrase contient-elle « Ifa » ou « Fa » comme mot ?"""
    return bool(_WAKE_TOKENS & set(normalize(text).split()))
