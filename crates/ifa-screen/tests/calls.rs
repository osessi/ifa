//! Incoming calls: the banner tree read (fake AX and UI Automation trees), the call classifier
//! and the fake observer's presses.

use ifa_screen::fakes::FakeBannerWatch;
use ifa_screen::{
    banners_from_window, classify_call, read_banner_window, Banner, BannerControl, BannerNode,
    BannerRead, BannerToken, BannerWatch, ControlKind, NodeKind, Press, CALLER_MAX_CHARS,
};

/// A fake accessibility element.
#[derive(Debug, Clone, PartialEq)]
struct Node {
    kind: NodeKind,
    text: Option<String>,
    actions: Vec<String>,
    children: Vec<Node>,
}

fn node(kind: NodeKind, children: Vec<Node>) -> Node {
    Node {
        kind,
        text: None,
        actions: Vec::new(),
        children,
    }
}

fn text(t: &str) -> Node {
    Node {
        text: Some(t.into()),
        ..node(NodeKind::Text, vec![])
    }
}

fn button(label: &str) -> Node {
    Node {
        text: Some(label.into()),
        ..node(NodeKind::Button, vec![])
    }
}

fn group(children: Vec<Node>) -> Node {
    node(NodeKind::Notification, children)
}

fn window(children: Vec<Node>) -> Node {
    node(NodeKind::Other, children)
}

impl BannerNode for Node {
    fn kind(&self) -> NodeKind {
        self.kind
    }
    fn text(&self) -> Option<String> {
        self.text.clone().filter(|_| self.kind == NodeKind::Text)
    }
    fn label(&self) -> Option<String> {
        self.text.clone().filter(|_| self.kind == NodeKind::Button)
    }
    fn custom_actions(&self) -> Vec<String> {
        self.actions.clone()
    }
    fn children(&self) -> Vec<Self> {
        self.children.clone()
    }
}

fn reads(root: Node) -> Vec<BannerRead> {
    read_banner_window(root, &|| false)
        .expect("not cut")
        .into_iter()
        .enumerate()
        .map(|(i, p)| BannerRead {
            banner: p.banner,
            controls: p.controls.into_iter().map(|(c, _)| c).collect(),
            token: Some(BannerToken(i as u64 + 1)),
        })
        .collect()
}

/// macOS FaceTime / Continuity: a notification element with two buttons.
fn facetime(caller: &str) -> Node {
    window(vec![group(vec![
        text("FaceTime"),
        text(caller),
        text("Appel audio FaceTime"),
        button("Accepter"),
        button("Refuser"),
    ])])
}

/// macOS 13+ app notification: the answers are custom actions of the notification element.
fn whatsapp_mac() -> Node {
    let mut g = group(vec![
        text("WhatsApp"),
        text("Koffi"),
        text("Appel vocal entrant"),
    ]);
    g.actions = vec![
        "AXPress".into(),
        "Name:Accept\nTarget:0x0\nSelector:(null)".into(),
        "Name:Decline\nTarget:0x0\nSelector:(null)".into(),
        "AXShowMenu".into(),
    ];
    window(vec![g])
}

/// A Windows toast: no notification element, the whole window is one banner.
fn teams_toast() -> Node {
    window(vec![node(
        NodeKind::Other,
        vec![
            text("Microsoft Teams"),
            text("Awa Zinsou"),
            text("vous appelle"),
            button("Répondre"),
            button("Refuser"),
        ],
    )])
}

#[test]
fn call_banner_classified_generic() {
    let ft = &reads(facetime("Awa"))[0];
    let call = classify_call(ft).expect("FaceTime call");
    assert_eq!(call.app, "FaceTime");
    assert_eq!(call.caller.as_deref(), Some("Awa"));
    assert_eq!((call.accept, call.decline), (Some(0), Some(1)));
    assert_eq!(call.token, Some(BannerToken(1)));
    assert_eq!(ft.controls[0].kind, ControlKind::Button);

    let wa = &reads(whatsapp_mac())[0];
    assert_eq!(
        wa.controls,
        vec![
            BannerControl {
                label: "Accept".into(),
                kind: ControlKind::CustomAction
            },
            BannerControl {
                label: "Decline".into(),
                kind: ControlKind::CustomAction
            },
        ]
    );
    let call = classify_call(wa).expect("WhatsApp call");
    assert_eq!(call.caller.as_deref(), Some("Koffi"));
    assert_eq!((call.accept, call.decline), (Some(0), Some(1)));

    let teams = &reads(teams_toast())[0];
    let call = classify_call(teams).expect("Teams toast");
    assert_eq!(call.app, "Microsoft Teams");
    assert_eq!(call.caller.as_deref(), Some("Awa Zinsou"));
    assert_eq!((call.accept, call.decline), (Some(0), Some(1)));

    // Labels with more words, any order.
    let r = BannerRead {
        controls: vec![control("Hang up"), control("Answer call")],
        ..ft.clone()
    };
    let call = classify_call(&r).unwrap();
    assert_eq!((call.accept, call.decline), (Some(1), Some(0)));
}

fn control(label: &str) -> BannerControl {
    BannerControl {
        label: label.into(),
        kind: ControlKind::Button,
    }
}

fn message(controls: &[&str]) -> BannerRead {
    BannerRead {
        banner: Banner {
            app_name: "Messages".into(),
            title: Some("Awa".into()),
            subtitle: None,
            body: Some("Tu peux accepter l'invitation ?".into()),
        },
        controls: controls.iter().map(|c| control(c)).collect(),
        token: Some(BannerToken(7)),
    }
}

#[test]
fn message_banner_not_a_call() {
    // « Répondre » is « reply » on a message, « Ignorer » closes any notification.
    for controls in [
        &[][..],
        &["Répondre"],
        &["Répondre", "Ignorer"],
        &["Répondre", "Marquer comme lu"],
        &["Archiver", "Supprimer"],
        &["Accepter"],
        &["Refuser"],
        &["Accepterais", "Refuserais"],
    ] {
        assert_eq!(classify_call(&message(controls)), None, "{controls:?}");
    }
    // The body's words never count, only the controls.
    assert!(classify_call(&message(&["Accepter", "Ignorer"])).is_some());
    assert!(classify_call(&message(&["Répondre", "Refuser"])).is_some());
}

#[test]
fn caller_name_plain_and_bounded() {
    let long = format!("Awa\u{202E}{}\u{200B}\n", "x".repeat(500));
    let call = classify_call(&reads(facetime(&long))[0]).unwrap();
    let caller = call.caller.unwrap();
    assert!(caller.starts_with("Awax"));
    assert_eq!(caller.chars().count(), CALLER_MAX_CHARS);
    assert!(!caller
        .chars()
        .any(|c| c.is_control() || ('\u{2000}'..='\u{206F}').contains(&c)));
    // Not readable (empty, or the app's own name): « un appel ».
    let mut r = reads(facetime("FaceTime")).remove(0);
    assert_eq!(classify_call(&r).unwrap().caller, None);
    r.banner.title = None;
    assert_eq!(classify_call(&r).unwrap().caller, None);
    // The Debug dump never holds the name.
    let call = classify_call(&reads(facetime("Awa"))[0]).unwrap();
    assert!(!format!("{call:?}").contains("Awa"));
}

#[test]
fn controls_stay_with_their_notification() {
    // A stack: the outer element holds two notifications; each keeps its own controls.
    let root = window(vec![group(vec![
        button("Tout effacer"),
        group(vec![
            text("FaceTime"),
            text("Awa"),
            text("Appel"),
            button("Accepter"),
            button("Refuser"),
        ]),
        group(vec![
            text("Mail"),
            text("Koffi"),
            text("Facture"),
            button("Archiver"),
        ]),
    ])]);
    let r = reads(root);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].banner.app_name, "FaceTime");
    assert_eq!(r[0].controls.len(), 2);
    assert_eq!(r[1].controls, vec![control("Archiver")]);
    // Each control's press is the element (or custom action) it came from.
    let parts = read_banner_window(whatsapp_mac(), &|| false).unwrap();
    assert!(
        matches!(&parts[0].controls[0].1, Press::Action(_, raw) if raw.starts_with("Name:Accept"))
    );
    let parts = read_banner_window(facetime("Awa"), &|| false).unwrap();
    assert!(
        matches!(&parts[0].controls[1].1, Press::Default(n) if n.label().as_deref() == Some("Refuser"))
    );
}

#[test]
fn read_matches_text_only_parse() {
    // Without controls the read gives exactly the notices' banners.
    let groups = vec![
        vec!["WhatsApp".to_string(), "Awa".into(), "Salut".into()],
        vec![
            "Gmail".to_string(),
            "Koffi".into(),
            "Objet".into(),
            "Corps".into(),
        ],
    ];
    let root = window(
        groups
            .iter()
            .map(|g| group(g.iter().map(|t| text(t)).collect()))
            .chain([text("loose")])
            .collect(),
    );
    let read: Vec<Banner> = reads(root).into_iter().map(|r| r.banner).collect();
    assert_eq!(read, banners_from_window(&["loose".into()], &groups));
}

#[test]
fn cut_read_gives_nothing() {
    assert!(read_banner_window(facetime("Awa"), &|| true).is_none());
    let many = window((0..41).map(|i| text(&format!("t{i}"))).collect());
    assert!(read_banner_window(many, &|| false).is_none());
}

#[test]
fn fake_watch_records_presses() {
    let w = FakeBannerWatch::new();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let s = seen.clone();
    let _guard = w
        .start_reads(
            Box::new(move |r| s.lock().unwrap().push(r)),
            Box::new(|| {}),
        )
        .unwrap();
    w.show_read(reads(facetime("Awa")).remove(0));
    assert_eq!(seen.lock().unwrap().len(), 1);
    w.press(BannerToken(1), 0).unwrap();
    w.set_press_result(Some(ifa_screen::ScreenError::StaleSnapshot));
    assert!(w.press(BannerToken(1), 1).is_err());
    assert_eq!(w.presses(), vec![(BannerToken(1), 0), (BannerToken(1), 1)]);
}
