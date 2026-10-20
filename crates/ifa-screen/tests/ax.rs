//! Arbre d'accessibilité : budget, visibilité, champs secrets jamais lus.

use std::time::{Duration, Instant};

use ifa_screen::fakes::FakeAx;
use ifa_screen::{
    build_snapshot, build_snapshot_with_clock, fill_titles_from_ax, is_secure, AppInfo, AxAttrs,
    AxBudget, AxRef, AxSnapshot, AxSource, Point, Rect, ScreenError, WindowInfo,
    AX_LABEL_MAX_CHARS, AX_MAX_JSON_BYTES,
};

const PID: i32 = 42;

fn window_rect() -> Rect {
    Rect::new(100.0, 100.0, 800.0, 600.0)
}

fn attrs(role: &str, title: Option<&str>, frame: Rect) -> AxAttrs {
    AxAttrs {
        role: role.into(),
        title: title.map(str::to_string),
        frame: Some(frame),
        enabled: true,
        ..AxAttrs::default()
    }
}

fn button(title: &str, frame: Rect) -> AxAttrs {
    AxAttrs {
        actions: vec!["AXPress".into()],
        ..attrs("AXButton", Some(title), frame)
    }
}

fn secure_field(value: &str) -> AxAttrs {
    AxAttrs {
        subrole: Some("AXSecureTextField".into()),
        value: Some(value.into()),
        ..attrs("AXTextField", None, Rect::new(150.0, 200.0, 200.0, 24.0))
    }
}

/// Faux avec une fenêtre active (titre « Connexion ») et sa racine.
fn fake_with_window() -> (FakeAx, AxRef) {
    let fake = FakeAx::new();
    let root = fake.add(None, attrs("AXWindow", Some("Connexion"), window_rect()));
    fake.set_window(PID, root);
    (fake, root)
}

fn snapshot(fake: &FakeAx) -> AxSnapshot {
    build_snapshot(fake, PID, window_rect(), AxBudget::DEFAULT)
        .unwrap()
        .0
}

#[test]
fn secure_field_value_never_requested() {
    let (fake, root) = fake_with_window();
    let field = fake.add(Some(root), secure_field("hunter2-secret"));
    let text = fake.add(
        Some(root),
        AxAttrs {
            value: Some("Bonjour".into()),
            ..attrs("AXStaticText", None, Rect::new(150.0, 150.0, 100.0, 20.0))
        },
    );

    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();

    let calls = fake.attr_calls();
    assert!(calls.contains(&(field, false)));
    assert!(!calls.contains(&(field, true)), "{calls:?}");
    // La valeur d'un élément ordinaire est demandée.
    assert!(calls.contains(&(text, true)));

    let id = index.iter().find(|(_, r)| **r == field).map(|(id, _)| *id);
    let node = snap.nodes.iter().find(|n| Some(n.id) == id).unwrap();
    assert!(node.secure);
    assert_eq!(node.value, None);
    assert_eq!(node.role, "AXTextField");
    let text_node = snap
        .nodes
        .iter()
        .find(|n| n.role == "AXStaticText")
        .unwrap();
    assert_eq!(text_node.value.as_deref(), Some("Bonjour"));

    let json = serde_json::to_string(&snap).unwrap();
    assert!(!json.contains("hunter2"));
    assert!(!format!("{snap:?}").contains("hunter2"));
}

#[test]
fn web_password_input_is_secure() {
    // Safari et Chrome : `<input type="password">` = AXTextField de
    // sous-rôle AXSecureTextField, dans une zone web.
    let (fake, root) = fake_with_window();
    let web = fake.add(
        Some(root),
        AxAttrs {
            url: Some("https://exemple.org/connexion".into()),
            ..attrs("AXWebArea", None, window_rect())
        },
    );
    let group = fake.add(Some(web), attrs("AXGroup", None, window_rect()));
    let input = fake.add(
        Some(group),
        AxAttrs {
            placeholder: Some("Votre mot de passe".into()),
            ..secure_field("motdepasse123")
        },
    );
    let snap = snapshot(&fake);
    assert!(!fake.attr_calls().contains(&(input, true)));
    let node = snap.nodes.iter().find(|n| n.secure).unwrap();
    assert_eq!(node.value, None);
    assert_eq!(node.label, "Votre mot de passe");
    assert_eq!(snap.url.as_deref(), Some("https://exemple.org/connexion"));
    assert_eq!(snap.window_title.as_deref(), Some("Connexion"));

    let field = |role: &str, subrole: Option<&str>, label: Option<&str>| AxAttrs {
        role: role.into(),
        subrole: subrole.map(str::to_string),
        placeholder: label.map(str::to_string),
        ..AxAttrs::default()
    };
    assert!(is_secure(&field("AXSecureTextField", None, None)));
    assert!(is_secure(&field(
        "AXTextField",
        Some("AXSecureTextField"),
        None
    )));
    assert!(!is_secure(&field("AXTextField", None, None)));
    // Mot de passe affiché en clair, code reçu : secrets par leur libellé.
    for label in [
        "Mot de passe",
        "mot-de-passe",
        "Password",
        "user_pwd",
        "Kennwort",
        "Senha",
        "Wachtwoord",
        "Code de vérification",
        "Code d'accès",
        "Code à usage unique",
        "Recovery code",
        "Code PIN",
        "CVV",
        "Contraseña",
    ] {
        assert!(
            is_secure(&field("AXTextField", None, Some(label))),
            "{label}"
        );
    }
    for label in ["Rechercher sur Pinterest", "Code postal", "Nom", "Passer"] {
        assert!(
            !is_secure(&field("AXTextField", None, Some(label))),
            "{label}"
        );
    }
    // Libellé porté par un autre élément (`AXTitleUIElement`).
    let labelled = AxAttrs {
        role: "AXTextField".into(),
        labelled_by: Some("Mot de passe :".into()),
        ..AxAttrs::default()
    };
    assert!(is_secure(&labelled));
    // Rôle ou libellé illisible : secret dans le doute.
    let uncertain = AxAttrs {
        role: "AXButton".into(),
        uncertain: true,
        ..AxAttrs::default()
    };
    assert!(is_secure(&uncertain));
    // Un bouton « Mot de passe oublié » n'est pas un champ.
    assert!(!is_secure(&field(
        "AXButton",
        None,
        Some("Mot de passe oublié")
    )));
}

#[test]
fn password_like_field_value_never_requested() {
    let (fake, root) = fake_with_window();
    let shown = fake.add(
        Some(root),
        AxAttrs {
            title: Some("Mot de passe".into()),
            value: Some("en-clair-123".into()),
            ..attrs("AXTextField", None, Rect::new(150.0, 200.0, 200.0, 24.0))
        },
    );
    let snap = snapshot(&fake);
    assert!(!fake.attr_calls().contains(&(shown, true)));
    let node = snap.nodes.iter().find(|n| n.role == "AXTextField").unwrap();
    assert!(node.secure);
    assert_eq!(node.value, None);
}

#[test]
fn budget_limits_nodes_and_depth() {
    let (fake, root) = fake_with_window();
    for i in 0..2_000 {
        let x = 100.0 + f64::from(i % 40) * 20.0;
        let y = 100.0 + f64::from(i / 40) * 10.0;
        fake.add(
            Some(root),
            button(&format!("b{i}"), Rect::new(x, y, 18.0, 9.0)),
        );
    }
    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    assert_eq!(snap.nodes.len(), 300);
    assert_eq!(index.len(), 300);
    assert!(snap.truncated);
    // Seules les poignées de l'index restent gardées.
    let mut kept = fake.kept().unwrap();
    kept.sort_by_key(|r| r.0);
    let mut refs: Vec<AxRef> = index.values().copied().collect();
    refs.sort_by_key(|r| r.0);
    assert_eq!(kept, refs);
    // Numéros 0..n, dans l'ordre des nœuds.
    for (i, n) in snap.nodes.iter().enumerate() {
        assert_eq!(n.id as usize, i);
        assert!(index.contains_key(&n.id));
    }

    // Profondeur : une chaîne de 40 groupes titrés.
    let (fake, root) = fake_with_window();
    let mut parent = root;
    for i in 0..40 {
        parent = fake.add(
            Some(parent),
            attrs("AXGroup", Some(&format!("g{i}")), window_rect()),
        );
    }
    let snap = snapshot(&fake);
    assert!(snap.truncated);
    assert_eq!(snap.nodes.iter().map(|n| n.depth).max(), Some(30));
    assert_eq!(snap.nodes.len(), 31);

    // Un petit arbre complet n'est pas tronqué.
    let (fake, root) = fake_with_window();
    fake.add(
        Some(root),
        button("OK", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    let snap = snapshot(&fake);
    assert!(!snap.truncated);
    assert_eq!(snap.nodes.len(), 2);
}

#[test]
fn offscreen_nodes_dropped() {
    let (fake, root) = fake_with_window();
    fake.add(
        Some(root),
        button("Visible", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    fake.add(
        Some(root),
        button("Hors fenêtre", Rect::new(2_000.0, 150.0, 80.0, 30.0)),
    );
    // Groupe hors de la fenêtre : son contenu n'est pas lu.
    let away = fake.add(
        Some(root),
        attrs("AXGroup", None, Rect::new(100.0, 900.0, 800.0, 400.0)),
    );
    let hidden = fake.add(
        Some(away),
        button("Caché", Rect::new(150.0, 950.0, 80.0, 30.0)),
    );
    // À cheval sur le bord : gardé, cadre réduit à la partie visible.
    fake.add(
        Some(root),
        button("Bord", Rect::new(850.0, 150.0, 100.0, 30.0)),
    );
    // Sans cadre : pas gardé, mais ses enfants sont lus.
    let frameless = fake.add(
        Some(root),
        AxAttrs {
            frame: None,
            ..button("Sans cadre", window_rect())
        },
    );
    fake.add(
        Some(frameless),
        button("Dans sans cadre", Rect::new(300.0, 300.0, 50.0, 20.0)),
    );
    // Ni libellé, ni valeur, ni action utile : pas gardé.
    fake.add(
        Some(root),
        AxAttrs {
            actions: vec!["AXShowMenu".into(), "AXScrollToVisible".into()],
            ..attrs("AXGroup", None, Rect::new(150.0, 400.0, 50.0, 50.0))
        },
    );
    // Champ sans libellé : gardé.
    fake.add(
        Some(root),
        attrs("AXTextField", None, Rect::new(150.0, 500.0, 200.0, 24.0)),
    );

    let snap = snapshot(&fake);
    let labels: Vec<&str> = snap.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Connexion", "Visible", "Bord", "", "Dans sans cadre"],
        "{:?}",
        snap.nodes
    );
    let edge = &snap.nodes[2];
    assert_eq!(edge.frame, Rect::new(850.0, 150.0, 50.0, 30.0));
    assert!(edge.pressable);
    assert_eq!(snap.nodes[3].role, "AXTextField");
    assert!(!fake.attr_calls().iter().any(|(r, _)| *r == hidden));
}

#[test]
fn labels_truncated_utf8_safe() {
    let (fake, root) = fake_with_window();
    let long = format!("{}é{}", "a".repeat(AX_LABEL_MAX_CHARS - 2), "é".repeat(50));
    fake.add(
        Some(root),
        button(&long, Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    let value = "ç".repeat(500);
    fake.add(
        Some(root),
        AxAttrs {
            value: Some(value),
            ..attrs("AXTextArea", None, Rect::new(150.0, 200.0, 300.0, 200.0))
        },
    );
    // Blancs et retours à la ligne regroupés dans un libellé.
    fake.add(
        Some(root),
        button(
            "  Envoyer\n  le   message ",
            Rect::new(150.0, 450.0, 80.0, 30.0),
        ),
    );
    let snap = snapshot(&fake);
    let label = &snap.nodes[1].label;
    assert_eq!(label.chars().count(), AX_LABEL_MAX_CHARS);
    assert_eq!(label, &format!("{}é…", "a".repeat(AX_LABEL_MAX_CHARS - 2)));
    let value = snap.nodes[2].value.as_deref().unwrap();
    assert_eq!(value.chars().count(), 200);
    assert!(value.ends_with("ç…"));
    assert_eq!(snap.nodes[3].label, "Envoyer le message");
}

#[test]
fn slow_ax_stops_at_budget() {
    let (fake, root) = fake_with_window();
    for i in 0..2_000 {
        fake.add(
            Some(root),
            button(&format!("b{i}"), Rect::new(150.0, 150.0, 10.0, 10.0)),
        );
    }
    fake.set_delay(Duration::from_millis(50));
    let t0 = Instant::now();
    let clock = || t0 + fake.elapsed();
    let (snap, _) =
        build_snapshot_with_clock(&fake, PID, window_rect(), AxBudget::DEFAULT, &clock).unwrap();
    assert!(snap.truncated);
    assert!(
        fake.elapsed() <= Duration::from_millis(600),
        "{:?}",
        fake.elapsed()
    );
    assert!(!snap.nodes.is_empty());
    assert!(snap.nodes.len() < 20);
}

#[test]
fn signature_changes_with_value() {
    let (fake, root) = fake_with_window();
    let field = fake.add(
        Some(root),
        AxAttrs {
            value: Some("Bonjour".into()),
            ..attrs(
                "AXTextField",
                Some("Message"),
                Rect::new(150.0, 150.0, 200.0, 24.0),
            )
        },
    );
    let a = snapshot(&fake);
    let b = snapshot(&fake);
    assert_eq!(a.signature, b.signature);
    fake.set_attrs(
        field,
        AxAttrs {
            value: Some("Bonjour Fa".into()),
            ..attrs(
                "AXTextField",
                Some("Message"),
                Rect::new(150.0, 150.0, 200.0, 24.0),
            )
        },
    );
    let c = snapshot(&fake);
    assert_ne!(a.signature, c.signature);
}

#[test]
fn json_stays_within_budget() {
    let (fake, root) = fake_with_window();
    // Caractères de contrôle : 6 octets chacun une fois échappés en JSON.
    let heavy = "\u{1}".repeat(400);
    for i in 0..299 {
        fake.add(
            Some(root),
            AxAttrs {
                value: Some(heavy.clone()),
                ..attrs(
                    "AXTextField",
                    Some(&format!("{i}{}", "\u{2}".repeat(200))),
                    Rect::new(150.0, 150.0, 10.0, 10.0),
                )
            },
        );
    }
    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    let len = serde_json::to_vec(&snap).unwrap().len();
    assert!(len <= AX_MAX_JSON_BYTES, "{len}");
    assert!(snap.truncated);
    assert!(snap.nodes.len() > 50, "{}", snap.nodes.len());
    assert_eq!(index.len(), snap.nodes.len());
    assert!(snap.nodes.iter().all(|n| index.contains_key(&n.id)));
}

#[test]
fn unreadable_element_is_skipped() {
    let (fake, root) = fake_with_window();
    let broken = fake.add(
        Some(root),
        button("Figé", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    fake.add(
        Some(broken),
        button("Dessous", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    fake.add(
        Some(root),
        button("OK", Rect::new(300.0, 150.0, 80.0, 30.0)),
    );
    fake.break_element(broken);
    let snap = snapshot(&fake);
    let labels: Vec<&str> = snap.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(labels, ["Connexion", "OK"]);
    assert!(snap.truncated);
}

#[test]
fn no_focused_window_gives_empty_tree() {
    let fake = FakeAx::new();
    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    assert!(snap.nodes.is_empty());
    assert!(index.is_empty());
    assert!(!snap.truncated);
    assert_eq!(snap.window_title, None);
}

#[test]
fn snapshot_json_is_camel_case() {
    let (fake, root) = fake_with_window();
    fake.add(
        Some(root),
        button("OK", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    let json = serde_json::to_value(snapshot(&fake)).unwrap();
    assert!(json.get("windowTitle").is_some());
    let node = &json["nodes"][1];
    assert_eq!(node["label"], "OK");
    assert_eq!(node["pressable"], true);
    assert!(node.get("depth").is_some());
}

fn window(pid: i32, id: u32, bounds: Rect, title: Option<&str>) -> WindowInfo {
    WindowInfo {
        id,
        owner: AppInfo {
            pid,
            bundle_id: Some("com.brave.Browser".into()),
            name: "Brave".into(),
        },
        bounds,
        layer: 0,
        title: title.map(str::to_string),
        on_screen: true,
    }
}

#[test]
fn ax_titles_fill_unknown_window_titles() {
    let a = Rect::new(0.0, 25.0, 800.0, 600.0);
    let b = Rect::new(820.0, 25.0, 600.0, 400.0);
    let c = Rect::new(50.0, 50.0, 300.0, 300.0);
    let mut windows = vec![
        window(PID, 1, a, None),
        window(PID, 2, b, Some("")),
        window(PID, 3, c, None),
        window(7, 4, a, None),
        window(PID, 5, Rect::new(1.0, 1.0, 10.0, 10.0), Some("Connu")),
    ];
    let ax = vec![
        // Arrondi d'un demi-point toléré.
        (
            Rect::new(0.5, 25.0, 800.0, 600.0),
            Some("Nouvel onglet - Private".to_string()),
        ),
        (b, Some("Accueil".to_string())),
        // Deux fenêtres aux mêmes bornes, titres différents : ambigu.
        (c, Some("Un".to_string())),
        (c, Some("Deux".to_string())),
        (Rect::new(1.0, 1.0, 10.0, 10.0), Some("Autre".to_string())),
    ];
    fill_titles_from_ax(&mut windows, PID, &ax);
    let titles: Vec<Option<&str>> = windows.iter().map(|w| w.title.as_deref()).collect();
    assert_eq!(
        titles,
        [
            Some("Nouvel onglet - Private"),
            Some("Accueil"),
            None,
            None, // autre application
            Some("Connu"),
        ]
    );
}

#[test]
fn secure_field_children_never_visited() {
    let (fake, root) = fake_with_window();
    let field = fake.add(Some(root), secure_field("hunter2-secret"));
    // Certains champs exposent le texte affiché (en clair) comme enfant.
    let shown = fake.add(
        Some(field),
        AxAttrs {
            value: Some("hunter2-secret".into()),
            title: Some("hunter2-secret".into()),
            ..attrs("AXStaticText", None, Rect::new(150.0, 200.0, 200.0, 24.0))
        },
    );
    let (snap, _) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    assert!(!fake.attr_calls().iter().any(|(r, _)| *r == shown));
    let json = serde_json::to_string(&snap).unwrap();
    assert!(!json.contains("hunter2"), "{json}");
}

#[test]
fn uncertain_element_value_never_requested() {
    let (fake, root) = fake_with_window();
    // Rôle et sous-rôle illisibles (délai) : peut-être un champ secret.
    let unknown = fake.add(
        Some(root),
        AxAttrs {
            uncertain: true,
            value: Some("peut-etre-secret".into()),
            ..attrs("AXTextField", None, Rect::new(150.0, 200.0, 200.0, 24.0))
        },
    );
    let child = fake.add(
        Some(unknown),
        AxAttrs {
            value: Some("peut-etre-secret".into()),
            ..attrs("AXStaticText", None, Rect::new(150.0, 200.0, 200.0, 24.0))
        },
    );
    let (snap, _) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    let calls = fake.attr_calls();
    assert!(!calls.contains(&(unknown, true)));
    assert!(!calls.iter().any(|(r, _)| *r == child));
    assert!(snap.truncated);
    let node = snap.nodes.iter().find(|n| n.role == "AXTextField").unwrap();
    assert!(node.secure);
    assert_eq!(node.value, None);
    assert!(!serde_json::to_string(&snap).unwrap().contains("peut-etre"));
}

#[test]
fn element_turning_secure_between_reads_keeps_no_value() {
    let (fake, root) = fake_with_window();
    let plain = attrs(
        "AXTextField",
        Some("Saisie"),
        Rect::new(150.0, 200.0, 200.0, 24.0),
    );
    let field = fake.add(Some(root), plain.clone());
    fake.add(
        Some(field),
        AxAttrs {
            value: Some("en-clair-456".into()),
            ..attrs("AXStaticText", None, Rect::new(150.0, 200.0, 200.0, 24.0))
        },
    );
    // Entre les deux lectures, la page masque le champ (type="password").
    fake.set_attrs_on_value_read(
        field,
        AxAttrs {
            subrole: Some("AXSecureTextField".into()),
            value: Some("en-clair-456".into()),
            ..plain
        },
    );
    let (snap, _) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    let node = snap.nodes.iter().find(|n| n.role == "AXTextField").unwrap();
    assert!(node.secure);
    assert_eq!(node.value, None);
    assert!(!serde_json::to_string(&snap).unwrap().contains("en-clair"));
}

#[test]
fn children_error_marks_truncated() {
    let (fake, root) = fake_with_window();
    let group = fake.add(
        Some(root),
        button("Groupe", Rect::new(150.0, 150.0, 300.0, 300.0)),
    );
    fake.add(
        Some(group),
        button("Dessous", Rect::new(160.0, 160.0, 80.0, 30.0)),
    );
    fake.add(
        Some(root),
        button("OK", Rect::new(500.0, 150.0, 80.0, 30.0)),
    );
    fake.break_children(group);
    let snap = snapshot(&fake);
    let labels: Vec<&str> = snap.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(labels, ["Connexion", "Groupe", "OK"]);
    assert!(snap.truncated);
}

#[test]
fn zero_size_container_children_are_walked() {
    // Certaines pages web exposent des groupes de taille nulle, hors de la
    // fenêtre, dont les enfants sont visibles.
    let (fake, root) = fake_with_window();
    let empty = fake.add(
        Some(root),
        attrs("AXGroup", None, Rect::new(5_000.0, 5_000.0, 0.0, 0.0)),
    );
    fake.add(
        Some(empty),
        button("Visible", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    let snap = snapshot(&fake);
    let labels: Vec<&str> = snap.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(labels, ["Connexion", "Visible"]);
}

#[test]
fn ax_title_never_fills_two_windows_with_same_bounds() {
    let a = Rect::new(0.0, 25.0, 800.0, 600.0);
    // Deux fenêtres Core Graphics aux mêmes bornes (onglets empilés,
    // fenêtre privée derrière une ordinaire), une seule lue par
    // l'accessibilité : aucune ne reçoit son titre.
    let mut windows = vec![window(PID, 1, a, None), window(PID, 2, a, None)];
    fill_titles_from_ax(&mut windows, PID, &[(a, Some("Accueil".to_string()))]);
    assert!(windows.iter().all(|w| w.title.is_none()));
}

#[test]
fn value_not_read_when_time_runs_out() {
    let (fake, root) = fake_with_window();
    let field = fake.add(
        Some(root),
        AxAttrs {
            value: Some("Bonjour".into()),
            ..attrs(
                "AXTextField",
                Some("Message"),
                Rect::new(150.0, 150.0, 200.0, 24.0),
            )
        },
    );
    // 50 ms par appel : fenêtre (50), racine (100), enfants (150), champ
    // (200) ; l'échéance de 200 ms tombe juste avant la lecture de la valeur.
    fake.set_delay(Duration::from_millis(50));
    let budget = AxBudget {
        max_ms: 200,
        ..AxBudget::DEFAULT
    };
    let t0 = Instant::now();
    let clock = || t0 + fake.elapsed();
    let (snap, _) = build_snapshot_with_clock(&fake, PID, window_rect(), budget, &clock).unwrap();
    let calls = fake.attr_calls();
    assert!(calls.contains(&(field, false)), "{calls:?}");
    assert!(!calls.contains(&(field, true)), "{calls:?}");
    assert!(snap.truncated);
    assert!(snap.nodes.iter().all(|n| n.value.is_none()));
}

#[test]
fn handles_from_element_at_go_stale_after_snapshot() {
    let (fake, root) = fake_with_window();
    let ok = fake.add(
        Some(root),
        button("OK", Rect::new(150.0, 150.0, 80.0, 30.0)),
    );
    // Hors fenêtre : jamais dans l'index.
    let away = fake.add(
        Some(root),
        button("Loin", Rect::new(2_000.0, 150.0, 80.0, 30.0)),
    );
    let hit = fake
        .element_at(Point {
            x: 2_010.0,
            y: 160.0,
        })
        .unwrap()
        .unwrap();
    assert_eq!(hit, away);
    fake.set_focused(Some(away));
    let focused = fake.focused_element().unwrap().unwrap();
    assert!(fake.press(hit).is_ok());

    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    // Poignées hors de l'instantané : périmées, erreur nette.
    assert_eq!(fake.press(hit), Err(ScreenError::StaleSnapshot));
    assert_eq!(fake.set_focus(focused), Err(ScreenError::StaleSnapshot));
    assert_eq!(fake.attrs(hit, false), Err(ScreenError::StaleSnapshot));
    // Celles de l'index restent valables.
    let id = snap.nodes.iter().find(|n| n.label == "OK").unwrap().id;
    assert_eq!(index[&id], ok);
    assert!(fake.press(ok).is_ok());
    // Redemandée, la poignée redevient valable.
    let again = fake
        .element_at(Point {
            x: 2_010.0,
            y: 160.0,
        })
        .unwrap()
        .unwrap();
    assert!(fake.press(again).is_ok());
}

#[test]
fn web_area_ancestor_label_and_alt_labels() {
    let (fake, root) = fake_with_window();
    let bar = fake.add(
        Some(root),
        attrs(
            "AXTextField",
            Some("Address and search bar"),
            Rect::new(150.0, 110.0, 400.0, 24.0),
        ),
    );
    let web = fake.add(
        Some(root),
        attrs(
            "AXWebArea",
            Some("Boutique"),
            Rect::new(100.0, 140.0, 800.0, 560.0),
        ),
    );
    let send = fake.add(
        Some(web),
        AxAttrs {
            description: Some("Envoyer le message".into()),
            labelled_by: Some("Envoyer le message".into()),
            ..button("Envoyer", Rect::new(200.0, 300.0, 80.0, 30.0))
        },
    );
    // Élément cliquable sans libellé dans le bouton (div d'une page).
    let inner = fake.add(
        Some(send),
        AxAttrs {
            actions: vec!["AXPress".into()],
            ..attrs("AXGroup", None, Rect::new(210.0, 305.0, 20.0, 20.0))
        },
    );
    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    let node_of = |r: AxRef| {
        let id = index.iter().find(|(_, x)| **x == r).map(|(id, _)| *id);
        snap.nodes
            .iter()
            .find(|n| Some(n.id) == id)
            .unwrap()
            .clone()
    };
    let bar = node_of(bar);
    assert!(!bar.in_web_area);
    assert!(bar.ancestor_labels.is_empty());
    assert!(bar.alt_labels.is_empty());
    assert!(node_of(web).in_web_area);
    let send = node_of(send);
    assert!(send.in_web_area);
    assert_eq!(send.label, "Envoyer");
    assert_eq!(send.alt_labels, vec!["Envoyer le message".to_string()]);
    let inner = node_of(inner);
    assert!(inner.in_web_area);
    assert_eq!(inner.label, "");
    assert_eq!(inner.ancestor_labels, vec!["Envoyer".to_string()]);
    // Champs par défaut absents du JSON, et relus par défaut.
    let json = serde_json::to_value(&bar).unwrap();
    for key in ["inWebArea", "ancestorLabels", "altLabels"] {
        assert!(json.get(key).is_none(), "{key}");
    }
    let back: ifa_screen::AxNode = serde_json::from_value(json).unwrap();
    assert_eq!(back, bar);
    let json = serde_json::to_value(&inner).unwrap();
    assert_eq!(json["inWebArea"], true);
    assert_eq!(json["ancestorLabels"], serde_json::json!(["Envoyer"]));
}

#[test]
fn ancestor_labels_meaningful_nearest_first_and_bounded() {
    let (fake, root) = fake_with_window();
    let frame = Rect::new(200.0, 200.0, 100.0, 40.0);
    let pressable = |label: Option<&str>| AxAttrs {
        actions: vec!["AXPress".into()],
        ..attrs("AXGroup", label, frame)
    };
    let a = fake.add(Some(root), pressable(Some("Payer")));
    let b = fake.add(Some(a), pressable(Some("Envoyer")));
    // Libellé sans lettre ni chiffre : non transmis, les ancêtres restent.
    let c = fake.add(Some(b), pressable(Some("…")));
    let d = fake.add(Some(c), pressable(Some("Partager")));
    let e = fake.add(Some(d), pressable(Some("Ouvrir")));
    let leaf = fake.add(Some(e), pressable(None));
    // Ancêtre non pressable : ignoré.
    let plain = fake.add(Some(root), attrs("AXGroup", Some("Section"), frame));
    let under_plain = fake.add(Some(plain), pressable(None));
    let (snap, index) = build_snapshot(&fake, PID, window_rect(), AxBudget::DEFAULT).unwrap();
    let node_of = |r: AxRef| {
        let id = index.iter().find(|(_, x)| **x == r).map(|(id, _)| *id);
        snap.nodes
            .iter()
            .find(|n| Some(n.id) == id)
            .unwrap()
            .clone()
    };
    assert_eq!(node_of(c).ancestor_labels, vec!["Envoyer", "Payer"]);
    assert_eq!(node_of(d).ancestor_labels, vec!["Envoyer", "Payer"]);
    assert_eq!(
        node_of(leaf).ancestor_labels,
        vec!["Ouvrir", "Partager", "Envoyer"]
    );
    assert!(node_of(under_plain).ancestor_labels.is_empty());
    // Quatre ancêtres utiles (Ouvrir, Partager, Envoyer, Payer) : le plus
    // lointain manque, le nœud le dit.
    assert!(node_of(leaf).ancestors_truncated);
    assert!(!node_of(e).ancestors_truncated);
    assert!(!node_of(d).ancestors_truncated);
}
