//! Who a send goes to and what it sends, read live from the compose or chat region of the
//! focused field (`ScreenSession::send_context`). Fake screen only, no OS.

use ifa_screen::fakes::FakeScreen;
use ifa_screen::{
    AxAttrs, MouseButton, ObserveRequest, RecipientField, Rect, ScreenAction, ScreenSession,
    SendContext, Target,
};

fn start(screen: &FakeScreen) -> ScreenSession {
    ScreenSession::start(screen.backends(), screen.rules(), Box::new(|| {})).unwrap()
}

/// Context of a click on the button labelled `label` (`None`: the focused field sends by Enter).
fn context(screen: &FakeScreen, label: Option<&str>) -> SendContext {
    let mut session = start(screen);
    let obs = session.observe(ObserveRequest::default()).unwrap();
    let target = label.map(|label| {
        let id = obs
            .ax
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|n| n.label == label)
            .unwrap_or_else(|| panic!("no node {label}"))
            .id;
        let click = ScreenAction::Click {
            target: Target::Element { id },
            button: MouseButton::Left,
            count: 1,
        };
        session
            .classify(obs.snapshot_id, &click)
            .unwrap()
            .2
            .unwrap()
    });
    session.send_context(obs.snapshot_id, target.as_ref())
}

fn recipients(c: &SendContext) -> Option<Vec<(RecipientField, String)>> {
    c.recipients.as_ref().map(|r| {
        r.recipients
            .iter()
            .map(|r| (r.field, r.text.clone()))
            .collect()
    })
}

fn message(c: &SendContext) -> Option<String> {
    c.message.as_ref().map(|m| m.to_string())
}

fn el(role: &str, description: &str, value: Option<&str>, frame: Rect) -> AxAttrs {
    AxAttrs {
        role: role.into(),
        description: Some(description.into()),
        value: value.map(String::from),
        frame: Some(frame),
        enabled: true,
        ..AxAttrs::default()
    }
}

#[test]
fn mail_compose_shows_to_cc_and_subject() {
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    screen
        .ax
        .set_value(screen.refs.document, Some("Bonjour Awa"));
    // Text typed in the To field and not yet a chip, split on separators.
    screen.ax.set_value(compose.to, Some("koffi@example.com, "));
    for target in [Some("Envoyer"), None] {
        let c = context(&screen, target);
        assert_eq!(message(&c).as_deref(), Some("Bonjour Awa"));
        assert_eq!(
            recipients(&c).unwrap(),
            [
                (RecipientField::To, "Awa <awa@example.com>".into()),
                (RecipientField::To, "koffi@example.com".into()),
                (RecipientField::Cc, "Zinsou <zinsou@example.com>".into()),
            ]
        );
        assert_eq!(
            c.recipients.unwrap().subject.as_deref(),
            Some("Rendez-vous")
        );
    }
}

#[test]
fn injected_recipient_is_shown() {
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    // A recipient added behind the owner's back (a Bcc chip) is on the list.
    let bcc_row = screen.ax.add(
        Some(compose.region),
        el("AXGroup", "", None, Rect::new(110.0, 96.0, 780.0, 4.0)),
    );
    screen.ax.add(
        Some(bcc_row),
        el(
            "AXButton",
            "pirate@example.com",
            None,
            Rect::new(130.0, 96.0, 100.0, 4.0),
        ),
    );
    screen.ax.add(
        Some(bcc_row),
        el(
            "AXTextField",
            "Cci",
            None,
            Rect::new(310.0, 96.0, 500.0, 4.0),
        ),
    );
    let c = context(&screen, Some("Envoyer"));
    assert!(recipients(&c)
        .unwrap()
        .contains(&(RecipientField::Bcc, "pirate@example.com".into())));
}

#[test]
fn unreadable_recipient_is_none() {
    // No chip and nothing typed: nobody to show.
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    for chip in screen.ax.kids(compose.to_row) {
        if chip != compose.to {
            screen.ax.reparent(chip, screen.refs.window);
        }
    }
    let cc_row = screen.ax.parent_of(compose.cc).unwrap();
    screen.ax.reparent(cc_row, screen.refs.window);
    let c = context(&screen, Some("Envoyer"));
    assert_eq!(message(&c).as_deref(), Some("Bonjour"));
    assert!(c.recipients.is_none());
    // A recipient field that cannot be read: nothing is verifiable.
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    screen.ax.break_element(compose.to);
    let c = context(&screen, Some("Envoyer"));
    assert!(c.message.is_none() && c.recipients.is_none());
}

#[test]
fn chat_shows_conversation_name() {
    let screen = FakeScreen::new();
    screen.add_chat("Awa Zinsou");
    screen.ax.set_value(screen.refs.document, Some("J'arrive"));
    let c = context(&screen, Some("Envoyer"));
    assert_eq!(message(&c).as_deref(), Some("J'arrive"));
    assert_eq!(
        recipients(&c).unwrap(),
        [(RecipientField::Chat, "Awa Zinsou".into())]
    );
    assert_eq!(c.recipients.unwrap().subject, None);
}

#[test]
fn focus_or_target_outside_the_region_is_not_verifiable() {
    let screen = FakeScreen::new();
    screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    // Focus in the page's search box while « Envoyer » is clicked.
    let search = screen.ax.add(
        Some(screen.refs.window),
        el(
            "AXTextField",
            "Rechercher",
            Some("factures"),
            Rect::new(120.0, 620.0, 300.0, 20.0),
        ),
    );
    screen.ax.set_focused(Some(search));
    let c = context(&screen, Some("Envoyer"));
    assert!(c.message.is_none() && c.recipients.is_none());
    // Focus in a recipient or subject field: that field is not the message.
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    for field in [compose.to, compose.subject] {
        screen.ax.set_focused(Some(field));
        let c = context(&screen, Some("Envoyer"));
        assert!(c.message.is_none() && c.recipients.is_none());
    }
    // A send button outside the compose region.
    let screen = FakeScreen::new();
    screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    screen.ax.add(
        Some(screen.refs.window),
        AxAttrs {
            title: Some("Envoyer maintenant".into()),
            actions: vec!["AXPress".into()],
            ..el("AXButton", "", None, Rect::new(500.0, 620.0, 120.0, 20.0))
        },
    );
    let c = context(&screen, Some("Envoyer maintenant"));
    assert!(c.message.is_none() && c.recipients.is_none());
    // No compose or chat region at all (the window is not one).
    let screen = FakeScreen::new();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    let c = context(&screen, Some("Envoyer"));
    assert!(c.message.is_none() && c.recipients.is_none());
}

#[test]
fn chips_are_told_apart_by_structure_not_text() {
    // Contacts named like a remove button or a field label are still shown.
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    screen.ax.set_value(screen.refs.document, Some("Bonjour"));
    let dupont = screen.ax.add(
        Some(compose.to_row),
        el(
            "AXGroup",
            "Supprimer Dupont",
            None,
            Rect::new(820.0, 62.0, 30.0, 16.0),
        ),
    );
    screen.ax.add(
        Some(dupont),
        AxAttrs {
            actions: vec!["AXPress".into()],
            ..el(
                "AXButton",
                "Supprimer",
                None,
                Rect::new(845.0, 62.0, 5.0, 16.0),
            )
        },
    );
    screen.ax.add(
        Some(compose.to_row),
        el("AXButton", "To", None, Rect::new(850.0, 62.0, 10.0, 16.0)),
    );
    // A chip without a name of its own: its texts, not its remove button.
    let koffi = screen.ax.add(
        Some(compose.to_row),
        el("AXGroup", "", None, Rect::new(860.0, 62.0, 20.0, 16.0)),
    );
    screen.ax.add(
        Some(koffi),
        el(
            "AXStaticText",
            "",
            Some("Koffi"),
            Rect::new(860.0, 62.0, 10.0, 16.0),
        ),
    );
    screen.ax.add(
        Some(koffi),
        AxAttrs {
            actions: vec!["AXPress".into()],
            ..el(
                "AXButton",
                "Retirer",
                None,
                Rect::new(872.0, 62.0, 5.0, 16.0),
            )
        },
    );
    let c = context(&screen, Some("Envoyer"));
    let to: Vec<String> = recipients(&c)
        .unwrap()
        .into_iter()
        .filter(|(f, _)| *f == RecipientField::To)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(
        to,
        ["Awa <awa@example.com>", "Supprimer Dupont", "To", "Koffi"]
    );
    // A second static text reading like the field's label: which is a contact is unknown.
    screen.ax.add(
        Some(compose.to_row),
        el(
            "AXStaticText",
            "",
            Some("À"),
            Rect::new(880.0, 62.0, 5.0, 16.0),
        ),
    );
    assert!(context(&screen, Some("Envoyer")).recipients.is_none());
    // Inside a chip with no name of its own, an element with text that is not static text.
    let screen = FakeScreen::new();
    let compose = screen.add_mail_compose();
    let chip = screen.ax.add(
        Some(compose.to_row),
        el("AXGroup", "", None, Rect::new(820.0, 62.0, 30.0, 16.0)),
    );
    screen.ax.add(
        Some(chip),
        el(
            "AXStaticText",
            "",
            Some("Koffi"),
            Rect::new(820.0, 62.0, 10.0, 16.0),
        ),
    );
    screen.ax.add(
        Some(chip),
        el(
            "AXLink",
            "pirate@example.com",
            None,
            Rect::new(832.0, 62.0, 10.0, 16.0),
        ),
    );
    assert!(context(&screen, Some("Envoyer")).recipients.is_none());
    // A chip with no text, or of an unexpected kind: nothing is skipped silently.
    for role in ["AXGroup", "AXImage"] {
        let screen = FakeScreen::new();
        let compose = screen.add_mail_compose();
        screen.ax.set_value(screen.refs.document, Some("Bonjour"));
        screen.ax.add(
            Some(compose.to_row),
            el(role, "", None, Rect::new(820.0, 62.0, 30.0, 16.0)),
        );
        let c = context(&screen, Some("Envoyer"));
        assert!(c.recipients.is_none(), "{role}");
        assert_eq!(message(&c).as_deref(), Some("Bonjour"));
    }
}
