use std::time::Instant;

use ifa_dictation::text::{
    apply, apply_dictionary, apply_self_corrections, collapse_stutters, remove_fillers, AppStyle,
    Replacement, Snippet, Style, TextRules, DICTIONARY_THRESHOLD,
};

fn rules() -> TextRules {
    TextRules::default()
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn fr_fillers_removed() {
    assert_eq!(
        remove_fillers("euh je pense que, hum, c'est bon", "fr"),
        "Je pense que c'est bon"
    );
    assert_eq!(remove_fillers("bah oui, heu, demain", "fr"), "Oui demain");
    assert_eq!(remove_fillers("c'est bon, euh.", "fr"), "c'est bon.");
    // « bon » and « genre » carry meaning in French.
    assert_eq!(
        remove_fillers("bon, genre demain", "fr"),
        "bon, genre demain"
    );
}

#[test]
fn en_fillers_removed() {
    assert_eq!(
        remove_fillers("Um, so I was, uh, thinking", "en"),
        "So I was thinking"
    );
    assert_eq!(
        remove_fillers("the screw is 5 mm long", "en"),
        "the screw is 5 mm long"
    );
}

#[test]
fn gated_fillers_need_their_language() {
    // « um » is a word in Portuguese, « ah » an interjection worth keeping in French.
    assert_eq!(remove_fillers("um gato bonito", "pt"), "um gato bonito");
    assert_eq!(remove_fillers("um I think", "en-US"), "I think");
    // Universal fillers go in any language.
    assert_eq!(remove_fillers("hmm ich glaube", "de"), "Ich glaube");
}

#[test]
fn fillers_kept_inside_words() {
    assert_eq!(
        remove_fillers("Humbert et Benoît", "fr"),
        "Humbert et Benoît"
    );
    assert_eq!(remove_fillers("le humour", "fr"), "le humour");
}

#[test]
fn capitalised_filler_inside_a_sentence_is_a_name() {
    assert_eq!(remove_fillers("j'ai vu Ben hier", "fr"), "j'ai vu Ben hier");
}

#[test]
fn stutters_collapse() {
    assert_eq!(collapse_stutters("je je je viens"), "je viens");
    assert_eq!(collapse_stutters("très très bien"), "très très bien");
    assert_eq!(collapse_stutters("No no NO"), "No");
}

#[test]
fn dictionary_fixes_names() {
    let names = words(&["Kpodo", "Ouidah"]);
    assert_eq!(
        apply_dictionary(
            "rendez-vous avec podo à ouida",
            &names,
            DICTIONARY_THRESHOLD
        ),
        "rendez-vous avec Kpodo à Ouidah"
    );
    // A common word is never replaced by a dictionary name.
    for common in ["pomme", "pour", "pas", "porte", "aussi", "photo"] {
        assert_eq!(
            apply_dictionary(common, &names, DICTIONARY_THRESHOLD),
            common
        );
    }
}

#[test]
fn dictionary_keeps_punctuation_case_and_accents() {
    let names = words(&["Agbodjan", "Nadège"]);
    assert_eq!(
        apply_dictionary("Agbodja, viens.", &names, DICTIONARY_THRESHOLD),
        "Agbodjan, viens."
    );
    assert_eq!(
        apply_dictionary("avec nadege", &names, DICTIONARY_THRESHOLD),
        "avec Nadège"
    );
    assert_eq!(
        apply_dictionary("AGBODJAN", &names, DICTIONARY_THRESHOLD),
        "AGBODJAN"
    );
}

#[test]
fn dictionary_joins_split_words() {
    let names = words(&["ChargeBee"]);
    assert_eq!(
        apply_dictionary("on paie avec charge bee", &names, DICTIONARY_THRESHOLD),
        "on paie avec ChargeBee"
    );
}

#[test]
fn replacement_whole_words_only() {
    let mut r = rules();
    r.replacements = vec![Replacement {
        from: "ça va".into(),
        to: "ça va ?".into(),
    }];
    assert_eq!(
        apply("ça vaut le coup", "fr", &r, Style::Natural),
        "Ça vaut le coup"
    );
    assert_eq!(
        apply("salut ça va", "fr", &r, Style::Natural),
        "Salut ça va ?"
    );
}

#[test]
fn snippet_cue_expands() {
    let mut r = rules();
    r.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: "Bonne journée,\nAwa".into(),
    }];
    assert_eq!(
        apply("Ma signature.", "fr", &r, Style::Natural),
        "Bonne journée,\nAwa"
    );
    assert_eq!(
        apply("merci, MA SIGNATURE", "fr", &r, Style::Natural),
        "Merci, Bonne journée,\nAwa"
    );
    // Inside a sentence the words are just words.
    assert_eq!(
        apply("j'ai changé ma signature hier", "fr", &r, Style::Natural),
        "J'ai changé ma signature hier"
    );
}

#[test]
fn snippet_body_is_never_rewritten() {
    let mut r = rules();
    r.snippets = vec![Snippet {
        cue: "adresse".into(),
        body: "euh euh euh  12 rue Koffi\n\ncode".into(),
    }];
    r.replacements = vec![Replacement {
        from: "code".into(),
        to: "CODE".into(),
    }];
    r.words = words(&["Kofi"]);
    assert_eq!(
        apply("adresse", "fr", &r, Style::Natural),
        "euh euh euh  12 rue Koffi\n\ncode"
    );
}

#[test]
fn self_correction_keeps_the_correction() {
    let fixed = |s: &str| apply_self_corrections(s, "fr");
    assert_eq!(
        fixed("rendez-vous à 14 h, non, plutôt 15 h"),
        "rendez-vous à 15 h"
    );
    assert_eq!(
        fixed("je veux du thé, ou plutôt du café."),
        "je veux du café."
    );
    assert_eq!(
        fixed("on se voit mardi enfin non mercredi. Merci"),
        "on se voit mercredi. Merci"
    );
    assert_eq!(
        apply_self_corrections("see you at 3, no wait, at 4", "en"),
        "see you at 4"
    );
    // « plutôt que » compares, it does not correct.
    assert_eq!(
        fixed("je dirais non plutôt que oui"),
        "je dirais non plutôt que oui"
    );
    // A correction longer than what precedes it is left alone.
    assert_eq!(fixed("non plutôt demain"), "non plutôt demain");
    // Cues are per language.
    assert_eq!(
        apply_self_corrections("mardi no wait mercredi", "fr"),
        "mardi no wait mercredi"
    );
}

#[test]
fn verbatim_style_only_spells() {
    let mut r = rules();
    r.words = words(&["Kpodo"]);
    let raw = "euh je je je vois podo à 14 h, non, plutôt 15 h";
    assert_eq!(
        apply(raw, "fr", &r, Style::Verbatim),
        "euh je je je vois Kpodo à 14 h, non, plutôt 15 h"
    );
    assert_eq!(apply(raw, "fr", &r, Style::Natural), "Je vois Kpodo à 15 h");
}

#[test]
fn fillers_can_be_turned_off() {
    let r = TextRules {
        remove_fillers: false,
        ..TextRules::default()
    };
    assert_eq!(apply("euh oui", "fr", &r, Style::Natural), "Euh oui");
}

#[test]
fn apply_order() {
    // dictionary → replacements: a replacement can name the spelled word.
    let mut r = rules();
    r.words = words(&["Kpodo"]);
    r.replacements = vec![Replacement {
        from: "Kpodo".into(),
        to: "M. Kpodo".into(),
    }];
    r.snippets = vec![Snippet {
        cue: "fin".into(),
        body: "Cordialement".into(),
    }];
    // then snippets (as standalone phrases), fillers, stutters, first capital.
    assert_eq!(
        apply("euh je je je vois podo, fin", "fr", &r, Style::Natural),
        "Je vois M. Kpodo, Cordialement"
    );
}

#[test]
fn app_styles_by_app_id() {
    let mut r = rules();
    r.app_styles = vec![
        AppStyle {
            app: "com.apple.mail".into(),
            style: Style::Polished,
        },
        AppStyle {
            app: "code.exe".into(),
            style: Style::Verbatim,
        },
    ];
    r.default_style = Style::Natural;
    assert_eq!(r.style_for(Some("com.apple.mail")), Style::Polished);
    assert_eq!(r.style_for(Some("Code.EXE")), Style::Verbatim);
    assert_eq!(r.style_for(Some("com.example.chat")), Style::Natural);
    assert_eq!(r.style_for(None), Style::Natural);
}

#[test]
fn rules_round_trip_as_json() {
    let mut r = rules();
    r.words = words(&["Awa"]);
    r.app_styles = vec![AppStyle {
        app: "slack.exe".into(),
        style: Style::Natural,
    }];
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<TextRules>(&json).unwrap(), r);
    // Missing fields take their defaults (settings written by an older Ifa).
    let old: TextRules = serde_json::from_str(r#"{"words":["Koffi"]}"#).unwrap();
    assert_eq!(old.words, words(&["Koffi"]));
    assert_eq!(old.default_style, Style::Natural);
    assert!(old.remove_fillers);
}

#[test]
fn private_use_marks_in_input_are_dropped() {
    let mut r = rules();
    r.snippets = vec![Snippet {
        cue: "sig".into(),
        body: "Awa".into(),
    }];
    assert_eq!(apply("a\u{E000}b", "fr", &r, Style::Natural), "Ab");
}

#[test]
fn bounded_input() {
    let mut r = rules();
    r.words = words(&["Kpodo", "Ouidah", "Agbodjan", "ChargeBee"]);
    r.replacements = vec![Replacement {
        from: "rendez vous".into(),
        to: "rendez-vous".into(),
    }];
    let body = "Bonne journée,\nAwa";
    r.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: body.into(),
    }];
    let unit = "euh rendez vous avec podo à ouida, non, plutôt demain. ma signature. ";
    let input: String = unit
        .repeat(20_000 / unit.chars().count() + 1)
        .chars()
        .take(20_000)
        .collect();
    let started = Instant::now();
    let out = apply(&input, "fr", &r, Style::Natural);
    let took = started.elapsed();
    assert!(took.as_millis() < 50, "took {took:?}");
    let expansions = input.matches("ma signature").count();
    assert!(out.chars().count() <= input.chars().count() + expansions * body.chars().count());
}
