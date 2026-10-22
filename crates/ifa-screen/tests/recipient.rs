//! Identity of a send's recipient for standing send grants (step 5 Task 13).

use ifa_screen::{
    email_address, fold_identity, grant_text, name_groups, recipient_identity, recipient_key,
    AxNode, Recipient, RecipientField, Rect, SendRecipients,
};

fn recipients(list: &[(RecipientField, &str)]) -> SendRecipients {
    SendRecipients {
        recipients: list
            .iter()
            .map(|(field, text)| Recipient {
                field: *field,
                text: text.to_string(),
            })
            .collect(),
        subject: None,
    }
}

fn node(id: u32, role: &str, label: &str, value: Option<&str>, frame: Rect) -> AxNode {
    AxNode {
        id,
        role: role.into(),
        label: label.into(),
        value: value.map(String::from),
        secure: false,
        frame,
        enabled: true,
        focused: false,
        pressable: false,
        depth: 1,
        in_web_area: false,
        ancestor_labels: vec![],
        ancestors_truncated: false,
        alt_labels: vec![],
        web_area_url: None,
        masked: false,
    }
}

#[test]
fn fold_strips_emoji_accents_and_bidi() {
    assert_eq!(fold_identity("Maman ❤️"), fold_identity("maman"));
    assert_eq!(fold_identity("Mâman\u{202E}").as_deref(), Some("maman"));
    assert_eq!(
        fold_identity("  Awa\u{200B}   Zinsou ").as_deref(),
        Some("awa zinsou")
    );
    // Full-width and compatibility forms fold like their plain letters (NFKC).
    assert_eq!(fold_identity("Ｋｏｆｆｉ").as_deref(), Some("koffi"));
    assert_eq!(
        fold_identity("awa@example.com").as_deref(),
        Some("awa example com")
    );
    for none in ["", "   ", "❤️🎉", "\u{202E}\u{200B}", &"a".repeat(81)] {
        assert_eq!(fold_identity(none), None, "{none:?}");
    }
    assert!(fold_identity(&"a".repeat(80)).is_some());
}

#[test]
fn grant_text_is_nfc_and_trimmed() {
    assert_eq!(grant_text("  Bonjour \n"), "Bonjour");
    // « é » decomposed and composed are the same text.
    assert_eq!(
        grant_text("Bonne journ\u{0065}\u{0301}e"),
        grant_text("Bonne journée")
    );
    assert_ne!(grant_text("Bonjour !"), grant_text("Bonjour"));
}

#[test]
fn mail_form_single_recipient() {
    let one = recipients(&[(RecipientField::To, "Maman <Maman.K@Example.COM>")]);
    assert_eq!(
        recipient_identity(&one).as_deref(),
        Some("mail:Maman.K@example.com")
    );
    assert_eq!(
        recipient_identity(&one),
        recipient_key("Maman.K@example.com")
    );
    let two = recipients(&[
        (RecipientField::To, "Maman <maman@example.com>"),
        (RecipientField::To, "Koffi <koffi@example.com>"),
    ]);
    assert_eq!(recipient_identity(&two), None);
    // A copy is another recipient.
    let cc = recipients(&[
        (RecipientField::To, "Maman <maman@example.com>"),
        (RecipientField::Cc, "Koffi <koffi@example.com>"),
    ]);
    assert_eq!(recipient_identity(&cc), None);
    let bcc_only = recipients(&[(RecipientField::Bcc, "maman@example.com")]);
    assert_eq!(recipient_identity(&bcc_only), None);
    // A chip showing only a name cannot be bound to an address.
    let name_only = recipients(&[(RecipientField::To, "Maman")]);
    assert_eq!(recipient_identity(&name_only), None);
}

#[test]
fn mail_address_is_exact_not_folded() {
    // Punctuation is part of an address: these never collide.
    assert_ne!(recipient_key("a.b@x.com"), recipient_key("ab@x.com"));
    assert_eq!(
        recipient_key("a b x com").map(|k| k.starts_with("chat:")),
        Some(true)
    );
    assert_ne!(recipient_key("a.b@x.com"), recipient_key("a b x com"));
    // Only the domain's case is ignored.
    assert_eq!(
        recipient_key("Awa@Example.com"),
        recipient_key("Awa@example.COM")
    );
    assert_ne!(
        recipient_key("Awa@example.com"),
        recipient_key("awa@example.com")
    );
    for bad in [
        "a@b",
        "@x.com",
        "a@@x.com",
        "a b@x.com",
        "Awa <a@x.com",
        "<a@x.com> <b@x.com>",
        "a\u{200B}@x.com",
        "a@x..com",
    ] {
        assert_eq!(email_address(bad), None, "{bad:?}");
        assert_eq!(recipient_key(bad), None, "{bad:?}");
    }
}

#[test]
fn chat_heading_above_message_field() {
    let chat = recipients(&[(RecipientField::Chat, "Maman ❤️")]);
    assert_eq!(recipient_identity(&chat).as_deref(), Some("chat:Maman ❤️"));
    assert_eq!(recipient_identity(&chat), recipient_key(" Maman ❤️ "));
}

#[test]
fn chat_name_must_match_exactly() {
    let shown = |name: &str| recipient_identity(&recipients(&[(RecipientField::Chat, name)]));
    assert_ne!(shown("Maman."), recipient_key("Maman"));
    assert_ne!(shown("Maman"), recipient_key("maman"));
    assert_ne!(shown("Maman"), recipient_key("Maman ❤️"));
    assert_ne!(shown("Mâman"), recipient_key("Maman"));
    assert_ne!(shown("Maman\u{202E}"), recipient_key("Maman"));
    // Composed and decomposed accents are the same name.
    assert_eq!(shown("Mâman"), recipient_key("Ma\u{0302}man"));
    // A chat header holding an address is not a chat name.
    assert_eq!(shown("maman@example.com"), None);
}

#[test]
fn no_heading_is_none() {
    let empty = SendRecipients {
        recipients: vec![],
        subject: None,
    };
    assert_eq!(recipient_identity(&empty), None);
    // A header that folds to nothing (only an emoji) is unreadable.
    let emoji = recipients(&[(RecipientField::Chat, "❤️")]);
    assert_eq!(recipient_identity(&emoji), None);
    assert_eq!(recipient_key("❤️"), None);
}

#[test]
fn two_candidate_headings_is_none() {
    let two = recipients(&[
        (RecipientField::Chat, "Maman"),
        (RecipientField::Chat, "Koffi"),
    ]);
    assert_eq!(recipient_identity(&two), None);
}

#[test]
fn same_name_visible_twice_counts_two_groups_besides_the_header() {
    let header = Rect::new(400.0, 10.0, 300.0, 30.0);
    let header_text = Rect::new(402.0, 12.0, 100.0, 26.0);
    let row = Rect::new(0.0, 100.0, 300.0, 60.0);
    let row_text = Rect::new(10.0, 105.0, 120.0, 20.0);
    let mut nodes = vec![
        node(0, "AXHeading", "", None, header),
        node(1, "AXStaticText", "", Some("Maman"), header_text),
        node(2, "AXRow", "Maman, Bonjour, 08:00", None, row),
        node(3, "AXStaticText", "", Some("Maman ❤️"), row_text),
        node(
            4,
            "AXStaticText",
            "",
            Some("Koffi"),
            Rect::new(10.0, 205.0, 120.0, 20.0),
        ),
    ];
    // The open chat's header and its row in the list: two places, one person.
    assert_eq!(name_groups(&nodes, "maman"), 2);
    // Another chat with the same name in the list (or search results).
    nodes.push(node(
        5,
        "AXStaticText",
        "",
        Some("Maman"),
        Rect::new(10.0, 305.0, 120.0, 20.0),
    ));
    assert_eq!(name_groups(&nodes, "maman"), 3);
    // A longer name starting with it is counted too (fails toward asking).
    nodes.push(node(
        6,
        "AXStaticText",
        "Maman Koffi",
        None,
        Rect::new(10.0, 405.0, 120.0, 20.0),
    ));
    assert_eq!(name_groups(&nodes, "maman"), 4);
    // « Mamans » is another word.
    nodes.push(node(
        7,
        "AXStaticText",
        "Mamans du quartier",
        None,
        Rect::new(10.0, 505.0, 120.0, 20.0),
    ));
    assert_eq!(name_groups(&nodes, "maman"), 4);
}
