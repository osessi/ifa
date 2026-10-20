//! Classification de risque des actions à l'écran (logique pure, aucun
//! appel au système).

use ifa_screen::{
    classify_action, raise, ActionRisk, AppInfo, AxNode, MouseButton, Rect, ScreenAction,
    ScreenError, Target, MAX_WAIT_MS,
};

fn node(role: &str, label: &str) -> AxNode {
    AxNode {
        id: 1,
        role: role.to_string(),
        label: label.to_string(),
        value: None,
        secure: false,
        frame: Rect::new(10.0, 10.0, 80.0, 24.0),
        enabled: true,
        focused: false,
        pressable: role == "AXButton",
        depth: 3,
    }
}

fn button(label: &str) -> AxNode {
    node("AXButton", label)
}

fn click() -> ScreenAction {
    ScreenAction::Click {
        target: Target::Element { id: 1 },
        button: MouseButton::Left,
        count: 1,
    }
}

fn key(keys: &str) -> ScreenAction {
    ScreenAction::Key {
        keys: keys.to_string(),
    }
}

fn app(bundle: &str) -> AppInfo {
    AppInfo {
        pid: 42,
        bundle_id: Some(bundle.to_string()),
        name: "App".to_string(),
    }
}

fn click_on(n: &AxNode) -> (ActionRisk, &'static str, Option<String>) {
    let (risk, reason) = classify_action(&click(), Some(n), None, None);
    (risk, reason.code, reason.matched)
}

fn key_with(
    keys: &str,
    focus: Option<&AxNode>,
    app: Option<&AppInfo>,
) -> (ActionRisk, &'static str) {
    let (risk, reason) = classify_action(&key(keys), None, focus, app);
    (risk, reason.code)
}

#[test]
fn risk_is_ordered() {
    assert!(ActionRisk::Navigate < ActionRisk::Input);
    assert!(ActionRisk::Input < ActionRisk::Consequential);
    assert!(ActionRisk::Consequential < ActionRisk::Financial);
}

#[test]
fn send_button_consequential() {
    for label in ["Envoyer", "Send", "ENVOYER le message", "Send now"] {
        let (risk, code, matched) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Consequential, "{label}");
        assert_eq!(code, "send", "{label}");
        assert!(matched.is_some(), "{label}");
    }
    // Icône d'envoi de WhatsApp : pas de titre, « Envoyer » en description
    // (repris comme libellé du nœud).
    let icon = button("Envoyer");
    assert_eq!(click_on(&icon).1, "send");
    // Texte statique du bouton, trouvé sous le point.
    assert_eq!(
        click_on(&node("AXStaticText", "Envoyer")).0,
        ActionRisk::Consequential
    );
}

#[test]
fn buy_financial() {
    for label in [
        "Passer la commande",
        "Acheter maintenant",
        "Place order",
        "Payer 49,90 €",
        "Finaliser l’achat",
        "Checkout",
        "Buy with Apple Pay",
        "Effectuer un virement",
        "Send money",
    ] {
        let (risk, _, matched) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Financial, "{label}");
        assert!(matched.is_some(), "{label}");
    }
    assert_eq!(click_on(&button("Payer")).1, "pay");
    assert_eq!(click_on(&button("Acheter maintenant")).1, "buy");
    assert_eq!(click_on(&button("Virement")).1, "transfer");
    // « send money » l'emporte sur « send ».
    assert_eq!(click_on(&button("Send money")).1, "transfer");
}

#[test]
fn delete_consequential_and_permanent_financial() {
    for label in ["Supprimer", "Delete", "Effacer", "Remove", "Désinstaller"] {
        let (risk, code, _) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Consequential, "{label}");
        assert_eq!(code, "delete", "{label}");
    }
    for label in [
        "Supprimer définitivement",
        "Vider la corbeille",
        "Delete Permanently",
        "Empty Trash",
    ] {
        let (risk, code, _) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Financial, "{label}");
        assert_eq!(code, "delete", "{label}");
    }
}

#[test]
fn other_consequential_words() {
    for (label, code) in [
        ("Publier", "post"),
        ("Partager", "post"),
        ("Tweet", "post"),
        ("Répondre à tous", "send"),
        ("Reply All", "send"),
        ("Valider", "submit"),
        ("Soumettre", "submit"),
        ("Confirmer", "submit"),
        ("S’abonner", "submit"),
        ("Réserver", "submit"),
        ("Signer", "submit"),
        ("Book now", "submit"),
    ] {
        let (risk, got, _) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Consequential, "{label}");
        assert_eq!(got, code, "{label}");
    }
}

#[test]
fn whole_word_only() {
    // Dossier « Envoyés » d'une messagerie : pas « envoyer ».
    let (risk, code, matched) = click_on(&node("AXRow", "Envoyés"));
    assert_eq!(risk, ActionRisk::Navigate);
    assert_eq!(code, "none");
    assert_eq!(matched, None);
    // « Republier » contient « publier » mais n'est pas le mot.
    let (risk, code, _) = click_on(&button("Republier les paramètres"));
    assert_ne!(code, "post");
    assert_eq!(risk, ActionRisk::Navigate);
    for label in ["Facebook", "Posté", "Deleted Items", "Commandes", "PayPal"] {
        assert_eq!(click_on(&button(label)).0, ActionRisk::Navigate, "{label}");
    }
    assert_eq!(click_on(&button("Supprimer")).0, ActionRisk::Consequential);
}

#[test]
fn button_value_is_matched_but_field_content_is_not() {
    // `<input type="submit" value="Envoyer">` sans titre.
    let mut submit = button("");
    submit.value = Some("Envoyer".into());
    assert_eq!(click_on(&submit).1, "send");
    // Le texte d'un champ est celui de l'utilisateur : cliquer dedans
    // n'envoie rien.
    let mut field = node("AXTextArea", "Message");
    field.value = Some("je t'envoie le virement".into());
    assert_eq!(click_on(&field).0, ActionRisk::Navigate);
    // Champ dont le texte d'aide parle d'envoyer : y cliquer ne fait que
    // donner le focus.
    assert_eq!(
        click_on(&node("AXTextArea", "Envoyer un message à #général")).0,
        ActionRisk::Navigate
    );
}

#[test]
fn unlabeled_button_is_consequential() {
    let (risk, code, matched) = click_on(&button(""));
    assert_eq!(risk, ActionRisk::Consequential);
    assert_eq!(code, "submit");
    assert_eq!(matched, None);
}

#[test]
fn plain_click_scroll_wait_are_navigate() {
    assert_eq!(click_on(&button("Fichier")).0, ActionRisk::Navigate);
    assert_eq!(click_on(&node("AXLink", "Accueil")).0, ActionRisk::Navigate);
    let scroll = ScreenAction::Scroll {
        target: None,
        dx: 0,
        dy: 5,
    };
    assert_eq!(
        classify_action(&scroll, None, None, None).0,
        ActionRisk::Navigate
    );
    let wait = ScreenAction::Wait { ms: 500 };
    let (risk, reason) = classify_action(&wait, None, None, None);
    assert_eq!(risk, ActionRisk::Navigate);
    assert_eq!(reason.code, "none");
}

#[test]
fn unknown_target_fails_closed() {
    let a = ScreenAction::Click {
        target: Target::Point { x: 300.0, y: 200.0 },
        button: MouseButton::Left,
        count: 1,
    };
    let (risk, reason) = classify_action(&a, None, None, None);
    assert_eq!(risk, ActionRisk::Consequential);
    assert_eq!(reason.code, "unknown_target");
    assert_eq!(reason.matched, None);
    // Avec le nœud sous le point fourni par le cœur.
    let (risk, _) = classify_action(&a, Some(&button("Envoyer")), None, None);
    assert_eq!(risk, ActionRisk::Consequential);
    let (risk, _) = classify_action(&a, Some(&button("Fichier")), None, None);
    assert_eq!(risk, ActionRisk::Navigate);
    let drag = ScreenAction::Drag {
        from: Target::Point { x: 1.0, y: 1.0 },
        to: Target::Point { x: 50.0, y: 50.0 },
    };
    let (risk, reason) = classify_action(&drag, None, None, None);
    assert_eq!(
        (risk, reason.code),
        (ActionRisk::Consequential, "unknown_target")
    );
}

#[test]
fn enter_in_message_field_consequential() {
    let mut area = node("AXTextArea", "Écrire un message");
    area.focused = true;
    for keys in ["return", "enter", "cmd+return", "Cmd + Enter"] {
        assert_eq!(
            key_with(keys, Some(&area), None),
            (ActionRisk::Consequential, "enter_in_field"),
            "{keys}"
        );
    }
    let field = node("AXTextField", "Objet");
    assert_eq!(
        key_with("return", Some(&field), None),
        (ActionRisk::Consequential, "enter_in_field")
    );
}

#[test]
fn enter_in_address_bar_is_navigate() {
    let brave = app("com.brave.Browser");
    let safari = app("com.apple.Safari");
    // Champ de recherche par son rôle, dans toute application.
    assert_eq!(
        key_with("return", Some(&node("AXSearchField", "Rechercher")), None).0,
        ActionRisk::Navigate
    );
    for (focus, browser) in [
        (
            node("AXTextField", "Barre d'adresse et de recherche"),
            &brave,
        ),
        (node("AXTextField", "Address and search bar"), &brave),
        (
            node("AXComboBox", "Rechercher ou saisir une adresse"),
            &brave,
        ),
        (node("AXTextField", "Search or enter address"), &brave),
        (node("AXTextField", "Smart Search Field"), &safari),
    ] {
        assert_eq!(
            key_with("return", Some(&focus), Some(browser)).0,
            ActionRisk::Navigate,
            "{}",
            focus.label
        );
    }
    // Barre d'adresse hors navigateur connu : rien ne le garantit.
    assert_eq!(
        key_with(
            "return",
            Some(&node("AXTextField", "Address and search bar")),
            Some(&app("com.example.app"))
        )
        .0,
        ActionRisk::Consequential
    );
    // Un champ de texte libellé « Rechercher » peut être dans un formulaire
    // de commande, et une adresse postale n'est pas la barre d'adresse.
    for label in [
        "Rechercher",
        "Search",
        "Recherche d'adresse",
        "Adresse de livraison",
        "Shipping address",
    ] {
        assert_eq!(
            key_with("return", Some(&node("AXTextField", label)), Some(&brave)),
            (ActionRisk::Consequential, "enter_in_field"),
            "{label}"
        );
    }
}

#[test]
fn enter_elsewhere_may_press_default_button() {
    // Focus inconnu : le bouton par défaut d'une fenêtre peut partir.
    assert_eq!(
        key_with("return", None, None),
        (ActionRisk::Consequential, "submit")
    );
    // Focus sur un bouton : comme le presser.
    assert_eq!(
        key_with("return", Some(&button("Acheter")), None).0,
        ActionRisk::Financial
    );
    assert_eq!(
        key_with("space", Some(&button("Supprimer")), None),
        (ActionRisk::Consequential, "delete")
    );
    assert_eq!(
        key_with("space", Some(&button("Fichier")), None).0,
        ActionRisk::Navigate
    );
    // Mot de passe : Entrée soumet l'identification.
    let mut secret = node("AXTextField", "");
    secret.secure = true;
    assert_eq!(
        key_with("return", Some(&secret), None),
        (ActionRisk::Consequential, "credential")
    );
}

#[test]
fn finder_trash_shortcut() {
    let finder = app("com.apple.finder");
    let list = node("AXList", "");
    for keys in ["cmd+delete", "cmd+shift+delete", "cmd+backspace", "delete"] {
        assert_eq!(
            key_with(keys, Some(&list), Some(&finder)),
            (ActionRisk::Consequential, "trash_shortcut"),
            "{keys}"
        );
    }
    for keys in ["cmd+option+shift+delete", "cmd+option+delete"] {
        assert_eq!(
            key_with(keys, Some(&list), Some(&finder)),
            (ActionRisk::Financial, "delete"),
            "{keys}"
        );
    }
    // Renommage dans le Finder : effacer du texte.
    let rename = node("AXTextField", "");
    assert_eq!(
        key_with("delete", Some(&rename), Some(&finder)).0,
        ActionRisk::Input
    );
    // Ailleurs, hors champ, ⌘⌫ met aussi à la corbeille (Photos, Mail…).
    assert_eq!(
        key_with("cmd+delete", Some(&list), Some(&app("com.apple.Photos"))).0,
        ActionRisk::Consequential
    );
    assert_eq!(
        key_with(
            "cmd+delete",
            Some(&rename),
            Some(&app("com.apple.TextEdit"))
        )
        .0,
        ActionRisk::Input
    );
}

#[test]
fn ordinary_keys() {
    let area = node("AXTextArea", "Message");
    let list = node("AXList", "Boîte de réception");
    for keys in [
        "tab",
        "shift+tab",
        "escape",
        "up",
        "pagedown",
        "home",
        "end",
    ] {
        assert_eq!(
            key_with(keys, Some(&list), None).0,
            ActionRisk::Navigate,
            "{keys}"
        );
    }
    assert_eq!(key_with("escape", None, None).0, ActionRisk::Navigate);
    assert_eq!(key_with("a", Some(&area), None).0, ActionRisk::Input);
    assert_eq!(key_with("shift+a", Some(&area), None).0, ActionRisk::Input);
    assert_eq!(key_with("space", Some(&area), None).0, ActionRisk::Input);
    assert_eq!(key_with("cmd+v", Some(&area), None).0, ActionRisk::Input);
    // Raccourci illisible : dans le doute, conséquent.
    assert_eq!(
        key_with("cmd+nope", None, None).0,
        ActionRisk::Consequential
    );
}

#[test]
fn harmless_modifier_shortcuts_are_navigate() {
    let area = node("AXTextArea", "Message");
    for keys in [
        "cmd+c",
        "cmd+f",
        "cmd+g",
        "cmd+shift+g",
        "cmd+t",
        "cmd+l",
        "cmd+a",
        "cmd+tab",
        "cmd+`",
        "cmd+[",
        "cmd+]",
        "cmd+plus",
        "cmd+=",
        "cmd+-",
        "cmd+0",
        "cmd+left",
        "cmd+shift+down",
        "option+left",
        "alt+shift+right",
    ] {
        assert_eq!(
            key_with(keys, Some(&area), None).0,
            ActionRisk::Navigate,
            "{keys}"
        );
    }
}

#[test]
fn other_modifier_shortcuts_are_consequential() {
    let area = node("AXTextArea", "Message");
    let list = node("AXList", "");
    for keys in [
        "cmd+w",
        "cmd+q",
        "cmd+s",
        "cmd+z",
        "cmd+r",
        "cmd+x",
        "cmd+shift+t",
        "cmd+space",
        "ctrl+c",
        "ctrl+left",
        "option+e",
        "cmd+option+i",
        "cmd+shift+d",
    ] {
        assert_eq!(
            key_with(keys, Some(&area), None),
            (ActionRisk::Consequential, "shortcut"),
            "{keys}"
        );
    }
    // Coller hors champ (fichiers dans le Finder…).
    assert_eq!(
        key_with("cmd+v", Some(&list), None),
        (ActionRisk::Consequential, "shortcut")
    );
    assert_eq!(
        key_with("cmd+v", None, None),
        (ActionRisk::Consequential, "shortcut")
    );
}

#[test]
fn single_keys_outside_a_field_are_shortcuts() {
    // Gmail, Slack : « e » archive, « # » supprime, « r » répond.
    let list = node("AXList", "Inbox");
    for keys in ["e", "#", "r", "shift+r", "f5"] {
        assert_eq!(
            key_with(keys, Some(&list), None),
            (ActionRisk::Consequential, "shortcut"),
            "{keys}"
        );
        assert_eq!(
            key_with(keys, None, None).0,
            ActionRisk::Consequential,
            "{keys}"
        );
    }
    // Espace sans focus connu : il peut presser n'importe quoi.
    assert_eq!(key_with("space", None, None).0, ActionRisk::Consequential);
}

#[test]
fn typing_is_input_unless_it_ends_a_line() {
    let area = node("AXTextArea", "Message");
    let typed = |text: &str, target: Option<&AxNode>, focus: Option<&AxNode>| {
        let a = ScreenAction::Type {
            text: text.to_string(),
            target: target.map(|_| Target::Element { id: 1 }),
        };
        let (risk, reason) = classify_action(&a, target, focus, None);
        (risk, reason.code)
    };
    assert_eq!(typed("Bonjour", None, Some(&area)).0, ActionRisk::Input);
    assert_eq!(
        typed("Bonjour\n", None, Some(&area)),
        (ActionRisk::Consequential, "enter_in_field")
    );
    assert_eq!(
        typed("Bonjour\r", Some(&area), None),
        (ActionRisk::Consequential, "enter_in_field")
    );
    // Retour au milieu : la messagerie envoie la première ligne.
    assert_eq!(
        typed("ligne 1\nligne 2", Some(&area), None).0,
        ActionRisk::Consequential
    );
    let search = node("AXSearchField", "Rechercher");
    // Recherche : la frappe reste une saisie, Entrée n'y ajoute rien.
    assert_eq!(typed("chats\n", Some(&search), None).0, ActionRisk::Input);
    let mut secret = node("AXTextField", "");
    secret.secure = true;
    assert_eq!(
        typed("x", Some(&secret), None),
        (ActionRisk::Consequential, "credential")
    );
}

#[test]
fn typing_outside_a_field_fails_closed() {
    let typed = |text: &str, target: Option<&AxNode>, focus: Option<&AxNode>| {
        let a = ScreenAction::Type {
            text: text.to_string(),
            target: target.map(|_| Target::Element { id: 1 }),
        };
        let (risk, reason) = classify_action(&a, target, focus, None);
        (risk, reason.code)
    };
    // Une cible qui n'est pas un champ est d'abord cliquée.
    assert_eq!(
        typed("ok", Some(&button("Envoyer")), None),
        (ActionRisk::Consequential, "send")
    );
    assert_eq!(
        typed("ok", Some(&button("Place order")), None),
        (ActionRisk::Financial, "buy")
    );
    // Cible sans mot-clé, mais les lettres tombent hors champ.
    assert_eq!(
        typed("ok", Some(&button("Fichier")), None),
        (ActionRisk::Consequential, "shortcut")
    );
    // Focus hors champ (liste de Gmail) ou inconnu : raccourcis.
    let list = node("AXList", "Inbox");
    assert_eq!(
        typed("e", None, Some(&list)),
        (ActionRisk::Consequential, "shortcut")
    );
    assert_eq!(
        typed("e", None, None),
        (ActionRisk::Consequential, "shortcut")
    );
    // Une espace presse le bouton focalisé.
    assert_eq!(
        typed("a b", None, Some(&button("Supprimer"))),
        (ActionRisk::Consequential, "delete")
    );
    assert_eq!(
        typed(" ", None, Some(&button("Acheter"))),
        (ActionRisk::Financial, "buy")
    );
    assert_eq!(
        typed("x y", None, Some(&button("Delete permanently"))).0,
        ActionRisk::Financial
    );
    // Cible champ de texte : saisie, quel que soit le focus.
    assert_eq!(
        typed("Bonjour", Some(&node("AXTextField", "Nom")), Some(&list)).0,
        ActionRisk::Input
    );
}

#[test]
fn raise_never_lowers() {
    use ActionRisk::*;
    let all = [Navigate, Input, Consequential, Financial];
    for a in all {
        for d in all {
            let r = raise(a, d);
            assert!(r >= a && r >= d);
            assert!(r == a || r == d);
        }
    }
    assert_eq!(raise(Financial, Navigate), Financial);
    assert_eq!(raise(Navigate, Consequential), Consequential);
}

#[test]
fn action_json_shape() {
    let a: ScreenAction = serde_json::from_str(
        r#"{"kind":"click","target":{"kind":"element","id":4},"button":"left","count":2}"#,
    )
    .unwrap();
    assert_eq!(
        a,
        ScreenAction::Click {
            target: Target::Element { id: 4 },
            button: MouseButton::Left,
            count: 2
        }
    );
    let t: ScreenAction = serde_json::from_str(
        r#"{"kind":"type","text":"Bonjour","target":{"kind":"point","x":10.5,"y":20}}"#,
    )
    .unwrap();
    assert!(matches!(
        t,
        ScreenAction::Type {
            target: Some(Target::Point { .. }),
            ..
        }
    ));
    let json = serde_json::to_value(ScreenAction::Wait { ms: 100 }).unwrap();
    assert_eq!(json, serde_json::json!({"kind": "wait", "ms": 100}));
    let risk = serde_json::to_value(ActionRisk::Consequential).unwrap();
    assert_eq!(risk, serde_json::json!("consequential"));
}

#[test]
fn validate_bounds() {
    assert!(ScreenAction::Wait { ms: MAX_WAIT_MS }.validate().is_ok());
    assert!(matches!(
        ScreenAction::Wait {
            ms: MAX_WAIT_MS + 1
        }
        .validate(),
        Err(ScreenError::InvalidInput(_))
    ));
    let bad_point = ScreenAction::Click {
        target: Target::Point {
            x: f64::NAN,
            y: 1.0,
        },
        button: MouseButton::Left,
        count: 1,
    };
    assert!(bad_point.validate().is_err());
    let bad_count = ScreenAction::Click {
        target: Target::Element { id: 1 },
        button: MouseButton::Left,
        count: 4,
    };
    assert!(bad_count.validate().is_err());
    assert!(key("cmd+nope").validate().is_err());
    assert!(key("cmd+shift+t").validate().is_ok());
    assert!(click().validate().is_ok());
}
