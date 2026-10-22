//! Classification de risque des actions à l'écran (logique pure, aucun
//! appel au système).

use ifa_screen::{
    classify_action_on, classify_drag, raise, ActionRisk, AppInfo, AxNode, MouseButton, Rect,
    RiskReason, ScreenAction, ScreenError, Target, TargetOs, MAX_WAIT_MS,
};

/// These cases use macOS bundle ids and ⌘ shortcuts: the macOS rules, on every OS (the
/// Windows and Linux rules are in `os_lists.rs`).
fn classify_action(
    a: &ScreenAction,
    target: Option<&AxNode>,
    focused: Option<&AxNode>,
    app: Option<&AppInfo>,
    host: Option<&str>,
) -> (ActionRisk, RiskReason) {
    classify_action_on(TargetOs::Macos, a, target, focused, app, host)
}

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
        in_web_area: false,
        ancestor_labels: Vec::new(),
        ancestors_truncated: false,
        alt_labels: Vec::new(),
        web_area_url: None,
        masked: false,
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
    let (risk, reason) = classify_action(&click(), Some(n), None, None, None);
    (risk, reason.code, reason.matched)
}

fn key_with(
    keys: &str,
    focus: Option<&AxNode>,
    app: Option<&AppInfo>,
) -> (ActionRisk, &'static str) {
    let (risk, reason) = classify_action(&key(keys), None, focus, app, None);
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
    // « Republier » contient « publier » mais n'est pas le mot : reconnu
    // comme lui-même.
    let (risk, code, matched) = click_on(&button("Republier les paramètres"));
    assert_eq!((risk, code), (ActionRisk::Consequential, "post"));
    assert_eq!(matched.as_deref(), Some("republier"));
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
        classify_action(&scroll, None, None, None, None).0,
        ActionRisk::Navigate
    );
    let wait = ScreenAction::Wait { ms: 500 };
    let (risk, reason) = classify_action(&wait, None, None, None, None);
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
    let (risk, reason) = classify_action(&a, None, None, None, None);
    assert_eq!(risk, ActionRisk::Consequential);
    assert_eq!(reason.code, "unknown_target");
    assert_eq!(reason.matched, None);
    // Avec le nœud sous le point fourni par le cœur.
    let (risk, _) = classify_action(&a, Some(&button("Envoyer")), None, None, None);
    assert_eq!(risk, ActionRisk::Consequential);
    let (risk, _) = classify_action(&a, Some(&button("Fichier")), None, None, None);
    assert_eq!(risk, ActionRisk::Navigate);
    let drag = ScreenAction::Drag {
        from: Target::Point { x: 1.0, y: 1.0 },
        to: Target::Point { x: 50.0, y: 50.0 },
    };
    let (risk, reason) = classify_action(&drag, None, None, None, None);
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
    // Espace hors champ : peut aussi être un raccourci de l'application.
    assert_eq!(
        key_with("space", Some(&button("Fichier")), None),
        (ActionRisk::Consequential, "shortcut")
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
    ] {
        assert_eq!(
            key_with(keys, Some(&area), None).0,
            ActionRisk::Navigate,
            "{keys}"
        );
    }
    // Flèches avec ⌘ ou ⌥ : sans effet dans un champ seulement.
    let list = node("AXList", "Inbox");
    for keys in [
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
        let (risk, reason) = classify_action(&a, target, focus, None, None);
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
        let (risk, reason) = classify_action(&a, target, focus, None, None);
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

#[test]
fn imperatives_orders_and_trash_words() {
    for (label, risk, code) in [
        ("Envoyez", ActionRisk::Consequential, "send"),
        ("Publiez", ActionRisk::Consequential, "post"),
        ("Supprimez", ActionRisk::Consequential, "delete"),
        ("Validez", ActionRisk::Consequential, "submit"),
        ("Confirmez", ActionRisk::Consequential, "submit"),
        ("Partagez", ActionRisk::Consequential, "post"),
        ("Répondez", ActionRisk::Consequential, "send"),
        ("Répondre", ActionRisk::Consequential, "send"),
        ("Reply", ActionRisk::Consequential, "send"),
        ("Archiver", ActionRisk::Consequential, "delete"),
        ("Archive", ActionRisk::Consequential, "delete"),
        ("Mettre à la corbeille", ActionRisk::Consequential, "delete"),
        ("Move to Trash", ActionRisk::Consequential, "delete"),
        ("Move to Bin", ActionRisk::Consequential, "delete"),
        ("Payez", ActionRisk::Financial, "pay"),
        ("Paiement", ActionRisk::Financial, "pay"),
        ("Confirmer le paiement", ActionRisk::Financial, "pay"),
        ("Continue to payment", ActionRisk::Financial, "pay"),
        ("Achetez", ActionRisk::Financial, "buy"),
        ("Achat immédiat", ActionRisk::Financial, "buy"),
        ("Commandez", ActionRisk::Financial, "buy"),
        ("Valider la commande", ActionRisk::Financial, "buy"),
        ("Confirmer la commande", ActionRisk::Financial, "buy"),
    ] {
        let (got, got_code, _) = click_on(&button(label));
        assert_eq!((got, got_code), (risk, code), "{label}");
    }
}

#[test]
fn invisible_and_fullwidth_characters_are_ignored() {
    for label in [
        "Env\u{200B}oyer",
        "En\u{200D}voyer",
        "\u{FEFF}Send",
        "Se\u{2060}nd",
        "Ｓｅｎｄ",
    ] {
        assert_eq!(click_on(&button(label)).1, "send", "{label:?}");
    }
    assert_eq!(click_on(&button("Sup\u{AD}primer")).1, "delete");
    assert_eq!(click_on(&button("ＰＡＹ")).0, ActionRisk::Financial);
}

#[test]
fn unlabeled_pressables_and_icons() {
    // Libellé sans lettre ni chiffre : comme vide.
    for label in ["…", "•", "  ", "+", "→"] {
        assert_eq!(
            click_on(&button(label)),
            (ActionRisk::Consequential, "submit", None),
            "{label:?}"
        );
    }
    for role in ["AXLink", "AXImage", "AXMenuButton", "AXPopUpButton"] {
        assert_eq!(
            click_on(&node(role, "")).0,
            ActionRisk::Consequential,
            "{role}"
        );
    }
    let mut group = node("AXGroup", "");
    group.pressable = true;
    assert_eq!(click_on(&group).1, "submit");
    group.pressable = false;
    assert_eq!(click_on(&group).0, ActionRisk::Navigate);
    // Icône sans libellé dans un bouton : le libellé du bouton compte.
    let mut icon = node("AXImage", "");
    icon.ancestor_labels = vec!["Envoyer".into()];
    assert_eq!(click_on(&icon).1, "send");
    icon.ancestor_labels = vec!["Passer la commande".into()];
    assert_eq!(click_on(&icon).0, ActionRisk::Financial);
    icon.ancestor_labels = vec!["Fichier".into()];
    assert_eq!(click_on(&icon).0, ActionRisk::Navigate);
    // Ancêtres toujours comparés, même avec un libellé propre : le pire
    // l'emporte.
    let mut labeled = node("AXImage", "Aperçu");
    labeled.ancestor_labels = vec!["Supprimer".into()];
    assert_eq!(click_on(&labeled).1, "delete");
    labeled.ancestor_labels = vec!["Fichier".into(), "Acheter".into()];
    assert_eq!(click_on(&labeled).0, ActionRisk::Financial);
    let mut send = button("Envoyer");
    send.ancestor_labels = vec!["Payer".into()];
    assert_eq!(click_on(&send).0, ActionRisk::Financial);
}

#[test]
fn alternative_labels_are_matched() {
    // Titre « Bouton », description « Supprimer » (lue par VoiceOver).
    let mut b = button("Bouton");
    b.alt_labels = vec!["Supprimer".into()];
    assert_eq!(click_on(&b).1, "delete");
    let mut b = button("Action");
    b.alt_labels = vec!["Infos".into(), "Place order".into()];
    assert_eq!(click_on(&b).0, ActionRisk::Financial);
}

#[test]
fn search_fields_inside_a_page_are_not_safe() {
    let brave = app("com.brave.Browser");
    let mut search = node("AXSearchField", "Rechercher");
    search.in_web_area = true;
    assert_eq!(
        key_with("return", Some(&search), Some(&brave)),
        (ActionRisk::Consequential, "enter_in_field")
    );
    let mut fake_bar = node("AXTextField", "Address and search bar");
    fake_bar.in_web_area = true;
    assert_eq!(
        key_with("return", Some(&fake_bar), Some(&brave)).0,
        ActionRisk::Consequential
    );
    // Libellé exact seulement.
    for label in [
        "Address and search bar for shipping",
        "Saisir une adresse de livraison",
        "Adresse et recherche",
    ] {
        assert_eq!(
            key_with("return", Some(&node("AXTextField", label)), Some(&brave)).0,
            ActionRisk::Consequential,
            "{label}"
        );
    }
    assert_eq!(
        key_with(
            "return",
            Some(&node("AXTextField", "  Barre d’adresse  ")),
            Some(&brave)
        )
        .0,
        ActionRisk::Navigate
    );
}

#[test]
fn tab_and_line_separators_in_typed_text() {
    let area = node("AXTextArea", "Message");
    let typed = |text: &str| {
        let a = ScreenAction::Type {
            text: text.to_string(),
            target: Some(Target::Element { id: 1 }),
        };
        let (risk, reason) = classify_action(&a, Some(&area), None, None, None);
        (risk, reason.code)
    };
    assert_eq!(typed("x\t "), (ActionRisk::Consequential, "shortcut"));
    for text in ["a\u{2028}b", "a\u{2029}", "a\u{85}"] {
        assert_eq!(
            typed(text),
            (ActionRisk::Consequential, "enter_in_field"),
            "{text:?}"
        );
    }
    let tab = ScreenAction::Type {
        text: "nom\tprénom".into(),
        target: None,
    };
    match tab.validate() {
        Err(ScreenError::InvalidInput(m)) => assert!(m.contains("Key tab"), "{m}"),
        other => panic!("{other:?}"),
    }
    let ok = ScreenAction::Type {
        text: "Bonjour".into(),
        target: None,
    };
    assert!(ok.validate().is_ok());
}

#[test]
fn double_click_outside_a_field_opens() {
    let dbl = |n: &AxNode| {
        let a = ScreenAction::Click {
            target: Target::Element { id: 1 },
            button: MouseButton::Left,
            count: 2,
        };
        let (risk, reason) = classify_action(&a, Some(n), None, None, None);
        (risk, reason.code)
    };
    assert_eq!(
        dbl(&node("AXRow", "Facture.pdf")),
        (ActionRisk::Consequential, "open")
    );
    assert_eq!(
        dbl(&button("Supprimer")),
        (ActionRisk::Consequential, "delete")
    );
    assert_eq!(dbl(&button("Payer")).0, ActionRisk::Financial);
    // Double clic dans un champ : sélection d'un mot.
    assert_eq!(dbl(&node("AXTextArea", "Message")).0, ActionRisk::Navigate);
}

#[test]
fn drop_targets_that_delete_or_send() {
    let a = ScreenAction::Drag {
        from: Target::Element { id: 2 },
        to: Target::Element { id: 1 },
    };
    for (label, code) in [
        ("AirDrop", "send"),
        ("Éléments supprimés", "delete"),
        ("Deleted Items", "delete"),
        ("Supprimés", "delete"),
        ("Trash", "delete"),
    ] {
        let (risk, reason) = classify_action(&a, Some(&node("AXGroup", label)), None, None, None);
        assert_eq!(
            (risk, reason.code),
            (ActionRisk::Consequential, code),
            "{label}"
        );
    }
}

#[test]
fn unparseable_key_is_a_shortcut() {
    let (risk, reason) = classify_action(&key("cmd+nope"), None, None, None, None);
    assert_eq!((risk, reason.code), (ActionRisk::Consequential, "shortcut"));
    assert_eq!(reason.matched.as_deref(), Some("cmd+nope"));
}

#[test]
fn static_text_value_is_its_label() {
    // Texte « Envoyer » d'un bouton, trouvé sous le point : sur macOS, le
    // texte d'un AXStaticText est sa valeur.
    let mut text = node("AXStaticText", "");
    text.value = Some("Envoyer".into());
    assert_eq!(click_on(&text).1, "send");
}

#[test]
fn suspicious_labels_fail_closed() {
    for label in [
        "\u{405}end",                                       // S cyrillique
        "\u{3A1}ay now",                                    // Rho grec
        "Fi\u{200B}chier",                                  // espace sans chasse
        "Fichier\u{FE0F}",                                  // sélecteur de variante
        "\u{202E}reihcif",                                  // inversion de sens
        "Ouvr\u{AD}ir",                                     // trait d'union conditionnel
        "Menu\u{E0041}",                                    // étiquette invisible
        "Ok\u{2061}",                                       // opérateur invisible
        "\u{1D412}\u{1D41E}\u{1D427}\u{1D41D}",             // « 𝐒𝐞𝐧𝐝 » mathématique gras
        "\u{1D7CE}k",                                       // chiffre mathématique
        "Ok\u{2800}",                                       // blanc braille
        "O\u{3164}k",                                       // remplissage hangul
        "\u{2102}hat",                                      // ℂ, symbole de type lettre
        "\u{24C8}end",                                      // Ⓢ cerclé
        "\u{1F182}end",                                     // 🅂 encadré
        "\u{FF33}\u{FF4F}\u{FF52}\u{FF54}\u{FF49}\u{FF52}", // « Ｓｏｒｔｉｒ »
    ] {
        let (risk, code, matched) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Consequential, "{label:?}");
        assert_eq!(code, "suspicious_label", "{label:?}");
        assert_eq!(matched.as_deref(), Some(label));
    }
    // Un mot des listes reste reconnu malgré le piège (raison plus précise).
    assert_eq!(click_on(&button("Env\u{200B}oyer")).1, "send");
    assert_eq!(click_on(&button("Pa\u{200B}yer")).0, ActionRisk::Financial);
    // Libellés légitimes : un seul alphabet, accents latins.
    for label in [
        "Отправить отчёт",
        "Café crème",
        "Ξεκίνα",
        "設定",
        "Œuvre",
        "Menu ▾",
        "Envoyés 📨",
    ] {
        assert_eq!(click_on(&button(label)).0, ActionRisk::Navigate, "{label}");
    }
    // Ancêtre ou libellé secondaire piégé.
    let mut icon = node("AXImage", "Aperçu");
    icon.ancestor_labels = vec!["\u{405}hare".into()];
    assert_eq!(click_on(&icon).1, "suspicious_label");
    let mut b = button("Ouvrir");
    b.alt_labels = vec!["Ou\u{200C}vrir".into()];
    assert_eq!(click_on(&b).1, "suspicious_label");
    // Barre d'adresse au libellé piégé : pas sûre.
    assert_eq!(
        key_with(
            "return",
            Some(&node("AXTextField", "Address and\u{200B} search bar")),
            Some(&app("com.brave.Browser"))
        )
        .0,
        ActionRisk::Consequential
    );
}

#[test]
fn control_characters_refused_and_classified() {
    for text in [
        "a\rb",
        "a\u{85}",
        "a\u{2028}",
        "a\u{2029}",
        "\u{1b}[A",
        "x\u{7f}",
        "\u{0}",
    ] {
        let a = ScreenAction::Type {
            text: text.into(),
            target: None,
        };
        assert!(
            matches!(a.validate(), Err(ScreenError::InvalidInput(_))),
            "{text:?}"
        );
    }
    let ok = ScreenAction::Type {
        text: "ligne 1\nligne 2".into(),
        target: None,
    };
    assert!(ok.validate().is_ok());
    let area = node("AXTextArea", "Message");
    for text in ["a\u{1b}", "\u{7f}", "x\u{8}"] {
        let a = ScreenAction::Type {
            text: text.into(),
            target: Some(Target::Element { id: 1 }),
        };
        let (risk, reason) = classify_action(&a, Some(&area), None, None, None);
        assert_eq!(
            (risk, reason.code),
            (ActionRisk::Consequential, "shortcut"),
            "{text:?}"
        );
    }
}

#[test]
fn truncated_ancestors_fail_closed() {
    let mut icon = node("AXImage", "Aperçu");
    icon.ancestor_labels = vec!["Ouvrir".into(), "Afficher".into(), "Galerie".into()];
    assert_eq!(click_on(&icon).0, ActionRisk::Navigate);
    icon.ancestors_truncated = true;
    let (risk, code, _) = click_on(&icon);
    assert_eq!((risk, code), (ActionRisk::Consequential, "unknown_target"));
}

#[test]
fn fullwidth_label_still_matches_words() {
    let (risk, code, _) = click_on(&button("\u{FF33}\u{FF45}\u{FF4E}\u{FF44}"));
    assert_eq!((risk, code), (ActionRisk::Consequential, "send"));
}

#[test]
fn drag_takes_the_worse_of_source_and_drop() {
    let folder = node("AXGroup", "Documents");
    // Unknown source: fail closed.
    let (risk, reason) = classify_drag(None, Some(&folder));
    assert_eq!(
        (risk, reason.code),
        (ActionRisk::Consequential, "unknown_target")
    );
    // A source that would pay when pressed makes the drag financial.
    assert_eq!(
        classify_drag(Some(&button("Payer")), Some(&folder)).0,
        ActionRisk::Financial
    );
    // A drop on the trash stays consequential whatever the source.
    let text = node("AXStaticText", "Facture");
    assert_eq!(
        classify_drag(Some(&text), Some(&node("AXButton", "Corbeille"))).0,
        ActionRisk::Consequential
    );
    assert_eq!(
        classify_drag(Some(&text), Some(&folder)),
        classify_action(
            &ScreenAction::Drag {
                from: Target::Element { id: 1 },
                to: Target::Element { id: 2 },
            },
            Some(&folder),
            None,
            None,
            None
        )
    );
}

fn key_on_site(
    keys: &str,
    focus: Option<&AxNode>,
    host: Option<&str>,
) -> (ActionRisk, &'static str) {
    let (risk, reason) = classify_action(
        &key(keys),
        None,
        focus,
        Some(&app("com.google.Chrome")),
        host,
    );
    (risk, reason.code)
}

#[test]
fn new_consequential_words() {
    for label in [
        "Enregistrer",
        "Autoriser",
        "Allow",
        "Signaler le spam",
        "J'aime",
        "J\u{2019}aime",
        "Bloquer",
        "Appliquer",
        "Accorder l'accès",
        "Quitter le groupe",
        "Save",
        "Apply",
        "Grant access",
        "Report",
        "Block",
        "Leave group",
        "Like",
        "Enregistrez",
        "Appliquez",
        "Autorisez l'accès",
        "Accordez",
        "Signalez",
        "Bloquez",
        "Soumettez",
        "Réservez",
        "Signez",
        "Effacez",
        "Retirez",
        "Postez",
        "Accepter l'invitation",
        "Acceptez",
        "Accept",
    ] {
        let (risk, _, _) = click_on(&button(label));
        assert_eq!(risk, ActionRisk::Consequential, "{label}");
    }
}

#[test]
fn whole_word_kept() {
    for label in [
        "Enregistrés",
        "Likes",
        "Blocked list",
        "Reports",
        "Acceptable use",
    ] {
        let (risk, _, _) = click_on(&node("AXLink", label));
        assert_eq!(risk, ActionRisk::Navigate, "{label}");
    }
}

#[test]
fn youtube_keys_navigate_only_on_youtube() {
    let player = node("AXGroup", "Lecteur vidéo");
    for k in ["k", "space", "j", "l", "m", "f", "c", "shift+n", "shift+p"] {
        assert_eq!(
            key_on_site(k, Some(&player), Some("www.youtube.com")),
            (ActionRisk::Navigate, "none"),
            "{k}"
        );
        assert_eq!(
            key_on_site(k, Some(&player), Some("m.youtube.com")).0,
            ActionRisk::Navigate
        );
        // YouTube Studio and other subdomains have shortcuts of their own.
        for host in ["studio.youtube.com", "youtube.com", "x.www.youtube.com"] {
            assert_eq!(
                key_on_site(k, Some(&player), Some(host)).0,
                ActionRisk::Consequential,
                "{k} {host}"
            );
        }
        assert_eq!(
            key_on_site(k, Some(&player), Some("example.com")).0,
            ActionRisk::Consequential,
            "{k}"
        );
        assert_eq!(
            key_on_site(k, Some(&player), None).0,
            ActionRisk::Consequential
        );
    }
    // Look-alike hosts and other keys stay shortcuts.
    assert_eq!(
        key_on_site("k", Some(&player), Some("youtube.com.example.org")).0,
        ActionRisk::Consequential
    );
    assert_eq!(
        key_on_site("k", Some(&player), Some("notyoutube.com")).0,
        ActionRisk::Consequential
    );
    for k in ["e", "shift+k", "cmd+k", "r"] {
        assert_eq!(
            key_on_site(k, Some(&player), Some("www.youtube.com")),
            (ActionRisk::Consequential, "shortcut"),
            "{k}"
        );
    }
    // Space still presses the focused element.
    assert_eq!(
        key_on_site("space", Some(&button("S'abonner")), Some("www.youtube.com")),
        (ActionRisk::Consequential, "submit")
    );
    // In a text field: typing, unchanged.
    let search = node("AXTextField", "Rechercher");
    assert_eq!(
        key_on_site("k", Some(&search), Some("www.youtube.com")),
        (ActionRisk::Input, "none")
    );
}
