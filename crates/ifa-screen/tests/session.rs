//! Session d'observation et d'action : garde-fous dans l'ordre, relâchement
//! des touches, vérification de l'effet. Écran simulé (`FakeScreen`)
//! uniquement, sans OS.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ifa_screen::fakes::{FakeAction, FakeScreen, FAKE_IFA_PID};
use ifa_screen::{
    ActionRisk, AppInfo, AxAttrs, CaptureTarget, InputEvent, MouseButton, ObserveRequest,
    Permission, PermissionState, Point, PrivacyReason, RawFrame, Rect, ScreenAction, ScreenError,
    ScreenSession, Target, WebUrl, WindowInfo, AX_MAX_JSON_BYTES, MAX_IMAGE_BYTES,
};
use zeroize::Zeroizing;

fn start(screen: &FakeScreen) -> ScreenSession {
    ScreenSession::start(screen.backends(), screen.rules(), Box::new(|| {})).unwrap()
}

fn observe(session: &mut ScreenSession) -> ifa_screen::Observation {
    session.observe(ObserveRequest::default()).unwrap()
}

/// Numéro du nœud de libellé `label` dans l'observation.
fn node_id(obs: &ifa_screen::Observation, label: &str) -> u32 {
    obs.ax
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|n| n.label == label)
        .unwrap_or_else(|| panic!("nœud « {label} » absent"))
        .id
}

fn unicode_count(screen: &FakeScreen) -> usize {
    screen
        .poster
        .events()
        .iter()
        .filter(|e| matches!(e, InputEvent::Unicode(_)))
        .count()
}

fn input_events(screen: &FakeScreen) -> Vec<InputEvent> {
    screen
        .poster
        .events()
        .into_iter()
        .filter(|e| !matches!(e, InputEvent::Sleep(_)))
        .collect()
}

fn click_at(x: f64, y: f64) -> ScreenAction {
    ScreenAction::Click {
        target: Target::Point { x, y },
        button: MouseButton::Left,
        count: 1,
    }
}

#[cfg(target_os = "macos")] // for the macOS-id tests only
fn vault() -> AppInfo {
    AppInfo {
        pid: 300,
        bundle_id: Some("com.1password.1password".into()),
        name: "1Password".into(),
    }
}

#[test]
fn no_capture_without_permission() {
    let screen = FakeScreen::new();
    screen
        .permissions
        .set(Permission::ScreenRecording, PermissionState::Denied);
    let mut session = start(&screen);
    assert_eq!(
        session.observe(ObserveRequest::default()).err(),
        Some(ScreenError::PermissionMissing(Permission::ScreenRecording))
    );
    assert!(screen.capture.requests().is_empty());

    let obs = session
        .observe(ObserveRequest {
            image: false,
            ax: true,
            ..ObserveRequest::default()
        })
        .unwrap();
    assert!(obs.image.is_none());
    assert!(!obs.ax.unwrap().nodes.is_empty());
    assert_eq!(obs.app.pid, FakeScreen::EDITOR_PID);
    assert_eq!(obs.window_title.as_deref(), Some("Notes"));
    assert!(screen.capture.requests().is_empty());
}

#[test]
fn no_input_without_accessibility() {
    let screen = FakeScreen::new();
    screen
        .permissions
        .set(Permission::Accessibility, PermissionState::Denied);
    let err = ScreenSession::start(screen.backends(), screen.rules(), Box::new(|| {})).err();
    assert_eq!(
        err,
        Some(ScreenError::PermissionMissing(Permission::Accessibility))
    );
    assert!(!screen.watch.is_watching());
    assert!(screen.poster.events().is_empty());

    // Retirée pendant la session : rien n'est envoyé.
    screen
        .permissions
        .set(Permission::Accessibility, PermissionState::Granted);
    let mut session = start(&screen);
    assert!(screen.watch.is_watching());
    let obs = observe(&mut session);
    screen
        .permissions
        .set(Permission::Accessibility, PermissionState::Denied);
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::PermissionMissing(Permission::Accessibility))
    );
    assert!(screen.poster.events().is_empty());
    assert!(screen.ax.pressed().is_empty());
}

#[test]
fn refuses_click_on_ifa_window() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    // Centre de la bulle (770, 580) points → image ((770 - 100) × 1,6, (580 - 50) × 1,6).
    let action = click_at(1072.0, 848.0);
    assert_eq!(
        session
            .act(obs.snapshot_id, &action, ActionRisk::Financial)
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    assert!(screen.poster.events().is_empty());
    assert!(screen.ax.pressed().is_empty());
}

#[test]
fn refuses_keys_when_ifa_focused() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    // Champ de la bulle d'Ifa (panneau qui prend le clavier sans activer Ifa).
    let field = screen.ax.add(
        None,
        AxAttrs {
            role: "AXTextField".into(),
            frame: Some(Rect::new(700.0, 560.0, 100.0, 20.0)),
            enabled: true,
            focused: true,
            ..AxAttrs::default()
        },
    );
    screen.ax.set_pid(field, Some(FAKE_IFA_PID));
    screen.ax.set_focused(Some(field));
    let key = ScreenAction::Key {
        keys: "return".into(),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &key, ActionRisk::Financial)
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    let typing = ScreenAction::Type {
        text: "oui".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    assert!(screen.poster.events().is_empty());
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn refuses_act_when_denied_app_became_frontmost() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let mut windows = vec![WindowInfo {
        id: 30,
        owner: vault(),
        bounds: Rect::new(200.0, 100.0, 500.0, 400.0),
        layer: 0,
        title: Some("Coffre".into()),
        on_screen: true,
    }];
    windows.extend(screen.windows.windows.lock().unwrap().clone());
    screen.windows.set_windows(windows);
    screen.windows.set_frontmost(Some(vault()));
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert!(screen.poster.events().is_empty());
    // L'instantané est périmé : il faut réobserver (et l'observation est refusée).
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert_eq!(
        session.observe(ObserveRequest::default()).err(),
        Some(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert!(screen.poster.events().is_empty());
}

#[test]
fn stale_snapshot_refused() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
    let posted = screen.poster.events().len();
    // Deuxième action sur le même instantané.
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    // Instantané inconnu, ou plus ancien que le dernier.
    let first = observe(&mut session);
    let second = observe(&mut session);
    assert!(second.snapshot_id > first.snapshot_id);
    for id in [first.snapshot_id, second.snapshot_id + 1] {
        assert_eq!(
            session
                .act(id, &click_at(640.0, 480.0), ActionRisk::Financial)
                .err(),
            Some(ScreenError::StaleSnapshot)
        );
        assert_eq!(
            session.classify(id, &click_at(640.0, 480.0)).err(),
            Some(ScreenError::StaleSnapshot)
        );
    }
    // Échelle changée (écran passé de Retina à 1×) : périmé.
    let mut layout = screen.displays.layout.lock().unwrap().clone();
    layout.displays[0] = ifa_screen::DisplayInfo::from_native(
        1,
        Rect::new(0.0, 0.0, 1440.0, 900.0),
        1440,
        900,
        true,
    );
    screen.displays.set(layout);
    assert_eq!(
        session
            .act(
                second.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert_eq!(screen.poster.events().len(), posted);
}

#[test]
fn type_into_secure_field_refused() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let typing = ScreenAction::Type {
        text: "hunter2".into(),
        target: Some(Target::Element { id: password }),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    // Focus déjà dans le champ secret.
    screen.ax.set_focused(Some(screen.refs.password));
    let typing = ScreenAction::Type {
        text: "hunter2".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    let key = ScreenAction::Key {
        keys: "return".into(),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &key, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    assert!(screen.poster.events().is_empty());
}

#[test]
fn typing_stops_when_click_lands_focus_in_secure_field() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let document = node_id(&obs, "Document");
    // Le clic donne le focus à un champ secret (page qui le déplace).
    let ax = Arc::clone(&screen.ax);
    let password = screen.refs.password;
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseUp(..))) {
            ax.set_focused(Some(password));
        }
    });
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: Some(Target::Element { id: document }),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    assert_eq!(unicode_count(&screen), 0);
}

#[test]
fn type_secret_types_without_model() {
    const SECRET: &str = "s3cr3t-Ifa";
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let out = session
        .type_secret(
            obs.snapshot_id,
            password,
            Zeroizing::new(SECRET.to_string()),
        )
        .unwrap();
    assert_eq!(screen.ax.focus_calls(), vec![screen.refs.password]);
    let typed: String = screen
        .poster
        .events()
        .iter()
        .filter_map(|e| match e {
            InputEvent::Unicode(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(typed, SECRET);
    assert!(!screen
        .poster
        .events()
        .iter()
        .any(|e| matches!(e, InputEvent::Sleep(_))));
    assert!(out.settled_ms <= ifa_screen::SETTLE_MAX_MS as u32);
    // Le faux garde les événements tapés (donc le secret, vérifié plus haut) :
    // leur sortie `Debug`, celle des journaux, ne doit jamais le montrer.
    let debug = format!("{:?}", screen.poster);
    assert!(debug.contains("Unicode("), "{debug}");
    for part in ["s3c", "cr3", "t-I"] {
        assert!(!debug.contains(part), "{part} : {debug}");
    }
    assert!(!format!("{session:?}").contains("s3c"));
    // L'instantané est consommé.
    assert_eq!(
        session
            .type_secret(obs.snapshot_id, password, Zeroizing::new(SECRET.into()))
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
}

#[test]
fn type_secret_refuses_ordinary_field_and_control_chars() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let document = node_id(&obs, "Document");
    let err = session
        .type_secret(obs.snapshot_id, document, Zeroizing::new("abc".into()))
        .unwrap_err();
    assert!(matches!(err, ScreenError::InvalidInput(_)), "{err:?}");
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let err = session
        .type_secret(
            obs.snapshot_id,
            password,
            Zeroizing::new("ab\u{7}cd".into()),
        )
        .unwrap_err();
    assert!(!err.to_string().contains("ab"), "{err}");
    assert!(screen.poster.events().is_empty());
    assert!(screen.ax.focus_calls().is_empty());
}

#[test]
fn interrupt_mid_typing() {
    let screen = FakeScreen::new();
    let interrupted = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&interrupted);
    let mut session = ScreenSession::start(
        screen.backends(),
        screen.rules(),
        Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();
    let obs = observe(&mut session);
    let typed = Arc::new(AtomicUsize::new(0));
    let (count, watch) = (Arc::clone(&typed), Arc::clone(&screen.watch));
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_)))
            && count.fetch_add(1, Ordering::SeqCst) + 1 == 5
        {
            // L'utilisateur reprend la souris, deux fois de suite.
            watch.interrupt();
            watch.interrupt();
        }
    });
    let typing = ScreenAction::Type {
        text: "Bonjour tout le monde".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::Interrupted)
    );
    assert!(unicode_count(&screen) <= 6, "{}", unicode_count(&screen));
    assert_eq!(interrupted.load(Ordering::SeqCst), 2);
    assert!(session.is_cancelled());
    // L'écoute continue malgré les interruptions répétées.
    assert!(screen.watch.is_watching());
    // Toute action suivante est refusée, sans rien envoyer.
    let posted = screen.poster.events().len();
    let obs = observe(&mut session);
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(10.0, 10.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::Interrupted)
    );
    assert_eq!(screen.poster.events().len(), posted);
}

#[test]
fn interrupt_mid_shortcut_releases_modifiers() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let watch = Arc::clone(&screen.watch);
    screen.react(move |a| {
        if let FakeAction::Posted(InputEvent::Key { down: true, .. }) = a {
            watch.interrupt();
        }
    });
    let key = ScreenAction::Key {
        keys: "cmd+shift+t".into(),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &key, ActionRisk::Financial)
            .err(),
        Some(ScreenError::Interrupted)
    );
    assert!(screen.poster.held().is_empty());
    let events = screen.poster.events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(events[0], InputEvent::Key { down: true, .. }));
    assert!(matches!(events[1], InputEvent::Key { down: false, .. }));
}

#[test]
fn error_mid_drag_and_end_release_button() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    // Le glissement s'interrompt bouton enfoncé.
    let watch = Arc::clone(&screen.watch);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseDown(..))) {
            watch.interrupt();
        }
    });
    let drag = ScreenAction::Drag {
        from: Target::Point { x: 300.0, y: 300.0 },
        to: Target::Point { x: 600.0, y: 300.0 },
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &drag, ActionRisk::Financial)
            .err(),
        Some(ScreenError::Interrupted)
    );
    assert!(screen.poster.held().is_empty());
    assert!(matches!(
        screen.poster.events().last(),
        Some(InputEvent::MouseUp(MouseButton::Left, _, 1))
    ));
    session.end();
    assert!(!screen.watch.is_watching());
}

#[test]
fn element_click_uses_ax_press() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    let action = ScreenAction::Click {
        target: Target::Element { id: send },
        button: MouseButton::Left,
        count: 1,
    };
    let (risk, reason, node) = session.classify(obs.snapshot_id, &action).unwrap();
    assert_eq!(risk, ActionRisk::Consequential);
    assert_eq!(reason.code, "send");
    assert_eq!(node.unwrap().label, "Envoyer");
    session
        .act(obs.snapshot_id, &action, ActionRisk::Financial)
        .unwrap();
    assert_eq!(screen.ax.pressed(), vec![screen.refs.send]);
    assert!(input_events(&screen).is_empty());

    // Double clic : événements au centre du cadre.
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    let action = ScreenAction::Click {
        target: Target::Element { id: send },
        button: MouseButton::Left,
        count: 2,
    };
    session
        .act(obs.snapshot_id, &action, ActionRisk::Financial)
        .unwrap();
    assert!(input_events(&screen).iter().any(|e| matches!(
        e,
        InputEvent::MouseDown(MouseButton::Left, Point { x, y }, 2) if (*x, *y) == (170.0, 575.0)
    )));
}

#[test]
fn point_click_maps_retina_coordinates() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let image = obs.image.as_ref().unwrap();
    // Fenêtre de 800 × 600 points capturée en 1600 × 1200 pixels, réduite à 1280 × 960.
    assert_eq!((image.width, image.height), (1280, 960));
    let action = click_at(640.0, 480.0);
    // Le nœud visé est celui sous le point (élément de l'accessibilité).
    let (_, _, node) = session.classify(obs.snapshot_id, &action).unwrap();
    assert_eq!(node.unwrap().label, "Document");
    session
        .act(obs.snapshot_id, &action, ActionRisk::Financial)
        .unwrap();
    let expected = Point { x: 500.0, y: 350.0 };
    let events = input_events(&screen);
    assert_eq!(events[0], InputEvent::MouseMove(expected));
    assert_eq!(
        events[1],
        InputEvent::MouseDown(MouseButton::Left, expected, 1)
    );
}

#[test]
fn point_off_every_display_refused() {
    let screen = FakeScreen::new();
    // Fenêtre qui dépasse à droite de l'unique écran (1440 points).
    let bounds = Rect::new(1000.0, 50.0, 800.0, 600.0);
    let mut windows = screen.windows.windows.lock().unwrap().clone();
    windows[1].bounds = bounds;
    screen.windows.set_windows(windows);
    screen.capture.set(Ok(RawFrame::new(
        1600,
        1200,
        vec![255; 1600 * 1200 * 4],
        bounds,
        2.0,
    )
    .unwrap()));
    let mut session = start(&screen);
    let obs = observe(&mut session);
    // x = 1000 + 1200 / 1,6 = 1750 : hors de tout écran.
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(1200.0, 100.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::OutOfBounds)
    );
    // Hors de l'image.
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(5000.0, 100.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::OutOfBounds)
    );
    assert!(screen.poster.events().is_empty());
}

#[test]
fn unchanged_screen_reported() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let out = session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
    assert!(!out.change.changed, "{out:?}");
    assert!(out.settled_ms <= ifa_screen::SETTLE_MAX_MS as u32);

    // Le clic fait apparaître un menu près du point visé.
    let (capture, frame) = (
        Arc::clone(&screen.capture),
        screen.frame(&[Rect::new(480.0, 330.0, 120.0, 80.0)]),
    );
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseUp(..))) {
            capture.set(Ok(frame.clone()));
        }
    });
    let obs = observe(&mut session);
    let out = session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
    assert!(out.change.changed, "{out:?}");
}

#[test]
fn ax_only_change_reported() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    let (ax, button) = (Arc::clone(&screen.ax), screen.refs.send);
    screen.react(move |a| {
        if matches!(a, FakeAction::Pressed(_)) {
            ax.set_attrs(
                button,
                AxAttrs {
                    role: "AXButton".into(),
                    title: Some("Envoyé".into()),
                    frame: Some(Rect::new(120.0, 560.0, 100.0, 30.0)),
                    enabled: true,
                    actions: vec!["AXPress".into()],
                    ..AxAttrs::default()
                },
            );
        }
    });
    let action = ScreenAction::Click {
        target: Target::Element { id: send },
        button: MouseButton::Left,
        count: 1,
    };
    let out = session
        .act(obs.snapshot_id, &action, ActionRisk::Financial)
        .unwrap();
    assert!(out.change.changed, "{out:?}");
}

#[test]
fn observation_respects_byte_budgets() {
    let screen = FakeScreen::new();
    // Bruit : le pire cas pour le JPEG.
    let mut rng = fastrand::Rng::with_seed(7);
    let noise: Vec<u8> = (0..2880 * 1800 * 4).map(|_| rng.u8(..)).collect();
    screen.capture.set(Ok(RawFrame::new(
        2880,
        1800,
        noise,
        Rect::new(0.0, 0.0, 1440.0, 900.0),
        2.0,
    )
    .unwrap()));
    // Arbre énorme : des milliers de libellés longs.
    for i in 0..3000 {
        screen.ax.add(
            Some(screen.refs.window),
            AxAttrs {
                role: "AXButton".into(),
                title: Some(format!("{i} {}", "libellé très long ".repeat(10))),
                frame: Some(Rect::new(110.0 + (i % 70) as f64 * 10.0, 60.0, 8.0, 8.0)),
                enabled: true,
                actions: vec!["AXPress".into()],
                ..AxAttrs::default()
            },
        );
    }
    let mut session = start(&screen);
    let obs = session
        .observe(ObserveRequest {
            target: CaptureTarget::Display(1),
            ..ObserveRequest::default()
        })
        .unwrap();
    let image = obs.image.unwrap();
    assert!(image.jpeg.len() <= MAX_IMAGE_BYTES, "{}", image.jpeg.len());
    let ax = obs.ax.unwrap();
    assert!(serde_json::to_vec(&ax).unwrap().len() <= AX_MAX_JSON_BYTES);
}

#[test]
fn observe_refuses_when_ifa_is_frontmost() {
    let screen = FakeScreen::new();
    let ifa = AppInfo {
        pid: FAKE_IFA_PID,
        bundle_id: Some("org.ifa.desktop".into()),
        name: "Ifa".into(),
    };
    screen.windows.set_frontmost(Some(ifa));
    let mut session = start(&screen);
    let err = session
        .observe(ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        })
        .unwrap_err();
    assert_eq!(err, ScreenError::IfaWindowTarget);
}

#[test]
fn end_and_drop_release_and_stop_watching() {
    let screen = FakeScreen::new();
    {
        let _session = start(&screen);
        assert!(screen.watch.is_watching());
    }
    assert!(!screen.watch.is_watching());
    let session = start(&screen);
    session.end();
    assert!(!screen.watch.is_watching());
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn denied_window_behind_target_does_not_block_click() {
    let screen = FakeScreen::new();
    // Le coffre est derrière l'éditeur, sous le point visé.
    let mut windows = screen.windows.windows.lock().unwrap().clone();
    windows.push(WindowInfo {
        id: 30,
        owner: vault(),
        bounds: Rect::new(300.0, 200.0, 500.0, 400.0),
        layer: 0,
        title: Some("Coffre".into()),
        on_screen: true,
    });
    screen.windows.set_windows(windows.clone());
    let mut session = start(&screen);
    let obs = observe(&mut session);
    session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
    assert!(!input_events(&screen).is_empty());

    // Devant l'éditeur, il bloque.
    let vault_window = windows.pop().unwrap();
    windows.insert(0, vault_window);
    screen.windows.set_windows(windows);
    let before = screen.poster.events().len();
    let obs = observe(&mut session);
    assert!(obs.masked);
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
    );
    assert_eq!(screen.poster.events().len(), before);
}

fn keyboard_actions() -> [ScreenAction; 2] {
    [
        ScreenAction::Key { keys: "tab".into() },
        ScreenAction::Type {
            text: "bonjour".into(),
            target: None,
        },
    ]
}

/// Chaque action clavier est refusée par `err`, sans rien envoyer ; un clic
/// reste permis.
fn assert_keyboard_refused(screen: &FakeScreen, err: ScreenError) {
    let mut session = start(screen);
    for action in keyboard_actions() {
        let obs = observe(&mut session);
        assert_eq!(
            session
                .act(obs.snapshot_id, &action, ActionRisk::Financial)
                .err(),
            Some(err.clone()),
            "{action:?}"
        );
    }
    assert!(screen.poster.events().is_empty());
    let obs = observe(&mut session);
    session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
}

#[test]
fn keyboard_refused_without_known_focus() {
    let screen = FakeScreen::new();
    screen.ax.set_focused(None);
    assert_keyboard_refused(&screen, ScreenError::FocusUnknown);
}

#[test]
fn keyboard_refused_when_focus_has_no_frame_or_owner() {
    let screen = FakeScreen::new();
    let floating = screen.ax.add(
        None,
        AxAttrs {
            role: "AXTextField".into(),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    screen.ax.set_pid(floating, Some(FakeScreen::EDITOR_PID));
    screen.ax.set_focused(Some(floating));
    assert_keyboard_refused(&screen, ScreenError::FocusUnknown);

    let screen = FakeScreen::new();
    screen.ax.set_pid(screen.refs.document, None);
    assert_keyboard_refused(&screen, ScreenError::FocusUnknown);
}

#[test]
fn keyboard_refused_when_focus_belongs_to_another_app() {
    for pid in [300, 555] {
        let screen = FakeScreen::new();
        // Champ d'une autre application (panneau flottant), sous la fenêtre
        // de l'éditeur.
        let field = screen.ax.add(
            None,
            AxAttrs {
                role: "AXTextField".into(),
                frame: Some(Rect::new(300.0, 300.0, 200.0, 20.0)),
                enabled: true,
                ..AxAttrs::default()
            },
        );
        screen.ax.set_pid(field, Some(pid));
        screen.ax.set_focused(Some(field));
        assert_keyboard_refused(
            &screen,
            ScreenError::PrivacyRefused(PrivacyReason::DeniedApp),
        );
    }
}

#[test]
fn keyboard_refused_when_focus_owned_by_ifa_outside_its_windows() {
    let screen = FakeScreen::new();
    screen.ax.set_pid(screen.refs.document, Some(FAKE_IFA_PID));
    assert_keyboard_refused(&screen, ScreenError::IfaWindowTarget);
}

fn editor_window(screen: &FakeScreen) -> WindowInfo {
    screen
        .windows
        .windows
        .lock()
        .unwrap()
        .iter()
        .find(|w| w.owner.pid == FakeScreen::EDITOR_PID)
        .unwrap()
        .clone()
}

fn type_secret(session: &mut ScreenSession, id: u64, element: u32) -> Result<(), ScreenError> {
    session
        .type_secret(id, element, Zeroizing::new("motdepasse".into()))
        .map(|_| ())
}

#[test]
fn classify_point_checks_window_under_point() {
    let screen = FakeScreen::new();
    let session = {
        let mut s = start(&screen);
        let _ = observe(&mut s);
        s
    };
    let id = 1;
    assert_eq!(
        session.classify(id, &click_at(1072.0, 848.0)).err(),
        Some(ScreenError::IfaWindowTarget)
    );
    // Un site interdit est apparu depuis l'observation : refus.
    screen
        .windows
        .set_url(WebUrl::Url("https://banque.exemple/".into()));
    assert_eq!(
        session.classify(id, &click_at(640.0, 480.0)).err(),
        Some(ScreenError::StaleSnapshot)
    );
}

#[test]
fn classify_point_on_foreign_element_is_unknown() {
    let screen = FakeScreen::new();
    // Élément d'une autre application sous le point (panneau flottant).
    let foreign = screen.ax.add(
        None,
        AxAttrs {
            role: "AXButton".into(),
            title: Some("Ouvrir".into()),
            frame: Some(Rect::new(450.0, 300.0, 100.0, 100.0)),
            enabled: true,
            actions: vec!["AXPress".into()],
            ..AxAttrs::default()
        },
    );
    screen.ax.set_pid(foreign, Some(555));
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let (risk, reason, node) = session
        .classify(obs.snapshot_id, &click_at(640.0, 480.0))
        .unwrap();
    assert!(node.is_none());
    assert_eq!(
        (risk, reason.code),
        (ActionRisk::Consequential, "unknown_target")
    );
}

#[test]
fn classify_point_on_icon_inherits_snapshot_ancestors() {
    let screen = FakeScreen::new();
    // Icône sans libellé dans le bouton « Envoyer », absente de l'instantané.
    screen.ax.add(
        Some(screen.refs.send),
        AxAttrs {
            role: "AXImage".into(),
            frame: Some(Rect::new(130.0, 565.0, 20.0, 20.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    let mut session = start(&screen);
    let obs = observe(&mut session);
    // (140, 575) points → ((140 - 100) × 1,6, (575 - 50) × 1,6).
    let (risk, reason, node) = session
        .classify(obs.snapshot_id, &click_at(64.0, 840.0))
        .unwrap();
    let node = node.unwrap();
    assert_eq!(node.role, "AXImage");
    assert_eq!(node.ancestor_labels, vec!["Envoyer".to_string()]);
    assert!(node.ancestors_truncated);
    assert_eq!((risk, reason.code), (ActionRisk::Consequential, "send"));
}

#[test]
fn type_secret_stops_when_focus_moves() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let (count, ax, document) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&screen.ax),
        screen.refs.document,
    );
    let seen = Arc::clone(&count);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_)))
            && seen.fetch_add(1, Ordering::SeqCst) + 1 == 2
        {
            // Un script de la page déplace le focus vers un champ visible.
            ax.set_focused(Some(document));
        }
    });
    let err = type_secret(&mut session, obs.snapshot_id, password).unwrap_err();
    assert!(matches!(err, ScreenError::Failed(_)), "{err:?}");
    assert_eq!(unicode_count(&screen), 2);
    assert!(screen.poster.held().is_empty());
}

#[test]
fn type_secret_requires_real_password_field() {
    // Champ en clair libellé « Mot de passe » : secret pour l'arbre, mais
    // le texte y serait affiché.
    let screen = FakeScreen::new();
    screen.ax.set_attrs(
        screen.refs.password,
        AxAttrs {
            role: "AXTextField".into(),
            title: Some("Mot de passe".into()),
            frame: Some(Rect::new(120.0, 500.0, 300.0, 24.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let err = type_secret(&mut session, obs.snapshot_id, password).unwrap_err();
    assert!(matches!(err, ScreenError::InvalidInput(_)), "{err:?}");

    // Rôle incertain : refusé aussi.
    screen.ax.set_attrs(
        screen.refs.password,
        AxAttrs {
            role: "AXSecureTextField".into(),
            title: Some("Mot de passe".into()),
            frame: Some(Rect::new(120.0, 500.0, 300.0, 24.0)),
            enabled: true,
            uncertain: true,
            ..AxAttrs::default()
        },
    );
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let err = type_secret(&mut session, obs.snapshot_id, password).unwrap_err();
    assert!(matches!(err, ScreenError::InvalidInput(_)), "{err:?}");
    assert_eq!(unicode_count(&screen), 0);
}

#[test]
fn type_secret_refuses_other_focused_password_field() {
    let screen = FakeScreen::new();
    // Autre champ de mot de passe, ailleurs : le focus y part.
    let other = screen.ax.add(
        Some(screen.refs.window),
        AxAttrs {
            role: "AXSecureTextField".into(),
            title: Some("Confirmation".into()),
            frame: Some(Rect::new(450.0, 500.0, 300.0, 24.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let ax = Arc::clone(&screen.ax);
    screen.react(move |a| {
        if matches!(a, FakeAction::Focused(_)) {
            ax.set_focused(Some(other));
        }
    });
    let err = type_secret(&mut session, obs.snapshot_id, password).unwrap_err();
    assert!(matches!(err, ScreenError::Failed(_)), "{err:?}");
    assert_eq!(unicode_count(&screen), 0);
}

#[test]
fn page_change_makes_snapshot_stale() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    screen
        .windows
        .set_url(WebUrl::Url("https://exemple.org/autre".into()));
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );

    // Pendant un secret : arrêt avant le morceau suivant.
    screen.windows.set_url(WebUrl::NoWebArea);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_))) {
            windows.set_url(WebUrl::Url("https://exemple.org/".into()));
        }
    });
    assert_eq!(
        type_secret(&mut session, obs.snapshot_id, password).err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert_eq!(unicode_count(&screen), 1);
}

#[test]
fn frontmost_change_mid_typing_stops() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let (count, windows) = (Arc::new(AtomicUsize::new(0)), Arc::clone(&screen.windows));
    let seen = Arc::clone(&count);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_)))
            && seen.fetch_add(1, Ordering::SeqCst) + 1 == 2
        {
            windows.set_frontmost(Some(AppInfo {
                pid: 555,
                bundle_id: Some("org.exemple.messagerie".into()),
                name: "Messagerie".into(),
            }));
        }
    });
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert_eq!(unicode_count(&screen), 2);
}

#[test]
fn focus_moving_to_secure_field_mid_typing_stops() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let (count, ax, password) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&screen.ax),
        screen.refs.password,
    );
    let seen = Arc::clone(&count);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_)))
            && seen.fetch_add(1, Ordering::SeqCst) + 1 == 3
        {
            ax.set_focused(Some(password));
        }
    });
    let typing = ScreenAction::Type {
        text: "abcdefghijklmnop".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    assert_eq!(unicode_count(&screen), 8);
}

#[test]
fn window_under_point_rechecked_before_mouse_down() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseMove(_))) {
            // La bulle d'Ifa passe sous le pointeur.
            let mut list = windows.windows.lock().unwrap().clone();
            list[0].bounds = Rect::new(450.0, 300.0, 100.0, 100.0);
            windows.set_windows(list);
        }
    });
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    assert!(!screen
        .poster
        .events()
        .iter()
        .any(|e| matches!(e, InputEvent::MouseDown(..))));
}

#[test]
fn private_window_with_fractional_bounds_blocks_click() {
    let screen = FakeScreen::new();
    let brave = AppInfo {
        pid: 400,
        bundle_id: Some("com.brave.Browser".into()),
        name: "Brave".into(),
    };
    let mut windows = screen.windows.windows.lock().unwrap().clone();
    windows.insert(
        0,
        WindowInfo {
            id: 40,
            owner: brave,
            bounds: Rect::new(300.3, 200.7, 400.35, 300.15),
            layer: 0,
            title: Some("Navigation privée".into()),
            on_screen: true,
        },
    );
    screen.windows.set_windows(windows);
    let mut session = start(&screen);
    let obs = observe(&mut session);
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &click_at(640.0, 480.0),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::PrivacyRefused(PrivacyReason::PrivateWindow))
    );
    assert!(screen.poster.events().is_empty());
}

#[test]
fn new_front_window_counts_as_change() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let windows = Arc::clone(&screen.windows);
    let mut opened = editor_window(&screen);
    opened.id = 2;
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseUp(..))) {
            let mut list = windows.windows.lock().unwrap().clone();
            list.insert(1, opened.clone());
            windows.set_windows(list);
        }
    });
    let out = session
        .act(
            obs.snapshot_id,
            &click_at(640.0, 480.0),
            ActionRisk::Financial,
        )
        .unwrap();
    assert!(out.change.changed, "{out:?}");
}

#[test]
fn secret_focus_checked_after_each_pause() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let password = node_id(&obs, "Mot de passe");
    let (ax, document) = (Arc::clone(&screen.ax), screen.refs.document);
    screen.react(move |a| {
        // Le focus part pendant la pause entre deux morceaux.
        if matches!(a, FakeAction::Slept(_)) {
            ax.set_focused(Some(document));
        }
    });
    let err = type_secret(&mut session, obs.snapshot_id, password).unwrap_err();
    assert!(matches!(err, ScreenError::Failed(_)), "{err:?}");
    assert_eq!(unicode_count(&screen), 1);
}

#[test]
fn drop_rechecked_and_returned_to_origin() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseDown(..))) {
            // La bulle d'Ifa passe sous le point de dépôt (600, 300).
            let mut list = windows.windows.lock().unwrap().clone();
            list[0].bounds = Rect::new(560.0, 260.0, 100.0, 100.0);
            windows.set_windows(list);
        }
    });
    let from = Point { x: 300.0, y: 300.0 };
    let to = Point { x: 600.0, y: 300.0 };
    // Points globaux → image : ((x - 100) × 1,6, (y - 50) × 1,6).
    let drag = ScreenAction::Drag {
        from: Target::Point { x: 320.0, y: 400.0 },
        to: Target::Point { x: 800.0, y: 400.0 },
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &drag, ActionRisk::Financial)
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    let events = input_events(&screen);
    assert!(!events.contains(&InputEvent::MouseMove(to)), "{events:?}");
    let n = events.len();
    assert_eq!(events[n - 2], InputEvent::MouseMove(from));
    assert_eq!(
        events[n - 1],
        InputEvent::MouseUp(MouseButton::Left, from, 1)
    );
    assert!(screen.poster.held().is_empty());
}

#[test]
fn navigation_after_click_stops_typing() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let document = node_id(&obs, "Document");
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::MouseUp(..))) {
            windows.set_url(WebUrl::Url("https://exemple.org/".into()));
        }
    });
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: Some(Target::Element { id: document }),
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert_eq!(unicode_count(&screen), 0);
}

#[test]
fn focus_checked_before_return() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let (count, ax, password) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::clone(&screen.ax),
        screen.refs.password,
    );
    let seen = Arc::clone(&count);
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_)))
            && seen.fetch_add(1, Ordering::SeqCst) + 1 == 2
        {
            ax.set_focused(Some(password));
        }
    });
    let typing = ScreenAction::Type {
        text: "ab\ncd".into(),
        target: None,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &typing, ActionRisk::Financial)
            .err(),
        Some(ScreenError::SecureField)
    );
    assert_eq!(unicode_count(&screen), 2);
    assert!(!screen
        .poster
        .events()
        .iter()
        .any(|e| matches!(e, InputEvent::Key { down: true, .. })));
}

#[test]
fn window_under_element_rechecked_before_press() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        // Juste avant la pression (miniature de référence) : la bulle d'Ifa
        // passe sur le bouton (centre (170, 575)).
        if matches!(a, FakeAction::Captured) {
            let mut list = windows.windows.lock().unwrap().clone();
            list[0].bounds = Rect::new(120.0, 540.0, 120.0, 60.0);
            windows.set_windows(list);
        }
    });
    let action = ScreenAction::Click {
        target: Target::Element { id: send },
        button: MouseButton::Left,
        count: 1,
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &action, ActionRisk::Financial)
            .err(),
        Some(ScreenError::IfaWindowTarget)
    );
    assert!(screen.ax.pressed().is_empty());
}

#[test]
fn interrupt_mid_drag_releases_at_origin() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let (moves, watch) = (Arc::new(AtomicUsize::new(0)), Arc::clone(&screen.watch));
    let seen = Arc::clone(&moves);
    let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let down = Arc::clone(&held);
    screen.react(move |a| match a {
        FakeAction::Posted(InputEvent::MouseDown(..)) => down.store(true, Ordering::SeqCst),
        // Three moves toward the drop target, then the user takes the mouse.
        FakeAction::Posted(InputEvent::MouseMove(_))
            if down.load(Ordering::SeqCst) && seen.fetch_add(1, Ordering::SeqCst) + 1 == 3 =>
        {
            watch.interrupt()
        }
        _ => {}
    });
    let from = Point { x: 300.0, y: 300.0 };
    let drag = ScreenAction::Drag {
        from: Target::Point { x: 320.0, y: 400.0 },
        to: Target::Point { x: 800.0, y: 400.0 },
    };
    assert_eq!(
        session
            .act(obs.snapshot_id, &drag, ActionRisk::Financial)
            .err(),
        Some(ScreenError::Interrupted)
    );
    let events = input_events(&screen);
    let n = events.len();
    assert_eq!(events[n - 2], InputEvent::MouseMove(from), "{events:?}");
    assert_eq!(
        events[n - 1],
        InputEvent::MouseUp(MouseButton::Left, from, 1)
    );
    assert!(screen.poster.held().is_empty());
}

fn press_button(id: u32) -> ScreenAction {
    ScreenAction::Click {
        target: Target::Element { id },
        button: MouseButton::Left,
        count: 1,
    }
}

fn relabel_send(screen: &FakeScreen, title: &str) {
    screen.ax.set_attrs(
        screen.refs.send,
        AxAttrs {
            role: "AXButton".into(),
            title: Some(title.into()),
            frame: Some(Rect::new(120.0, 560.0, 100.0, 30.0)),
            enabled: true,
            actions: vec!["AXPress".into()],
            ..AxAttrs::default()
        },
    );
}

#[test]
fn label_change_between_classify_and_act_refused() {
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    let (risk, _, _) = session
        .classify(obs.snapshot_id, &press_button(button))
        .unwrap();
    assert_eq!(risk, ActionRisk::Navigate);
    // The page swaps the label right after the classification.
    relabel_send(&screen, "Supprimer");
    assert_eq!(
        session
            .act(obs.snapshot_id, &press_button(button), risk)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(screen.ax.pressed().is_empty());
    // The snapshot is consumed.
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &press_button(button),
                ActionRisk::Financial
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
}

#[test]
fn act_refuses_risk_above_approval() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    // « Envoyer » is consequential: a navigation approval is not enough.
    assert_eq!(
        session
            .act(obs.snapshot_id, &press_button(send), ActionRisk::Navigate)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(screen.ax.pressed().is_empty());
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    session
        .act(
            obs.snapshot_id,
            &press_button(send),
            ActionRisk::Consequential,
        )
        .unwrap();
    assert_eq!(screen.ax.pressed(), vec![screen.refs.send]);

    // Typing into the focused document is plain input.
    let obs = observe(&mut session);
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: None,
    };
    session
        .act(obs.snapshot_id, &typing, ActionRisk::Input)
        .unwrap();
}

fn double_click(id: u32) -> ScreenAction {
    ScreenAction::Click {
        target: Target::Element { id },
        button: MouseButton::Left,
        count: 2,
    }
}

fn button_attrs(title: &str, frame: Rect) -> AxAttrs {
    AxAttrs {
        role: "AXButton".into(),
        title: Some(title.into()),
        frame: Some(frame),
        enabled: true,
        actions: vec!["AXPress".into()],
        ..AxAttrs::default()
    }
}

#[test]
fn target_moved_and_other_button_under_point_refused() {
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    let (risk, _, _) = session
        .classify(obs.snapshot_id, &double_click(button))
        .unwrap();
    // A double click on a button is already consequential.
    assert_eq!(risk, ActionRisk::Consequential);
    // The target slides away and « Supprimer » takes its place.
    screen.ax.set_attrs(
        screen.refs.send,
        button_attrs("Continuer", Rect::new(500.0, 560.0, 100.0, 30.0)),
    );
    screen.ax.add(
        Some(screen.refs.window),
        button_attrs("Supprimer", Rect::new(120.0, 560.0, 100.0, 30.0)),
    );
    assert_eq!(
        session
            .act(obs.snapshot_id, &double_click(button), risk)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(input_events(&screen).is_empty());
}

#[test]
fn other_element_over_planned_point_refused() {
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    let approved = ActionRisk::Consequential;
    // The target stays, but « Supprimer » now covers the planned point.
    screen.ax.add(
        Some(screen.refs.window),
        button_attrs("Supprimer", Rect::new(110.0, 540.0, 200.0, 70.0)),
    );
    assert_eq!(
        session
            .act(obs.snapshot_id, &double_click(button), approved)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(input_events(&screen).is_empty());

    // A « Payer » badge inside the target, under the point: riskier than
    // approved.
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    screen.ax.add(
        Some(screen.refs.send),
        button_attrs("Payer", Rect::new(150.0, 565.0, 40.0, 20.0)),
    );
    assert_eq!(
        session
            .act(obs.snapshot_id, &double_click(button), approved)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(input_events(&screen).is_empty());

    // Unchanged screen: the same double click goes through.
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    session
        .act(obs.snapshot_id, &double_click(button), approved)
        .unwrap();
    assert!(!input_events(&screen).is_empty());
}

#[test]
fn decoy_with_same_label_under_point_refused() {
    let screen = FakeScreen::new();
    relabel_send(&screen, "Continuer");
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let button = node_id(&obs, "Continuer");
    // Same role and label, another frame, now on top of the planned point.
    screen.ax.add(
        Some(screen.refs.window),
        button_attrs("Continuer", Rect::new(110.0, 550.0, 300.0, 50.0)),
    );
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &double_click(button),
                ActionRisk::Consequential
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(input_events(&screen).is_empty());
}

#[test]
fn drag_source_is_classified_and_returned() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let doc = node_id(&obs, "Document");
    let send = node_id(&obs, "Envoyer");
    let drag = ScreenAction::Drag {
        from: Target::Element { id: send },
        to: Target::Element { id: doc },
    };
    let c = session.classify_full(obs.snapshot_id, &drag).unwrap();
    assert_eq!(c.risk, ActionRisk::Consequential);
    assert_eq!(c.reason.code, "send");
    assert_eq!(c.source.unwrap().label, "Envoyer");
    assert_eq!(c.target.unwrap().label, "Document");
    // The source's risk binds the action too: approved as input, refused.
    assert_eq!(
        session.act(obs.snapshot_id, &drag, ActionRisk::Input).err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(input_events(&screen).is_empty());
}

#[test]
fn classify_full_returns_the_focused_field_for_typing() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let typing = ScreenAction::Type {
        text: "bonjour".into(),
        target: None,
    };
    let c = session.classify_full(obs.snapshot_id, &typing).unwrap();
    assert_eq!(c.focused.unwrap().label, "Document");
    assert!(c.target.is_none() && c.source.is_none());
    let (risk, reason, node) = session.classify(obs.snapshot_id, &typing).unwrap();
    assert_eq!((risk, reason), (c.risk, c.reason));
    assert!(node.is_none());
}

// --- Origin binding and reveal masking (Task 12 review) ---------------------------------

/// A web area `url` in the editor window with a password field, and the scene URL.
fn login_area(screen: &FakeScreen, url: Option<&str>, frame: Rect) -> ifa_screen::AxRef {
    let area = screen.ax.add(
        Some(screen.refs.window),
        AxAttrs {
            role: "AXWebArea".into(),
            url: url.map(String::from),
            frame: Some(frame),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    screen.ax.add(
        Some(area),
        AxAttrs {
            role: "AXSecureTextField".into(),
            title: Some("Code secret".into()),
            frame: Some(Rect::new(frame.x + 10.0, frame.y + 10.0, 200.0, 24.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    )
}

fn secret_node<'a>(obs: &'a ifa_screen::Observation, label: &str) -> &'a ifa_screen::AxNode {
    obs.ax
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|n| n.label == label)
        .unwrap()
}

#[test]
fn nodes_carry_their_web_area_url_for_the_core_only() {
    let screen = FakeScreen::new();
    let field = login_area(
        &screen,
        Some("https://login.example.com/"),
        Rect::new(450.0, 100.0, 400.0, 150.0),
    );
    screen
        .windows
        .set_url(WebUrl::Url("https://login.example.com/".into()));
    let mut session = start(&screen);
    let obs = observe(&mut session);
    assert_eq!(
        obs.web_url,
        WebUrl::Url("https://login.example.com/".into())
    );
    let node = secret_node(&obs, "Code secret");
    assert!(node.in_web_area);
    assert_eq!(
        node.web_area_url.as_deref(),
        Some("https://login.example.com/")
    );
    // Never sent to the brain.
    let json = serde_json::to_string(&obs.ax).unwrap();
    assert!(!json.contains("webAreaUrl"));
    // The document outside the web area is unbound.
    assert_eq!(secret_node(&obs, "Document").web_area_url, None);
    let _ = field;
}

#[test]
fn nested_web_area_with_unreadable_url_is_unbound() {
    let screen = FakeScreen::new();
    let outer = screen.ax.add(
        Some(screen.refs.window),
        AxAttrs {
            role: "AXWebArea".into(),
            url: Some("https://login.example.com/".into()),
            frame: Some(Rect::new(450.0, 100.0, 400.0, 300.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    screen.ax.add(
        Some(outer),
        AxAttrs {
            role: "AXWebArea".into(),
            url: None,
            frame: Some(Rect::new(450.0, 200.0, 400.0, 150.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    let inner = screen.ax.kids(outer)[0];
    screen.ax.add(
        Some(inner),
        AxAttrs {
            role: "AXSecureTextField".into(),
            title: Some("Cadre".into()),
            frame: Some(Rect::new(460.0, 210.0, 200.0, 24.0)),
            enabled: true,
            ..AxAttrs::default()
        },
    );
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let node = secret_node(&obs, "Cadre");
    assert!(node.in_web_area);
    assert_eq!(node.web_area_url, None);
}

#[test]
fn secret_typing_bound_to_the_host_of_the_focused_web_area() {
    let screen = FakeScreen::new();
    let field = login_area(
        &screen,
        Some("https://login.example.com/"),
        Rect::new(450.0, 100.0, 400.0, 150.0),
    );
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let id = secret_node(&obs, "Code secret").id;
    // Wrong host: refused before any character.
    assert!(session
        .type_secret_for_host(
            obs.snapshot_id,
            id,
            Zeroizing::new("abc".into()),
            "evil.test"
        )
        .is_err());
    assert_eq!(unicode_count(&screen), 0);
    // The page swaps to another origin after the first character: stops.
    let obs = observe(&mut session);
    let ax = Arc::clone(&screen.ax);
    let area = screen.ax.parent_of(field).unwrap();
    screen.react(move |a| {
        if matches!(a, FakeAction::Posted(InputEvent::Unicode(_))) {
            let mut attrs = ax.attrs_of(area);
            attrs.url = Some("https://evil.test/".into());
            ax.set_attrs(area, attrs);
        }
    });
    assert!(session
        .type_secret_for_host(
            obs.snapshot_id,
            id,
            Zeroizing::new("abcdef".into()),
            "login.example.com"
        )
        .is_err());
    assert_eq!(unicode_count(&screen), 1);
    assert!(screen.poster.held().is_empty());
}

/// Global point `p` is dark in the observation's image.
fn dark_at(obs: &ifa_screen::Observation, p: Point) -> bool {
    let image = obs.image.as_ref().unwrap();
    let decoded = ::image::load_from_memory(&image.jpeg).unwrap().to_rgb8();
    let r = image.space.region;
    let (sx, sy) = (f64::from(image.width) / r.w, f64::from(image.height) / r.h);
    let px = decoded.get_pixel(((p.x - r.x) * sx) as u32, ((p.y - r.y) * sy) as u32);
    px.0.iter().all(|&c| c < 40)
}

/// The editor's password field now shows `value` in clear, at `frame`.
fn reveal(screen: &FakeScreen, value: &str, frame: Rect) {
    screen.ax.set_attrs(
        screen.refs.password,
        AxAttrs {
            role: "AXTextField".into(),
            // Not a "password" label, so its value would be read.
            title: Some("Saisie".into()),
            value: Some(value.into()),
            frame: Some(frame),
            enabled: true,
            ..AxAttrs::default()
        },
    );
}

const PAGE: &str = "https://login.example.com/session";

/// Types a secret into the editor's password field on page `PAGE`; returns the session.
fn fill_secret(screen: &FakeScreen) -> ScreenSession {
    screen.windows.set_url(WebUrl::Url(PAGE.into()));
    let mut session = start(screen);
    let obs = observe(&mut session);
    let pw = node_id(&obs, "Mot de passe");
    session
        .type_secret(obs.snapshot_id, pw, Zeroizing::new("s3cret".into()))
        .unwrap();
    session
}

fn assert_hidden(obs: &ifa_screen::Observation, at: Point) {
    let node = secret_node(obs, "Saisie");
    assert!(node.masked && node.value.is_none(), "{node:?}");
    assert!(!serde_json::to_string(&obs.ax).unwrap().contains("s3cret"));
    assert!(obs.masked);
    assert!(dark_at(obs, at));
}

#[test]
fn secret_field_stays_masked_after_fill() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    let obs = observe(&mut session);
    assert_hidden(&obs, Point { x: 270.0, y: 512.0 });
    // Every text field of the window is hidden, not only the filled one.
    let doc = secret_node(&obs, "Document");
    assert!(doc.masked && doc.value.is_none());
    assert!(!doc.secure);
}

#[test]
fn hidden_in_a_new_session_and_after_the_field_moves() {
    let screen = FakeScreen::new();
    let session = fill_secret(&screen);
    let protected = session.protected();
    session.end();
    // The page shows the password, moved elsewhere in the window.
    reveal(&screen, "s3cret", Rect::new(500.0, 300.0, 300.0, 24.0));
    let mut session = start(&screen);
    session.set_protected(protected);
    let obs = observe(&mut session);
    assert_hidden(&obs, Point { x: 650.0, y: 312.0 });
    // Tree only: still no value.
    let obs = session
        .observe(ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        })
        .unwrap();
    assert!(secret_node(&obs, "Saisie").value.is_none());
}

#[test]
fn hidden_again_when_the_page_comes_back() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    // A fragment or query change keeps it hidden.
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    for u in [format!("{PAGE}#step2"), format!("{PAGE}?next=1")] {
        screen.windows.set_url(WebUrl::Url(u));
        assert_hidden(&observe(&mut session), Point { x: 270.0, y: 512.0 });
    }
    // Another tab or a followed link, observed, then Back: still hidden.
    screen
        .windows
        .set_url(WebUrl::Url("https://login.example.com/home".into()));
    let other = observe(&mut session);
    assert!(!secret_node(&other, "Saisie").masked);
    screen.windows.set_url(WebUrl::Url(PAGE.into()));
    assert_hidden(&observe(&mut session), Point { x: 270.0, y: 512.0 });
    // The page adds an iframe: still hidden.
    screen.windows.set_url(WebUrl::Urls(vec![
        PAGE.into(),
        "https://captcha.example.net/frame".into(),
    ]));
    assert_hidden(&observe(&mut session), Point { x: 270.0, y: 512.0 });
    // Unreadable address: still hidden.
    screen.windows.set_url(WebUrl::Unreadable);
    let obs = observe(&mut session);
    assert!(secret_node(&obs, "Saisie").value.is_none());
}

#[test]
fn hidden_while_minimised_released_once_closed() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    screen.windows.hide(1);
    let _ = session.observe(ObserveRequest::default());
    screen.windows.show(1);
    assert_hidden(&observe(&mut session), Point { x: 270.0, y: 512.0 });
    // Closed for good (the editor opens another window): released.
    let mut second = screen.windows.windows.lock().unwrap()[1].clone();
    assert_eq!(second.id, 1);
    second.id = 2;
    screen.windows.close(1);
    let mut list = screen.windows.windows.lock().unwrap().clone();
    list.push(second);
    screen.windows.set_windows(list);
    observe(&mut session);
    assert!(session.protected().is_empty());
}

#[test]
fn protected_window_behind_another_app_is_blacked_out() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    // Another app comes to the front, elsewhere on screen.
    let other = AppInfo {
        pid: 200,
        bundle_id: Some("org.exemple.autre".into()),
        name: "Autre".into(),
    };
    let mut list = screen.windows.windows.lock().unwrap().clone();
    list.insert(
        1,
        WindowInfo {
            id: 7,
            owner: other.clone(),
            bounds: Rect::new(950.0, 50.0, 400.0, 300.0),
            layer: 0,
            title: Some("Autre".into()),
            on_screen: true,
        },
    );
    screen.windows.set_windows(list);
    screen.windows.set_frontmost(Some(other));
    // The whole protected window is blacked out (its tree cannot be read from behind):
    // an image of it alone is entirely masked, so none is given.
    let err = session
        .observe(ObserveRequest {
            target: CaptureTarget::Window(1),
            ax: false,
            ..ObserveRequest::default()
        })
        .err();
    assert!(
        matches!(err, Some(ScreenError::PrivacyRefused(_))),
        "{err:?}"
    );
}

#[test]
fn truncated_tree_blacks_out_the_protected_window() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    // An element cannot be read: the tree is incomplete.
    screen.ax.break_element(screen.refs.send);
    let err = session.observe(ObserveRequest::default()).err();
    assert!(
        matches!(err, Some(ScreenError::PrivacyRefused(_))),
        "{err:?}"
    );
    // The tree alone still answers, without any field value.
    let obs = session
        .observe(ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        })
        .unwrap();
    assert!(secret_node(&obs, "Saisie").value.is_none());
}

#[test]
fn type_private_masks_the_field_afterwards() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let doc = node_id(&obs, "Document");
    session
        .type_private(obs.snapshot_id, doc, Zeroizing::new("482913".into()))
        .unwrap();
    assert!(input_events(&screen)
        .iter()
        .any(|e| matches!(e, InputEvent::Unicode(_))));
    let obs = observe(&mut session);
    let node = secret_node(&obs, "Document");
    assert!(node.masked && node.value.is_none() && !node.secure);
}

#[test]
fn unresolved_front_window_of_a_protected_app_stays_masked() {
    let screen = FakeScreen::new();
    let mut session = fill_secret(&screen);
    reveal(&screen, "s3cret", Rect::new(120.0, 500.0, 300.0, 24.0));
    // The editor's window is no longer a plain (layer 0) window: no front window.
    let mut list = screen.windows.windows.lock().unwrap().clone();
    list.iter_mut()
        .filter(|w| w.id == 1)
        .for_each(|w| w.layer = 3);
    screen.windows.set_windows(list);
    let obs = session
        .observe(ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        })
        .unwrap();
    let node = secret_node(&obs, "Saisie");
    assert!(node.masked && node.value.is_none(), "{node:?}");
}

fn editor_rule(access: ifa_screen::SensitiveAccess) -> ifa_screen::PrivacyRules {
    let mut rules = FakeScreen::new().rules();
    rules.sensitive.push(ifa_screen::SensitiveRule {
        source: "notes".into(),
        bundles: vec!["org.exemple.editeur".into()],
        hosts: vec![],
        names: vec![],
        access,
    });
    rules
}

#[test]
fn refuse_rule_refuses_before_capture() {
    let screen = FakeScreen::new();
    let rules = editor_rule(ifa_screen::SensitiveAccess::Refuse);
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    for req in [
        ObserveRequest::default(),
        ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        },
    ] {
        assert_eq!(
            session.observe(req).err(),
            Some(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))
        );
    }
    assert!(screen.capture.requests().is_empty());
    assert!(screen.ax.attr_calls().is_empty());
}

#[test]
fn local_rule_tags_observation() {
    let screen = FakeScreen::new();
    let rules = editor_rule(ifa_screen::SensitiveAccess::Local);
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    let obs = observe(&mut session);
    assert_eq!(obs.source.as_deref(), Some("notes"));
    assert!(obs.local_only);
    let obs = session
        .observe(ObserveRequest {
            image: false,
            ..ObserveRequest::default()
        })
        .unwrap();
    assert_eq!(obs.source.as_deref(), Some("notes"));
    assert!(obs.local_only);
    // Without the rule: untagged.
    let mut plain = start(&screen);
    let obs = observe(&mut plain);
    assert_eq!(obs.source, None);
    assert!(!obs.local_only);
}

fn other_app() -> AppInfo {
    AppInfo {
        pid: 210,
        bundle_id: Some("org.exemple.tableur".into()),
        name: "Tableur".into(),
    }
}

fn put_in_front(screen: &FakeScreen, app: AppInfo) {
    let mut windows = vec![WindowInfo {
        id: 31,
        owner: app.clone(),
        bounds: Rect::new(0.0, 0.0, 400.0, 300.0),
        layer: 0,
        title: Some("Feuille".into()),
        on_screen: true,
    }];
    windows.extend(screen.windows.windows.lock().unwrap().clone());
    screen.windows.set_windows(windows);
    screen.windows.set_frontmost(Some(app));
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn restore_front_on_end() {
    // The front app changed during the session: the original one is brought back once.
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    session.restore_front_on_end();
    put_in_front(&screen, other_app());
    session.end_and_restore();
    assert_eq!(screen.windows.activated(), [FakeScreen::EDITOR_PID]);

    // Not asked, or still in front: nothing.
    let screen = FakeScreen::new();
    let session = start(&screen);
    put_in_front(&screen, other_app());
    session.end_and_restore();
    let mut session = start(&screen);
    session.restore_front_on_end();
    session.end_and_restore();
    assert!(screen.windows.activated().is_empty());

    // A denied app in front at the start is never brought back.
    let screen = FakeScreen::new();
    put_in_front(&screen, vault());
    let mut session = start(&screen);
    session.restore_front_on_end();
    put_in_front(&screen, other_app());
    session.end_and_restore();
    assert!(screen.windows.activated().is_empty());
}

#[test]
fn restore_front_only_on_normal_end() {
    // Dropped, plainly ended, cancelled (« Fa, stop ») or interrupted by the owner's mouse:
    // the owner's current front app is left alone.
    let teardowns: [fn(&FakeScreen, ScreenSession); 4] = [
        |_, s| drop(s),
        |_, s| s.end(),
        |_, s| {
            s.cancel_flag().cancel();
            s.end_and_restore();
        },
        |screen, s| {
            screen.watch.interrupt();
            s.end_and_restore();
        },
    ];
    for (i, teardown) in teardowns.into_iter().enumerate() {
        let screen = FakeScreen::new();
        let mut session = start(&screen);
        session.restore_front_on_end();
        put_in_front(&screen, other_app());
        teardown(&screen, session);
        assert!(screen.windows.activated().is_empty(), "teardown {i}");
    }
}

/// `app` in front in a window titled `title`.
#[cfg(target_os = "macos")] // for the macOS-id tests only
fn put_titled_in_front(screen: &FakeScreen, app: AppInfo, title: &str) {
    put_in_front(screen, app);
    let mut windows = screen.windows.windows.lock().unwrap().clone();
    windows[0].title = Some(title.into());
    screen.windows.set_windows(windows);
}

// macOS bundle ids; the Windows and Linux lists are tested in os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn restore_front_skipped_when_front_is_denied_or_protected() {
    let ifa = AppInfo {
        pid: FAKE_IFA_PID,
        bundle_id: Some("org.ifa.desktop".into()),
        name: "Ifa".into(),
    };
    let firefox = AppInfo {
        pid: 220,
        bundle_id: Some("org.mozilla.firefox".into()),
        name: "Firefox".into(),
    };
    let tor = AppInfo {
        pid: 230,
        bundle_id: Some("org.torproject.torbrowser".into()),
        name: "Tor Browser".into(),
    };
    let fronts: [(AppInfo, &str); 4] = [
        (vault(), "Coffre"),
        (firefox, "Navigation privée — Firefox"),
        (tor, "Tor Browser"),
        (ifa, "Ifa"),
    ];
    for (app, title) in fronts {
        let screen = FakeScreen::new();
        let mut session = start(&screen);
        session.restore_front_on_end();
        put_titled_in_front(&screen, app.clone(), title);
        session.end_and_restore();
        assert!(screen.windows.activated().is_empty(), "{}", app.name);
    }
    // A protected window (a secret was typed there) in front.
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    session.restore_front_on_end();
    session.set_protected(vec![ifa_screen::Protected {
        pid: other_app().pid,
        window: None,
        pages: vec![],
        frame: None,
    }]);
    put_in_front(&screen, other_app());
    session.end_and_restore();
    assert!(screen.windows.activated().is_empty());
}

fn local_rule(names: &[&str], hosts: &[&str]) -> ifa_screen::PrivacyRules {
    let mut rules = FakeScreen::new().rules();
    rules.sensitive.push(ifa_screen::SensitiveRule {
        source: "notes".into(),
        bundles: vec![],
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
        names: names.iter().map(|n| n.to_string()).collect(),
        access: ifa_screen::SensitiveAccess::Local,
    });
    rules
}

fn tree_only() -> ObserveRequest {
    ObserveRequest {
        image: false,
        ..ObserveRequest::default()
    }
}

#[test]
fn tag_change_during_tree_read_is_stale() {
    // The front window's title starts naming a local app while its tree is read.
    let screen = FakeScreen::new();
    let rules = local_rule(&["Carnet"], &[]);
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    let obs = session.observe(tree_only()).unwrap();
    assert!(!obs.local_only);
    let windows = Arc::clone(&screen.windows);
    screen.react(move |a| {
        if matches!(a, FakeAction::WindowRead(_)) {
            let mut list = windows.windows.lock().unwrap().clone();
            for w in list.iter_mut().filter(|w| w.id == 1) {
                w.title = Some("Carnet".into());
            }
            windows.set_windows(list);
        }
    });
    assert_eq!(
        session.observe(tree_only()).err(),
        Some(ScreenError::StaleSnapshot)
    );
}

#[test]
fn tree_url_local_while_untagged_is_stale() {
    // The scene shows no web area, but the tree holds a local page.
    let screen = FakeScreen::new();
    login_area(
        &screen,
        Some("https://notes.example.com/"),
        Rect::new(450.0, 100.0, 400.0, 150.0),
    );
    let rules = local_rule(&[], &["notes.example.com"]);
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    assert_eq!(
        session.observe(tree_only()).err(),
        Some(ScreenError::StaleSnapshot)
    );
    // Another page in the tree: observed, untagged.
    let screen = FakeScreen::new();
    login_area(
        &screen,
        Some("https://exemple.org/"),
        Rect::new(450.0, 100.0, 400.0, 150.0),
    );
    let rules = local_rule(&[], &["notes.example.com"]);
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    assert!(!session.observe(tree_only()).unwrap().local_only);
}

fn refuse_rule(hosts: &[&str]) -> ifa_screen::PrivacyRules {
    let mut rules = FakeScreen::new().rules();
    rules.sensitive.push(ifa_screen::SensitiveRule {
        source: "bank".into(),
        bundles: vec![],
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
        names: vec![],
        access: ifa_screen::SensitiveAccess::Refuse,
    });
    rules
}

fn invalid(r: ifa_screen::Result<()>) -> bool {
    matches!(r, Err(ScreenError::InvalidInput(_)))
}

#[test]
fn open_url_https_only() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    for url in [
        "http://example.com/",
        "javascript:alert(1)",
        "file:///etc/hosts",
        "data:text/html,<b>x</b>",
        "https:example.com",
        "ftp://example.com/",
        "",
    ] {
        assert!(invalid(session.open_url(url)), "{url}");
    }
    assert!(screen.opener.opened().is_empty());
    session
        .open_url("https://www.youtube.com/results?search_query=awa")
        .unwrap();
    session
        .open_url("HTTPS://mail.google.com/mail/u/0/#inbox")
        .unwrap();
    assert_eq!(
        screen.opener.opened(),
        vec![
            "https://www.youtube.com/results?search_query=awa".to_string(),
            "HTTPS://mail.google.com/mail/u/0/#inbox".to_string(),
        ]
    );
}

#[test]
fn open_url_refuses_denied_and_sensitive_hosts() {
    let screen = FakeScreen::new();
    let mut rules = refuse_rule(&["banque.example.com"]);
    rules.denied_hosts.push("casino.example.org".into());
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    for url in [
        "https://casino.example.org/",
        "https://www.casino.example.org/jeux",
        "https://CASINO.example.org.:443/",
        "https://banque.example.com/comptes",
        "https://app.banque.example.com/",
        // UTS-46 maps these dots to `.`: still the denied host once trimmed.
        "https://casino.example.org\u{3002}/",
        "https://casino.example.org\u{FF0E}/",
        "https://www.casino.example.org\u{FF61}/jeux",
    ] {
        assert_eq!(
            session.open_url(url),
            Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedSite)),
            "{url}"
        );
    }
    // Account pages take the single sensitive-page path.
    for url in [
        "https://myaccount.google.com/security",
        "https://mail.google.com/mail/u/0/#settings/fwdandpop",
    ] {
        assert_eq!(
            session.open_url(url),
            Err(ScreenError::PrivacyRefused(PrivacyReason::SensitivePage)),
            "{url}"
        );
    }
    assert!(screen.opener.opened().is_empty());
    session.open_url("https://example.com/").unwrap();
    assert_eq!(screen.opener.opened().len(), 1);
}

#[test]
fn open_url_rejects_userinfo_and_long() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let long = format!("https://example.com/{}", "a".repeat(2048));
    for url in [
        "https://user@example.com/",
        "https://user:pass@example.com/",
        "https://example.com@casino.example.org/",
        "https://example.com\\@evil.example/",
        "https:///path",
        "https://exa mple.com/",
        "https://example.com/a b",
        "https://example.com/\n",
        "https://ex%61mple.com/",
        "https://[::1]/",
        // Non-canonical IPv4 forms browsers read as 127.0.0.1.
        "https://2130706433/",
        "https://0x7f.0.0.1/",
        "https://0177.0.0.1/",
        "https://127.1/",
        "https://127.0.0.01/",
        "https://example.com:0/",
        "https://example.com:65536/",
        "https://example.com:99999/",
        long.as_str(),
    ] {
        assert!(invalid(session.open_url(url)), "{url}");
    }
    assert!(screen.opener.opened().is_empty());
    let max = format!("https://example.com/{}", "a".repeat(2048 - 20));
    assert_eq!(max.len(), 2048);
    session.open_url(&max).unwrap();
    session.open_url("https://example.com:65535/").unwrap();
    session.open_url("https://203.0.113.7/").unwrap();
}

#[test]
fn open_url_refuses_denied_ipv4_host() {
    let screen = FakeScreen::new();
    let mut rules = screen.rules();
    rules.denied_hosts.push("203.0.113.7".into());
    let mut session = ScreenSession::start(screen.backends(), rules, Box::new(|| {})).unwrap();
    assert_eq!(
        session.open_url("https://203.0.113.7/"),
        Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedSite))
    );
    assert!(screen.opener.opened().is_empty());
}

#[test]
fn open_url_invalidates_snapshot() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let obs = observe(&mut session);
    let send = node_id(&obs, "Envoyer");
    session.open_url("https://example.com/").unwrap();
    assert_eq!(
        session
            .act(
                obs.snapshot_id,
                &ScreenAction::Click {
                    target: Target::Element { id: send },
                    button: MouseButton::Left,
                    count: 1,
                },
                ActionRisk::Consequential,
            )
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
    // A refused address invalidates it too.
    let obs = observe(&mut session);
    assert!(invalid(session.open_url("http://example.com/")));
    assert_eq!(
        session
            .act(obs.snapshot_id, &click_at(150.0, 150.0), ActionRisk::Input)
            .err(),
        Some(ScreenError::StaleSnapshot)
    );
}

#[test]
fn open_url_after_interrupt_refused() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    screen.watch.interrupt();
    assert_eq!(
        session.open_url("https://example.com/"),
        Err(ScreenError::Interrupted)
    );
    let mut session = start(&screen);
    session.cancel_flag().cancel();
    assert_eq!(
        session.open_url("https://example.com/"),
        Err(ScreenError::Interrupted)
    );
    assert!(screen.opener.opened().is_empty());
}

#[test]
fn site_keys_use_the_snapshot_page() {
    let screen = FakeScreen::new();
    // Focus outside any text field.
    screen.ax.set_focused(None);
    let mut session = start(&screen);
    let k = ScreenAction::Key { keys: "k".into() };
    let obs = observe(&mut session);
    let (risk, _, _) = session.classify(obs.snapshot_id, &k).unwrap();
    assert_eq!(risk, ActionRisk::Consequential);
    screen
        .windows
        .set_url(WebUrl::Url("https://www.youtube.com/watch?v=abc".into()));
    let obs = observe(&mut session);
    let (risk, _, _) = session.classify(obs.snapshot_id, &k).unwrap();
    assert_eq!(risk, ActionRisk::Navigate);
    // The page left YouTube by itself before the key: the key is not sent as navigation.
    screen
        .windows
        .set_url(WebUrl::Url("https://studio.youtube.com/".into()));
    assert_eq!(
        session.act(obs.snapshot_id, &k, ActionRisk::Navigate).err(),
        Some(ScreenError::StaleSnapshot)
    );
    assert!(screen.poster.events().is_empty());
}

#[test]
fn open_url_refuses_local_hosts_and_long_queries() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let long_query = format!("https://example.com/?q={}", "a".repeat(511));
    for url in [
        "https://127.0.0.1/",
        "https://127.8.9.10/",
        "https://10.1.2.3/",
        "https://172.16.0.1/",
        "https://172.31.255.255/",
        "https://192.168.1.1/admin",
        "https://169.254.169.254/latest/meta-data",
        "https://0.0.0.0/",
        "https://localhost/",
        "https://LOCALHOST./",
        "https://app.localhost/",
        "https://imprimante.local/",
        "https://nas.LOCAL./",
        "https://100.64.0.1/",
        "https://100.127.255.254/",
        "https://0.1.2.3/",
        "https://198.18.0.1/",
        "https://224.0.0.1/",
        "https://255.255.255.255/",
        "https://[::ffff:127.0.0.1]/",
        "https://metadata.google.internal/",
        "https://routeur.lan/",
        "https://box.home/",
        "https://nas.home.arpa/",
        "https://serveur.localdomain/",
        long_query.as_str(),
    ] {
        assert!(invalid(session.open_url(url)), "{url}");
    }
    assert!(screen.opener.opened().is_empty());
    // Just under the caps, and look-alikes of local names, are fine.
    let max_query = format!("https://example.com/?q={}", "a".repeat(510));
    for url in [
        max_query.as_str(),
        "https://172.32.0.1/",
        "https://100.128.0.1/",
        "https://local.example.com/",
        "https://internal.example.com/",
        "https://home.example.com/",
        "https://example.com/#q=x",
    ] {
        session.open_url(url).unwrap();
    }
    // A long fragment is not a query.
    let long_fragment = format!("https://example.com/#{}", "a".repeat(1000));
    session.open_url(&long_fragment).unwrap();
}

#[test]
fn catalog_starts_are_exact() {
    for url in ifa_screen::CATALOG_START_URLS {
        assert!(ifa_screen::is_catalog_start(url));
    }
    for url in [
        "https://www.youtube.com/results?search_query=awa",
        "https://mail.google.com/mail/u/0/#search/awa",
        "https://www.youtube.com/?x=1",
        "https://www.youtube.com",
        "https://www.youtube.com.example.org/",
        "https://example.com/",
    ] {
        assert!(!ifa_screen::is_catalog_start(url), "{url}");
    }
}

#[test]
fn open_url_is_printable_ascii_with_a_punycode_host() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    for url in [
        "https://example.com/\u{200B}",
        "https://example.com/a\u{202E}b",
        "https://example.com/a\u{2066}b",
        "https://example.com/pay\u{00AD}ment",
        "https://example.com/x\u{FE0F}",
        "https://example.com/x\u{E0041}",
        "https://example.com/café",
        "https://example.com/?q=thé",
        "https://example.com/#\u{200D}",
    ] {
        assert!(invalid(session.open_url(url)), "{url:?}");
    }
    assert!(screen.opener.opened().is_empty());
    // An internationalised host opens (and is checked) in its punycode form.
    session.open_url("https://bücher.example/livres").unwrap();
    session.open_url("https://\u{0430}pple.example/").unwrap();
    // UTS-46 drops invisible characters of a host: what opens is the plain host.
    session.open_url("https://exa\u{200B}mple.com/").unwrap();
    assert_eq!(
        screen.opener.opened(),
        [
            "https://xn--bcher-kva.example/livres",
            "https://xn--pple-43d.example/",
            "https://example.com/",
        ]
    );
    for b in screen.opener.opened().concat().bytes() {
        assert!((0x21..=0x7e).contains(&b));
    }
}

#[test]
fn focused_field_text_reads_only_a_reliable_live_value() {
    let screen = FakeScreen::new();
    let mut session = start(&screen);
    let doc = screen.refs.document;
    screen.ax.set_value(doc, Some("J'arrive à 15 h"));
    let obs = observe(&mut session);
    let text = |s: &ScreenSession| s.focused_field_text(obs.snapshot_id).map(|t| t.to_string());
    assert_eq!(text(&session).as_deref(), Some("J'arrive à 15 h"));
    // An empty field (or a web area with no value) cannot be checked.
    screen.ax.set_value(doc, None);
    assert_eq!(text(&session), None);
    screen.ax.set_value(doc, Some("ok"));
    // Focus on a button, a secret field, nowhere, or in another app: not readable.
    for focus in [Some(screen.refs.send), Some(screen.refs.password), None] {
        screen.ax.set_focused(focus);
        assert_eq!(text(&session), None);
    }
    screen.ax.set_focused(Some(doc));
    screen.ax.set_pid(doc, Some(4242));
    assert_eq!(text(&session), None);
    screen.ax.set_pid(doc, Some(FakeScreen::EDITOR_PID));
    // A field turning secret between the two reads is not read.
    let mut secret = screen.ax.attrs_of(doc);
    secret.role = "AXSecureTextField".into();
    screen.ax.set_attrs_on_value_read(doc, secret);
    assert_eq!(text(&session), None);
    // An app where a secret or code was typed: its fields are never read for a card.
    let screen = FakeScreen::new();
    screen.ax.set_value(screen.refs.document, Some("482913"));
    let mut session = start(&screen);
    let obs = observe(&mut session);
    assert!(session.focused_field_text(obs.snapshot_id).is_some());
    session.set_protected(vec![ifa_screen::Protected {
        pid: FakeScreen::EDITOR_PID,
        window: None,
        pages: Vec::new(),
        frame: None,
    }]);
    assert_eq!(session.focused_field_text(obs.snapshot_id), None);
}
