//! Synthèse des entrées : plans purs (clic, glisser, défilement, frappe,
//! raccourcis) et faux de l'envoi d'événements. Aucun événement réel.

use ifa_screen::fakes::{FakeLayout, RecordingPoster};
use ifa_screen::{
    click_plan, drag_plan, parse_shortcut, scroll_plan, shortcut_plan, typing_plan, validate_event,
    EventPoster, InputEvent, KeyName, Modifiers, MouseButton, Point, ScreenError, Shortcut,
    TypingPace, MAX_SLEEP_MS, MAX_TYPED_CHARS, MAX_TYPING_PAUSE_MS, SYNTHETIC_TAG,
};

const P: Point = Point { x: 120.0, y: 340.0 };

fn rng() -> fastrand::Rng {
    fastrand::Rng::with_seed(7)
}

fn keys(plan: &[InputEvent]) -> Vec<(u16, bool, Modifiers)> {
    plan.iter()
        .filter_map(|e| match e {
            InputEvent::Key {
                keycode,
                down,
                flags,
            } => Some((*keycode, *down, *flags)),
            _ => None,
        })
        .collect()
}

fn unicode(plan: &[InputEvent]) -> Vec<&str> {
    plan.iter()
        .filter_map(|e| match e {
            InputEvent::Unicode(s) => Some(s.as_str()),
            _ => None,
        })
        .collect()
}

fn sleeps(plan: &[InputEvent]) -> Vec<u32> {
    plan.iter()
        .filter_map(|e| match e {
            InputEvent::Sleep(ms) => Some(*ms),
            _ => None,
        })
        .collect()
}

const CMD: Modifiers = Modifiers {
    cmd: true,
    shift: false,
    alt: false,
    ctrl: false,
};

#[test]
fn synthetic_tag_spells_ifa1() {
    assert_eq!(SYNTHETIC_TAG.to_be_bytes()[4..], *b"IFA1");
}

#[test]
fn click_plan_sequence() {
    assert_eq!(
        click_plan(P, MouseButton::Left, 1),
        vec![
            InputEvent::MouseMove(P),
            InputEvent::Sleep(40),
            InputEvent::MouseDown(MouseButton::Left, P, 1),
            InputEvent::MouseUp(MouseButton::Left, P, 1),
        ]
    );
    let right = click_plan(P, MouseButton::Right, 1);
    assert!(right.contains(&InputEvent::MouseDown(MouseButton::Right, P, 1)));
    assert!(right.contains(&InputEvent::MouseUp(MouseButton::Right, P, 1)));
}

#[test]
fn double_click_click_state() {
    assert_eq!(
        click_plan(P, MouseButton::Left, 2),
        vec![
            InputEvent::MouseMove(P),
            InputEvent::Sleep(40),
            InputEvent::MouseDown(MouseButton::Left, P, 1),
            InputEvent::MouseUp(MouseButton::Left, P, 1),
            InputEvent::Sleep(80),
            InputEvent::MouseDown(MouseButton::Left, P, 2),
            InputEvent::MouseUp(MouseButton::Left, P, 2),
        ]
    );
}

#[test]
fn click_count_is_bounded() {
    // 0 vaut un clic simple ; au-delà du triple clic, triple clic.
    assert_eq!(
        click_plan(P, MouseButton::Left, 0),
        click_plan(P, MouseButton::Left, 1)
    );
    assert_eq!(
        click_plan(P, MouseButton::Left, 9),
        click_plan(P, MouseButton::Left, 3)
    );
}

#[test]
fn drag_plan_moves_in_ten_steps() {
    let from = Point { x: 0.0, y: 0.0 };
    let to = Point { x: 100.0, y: 50.0 };
    let plan = drag_plan(from, to);
    assert_eq!(plan[0], InputEvent::MouseMove(from));
    assert_eq!(plan[1], InputEvent::Sleep(40));
    assert_eq!(plan[2], InputEvent::MouseDown(MouseButton::Left, from, 1));
    assert_eq!(
        *plan.last().unwrap(),
        InputEvent::MouseUp(MouseButton::Left, to, 1)
    );
    let moves: Vec<Point> = plan[3..]
        .iter()
        .filter_map(|e| match e {
            InputEvent::MouseMove(p) => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(moves.len(), 10);
    assert_eq!(moves[0], Point { x: 10.0, y: 5.0 });
    assert_eq!(*moves.last().unwrap(), to);
    assert_eq!(sleeps(&plan[3..]), vec![15; 10]);
}

#[test]
fn scroll_plan_bounds() {
    assert_eq!(
        scroll_plan(P, 0, 5).unwrap(),
        vec![
            InputEvent::MouseMove(P),
            InputEvent::Sleep(40),
            InputEvent::Scroll {
                at: P,
                dx: 0,
                dy: 5
            },
        ]
    );
    assert!(scroll_plan(P, -50, 50).is_ok());
    for (dx, dy) in [(0, 51), (-51, 0), (0, i32::MIN)] {
        assert!(matches!(
            scroll_plan(P, dx, dy),
            Err(ScreenError::InvalidInput(_))
        ));
    }
}

#[test]
fn parse_shortcut_syntax_and_aliases() {
    let cmd_shift_t = Shortcut {
        mods: Modifiers {
            cmd: true,
            shift: true,
            ..Modifiers::default()
        },
        key: KeyName::Char('t'),
    };
    for s in [
        "cmd+shift+t",
        "Command+Shift+T",
        "⌘+shift+t",
        " cmd + shift + t ",
    ] {
        assert_eq!(parse_shortcut(s).unwrap(), cmd_shift_t, "{s}");
    }
    let opt = parse_shortcut("option+control+left").unwrap();
    assert_eq!(
        opt,
        Shortcut {
            mods: Modifiers {
                alt: true,
                ctrl: true,
                ..Modifiers::default()
            },
            key: KeyName::Left,
        }
    );
    assert_eq!(parse_shortcut("alt+ctrl+left").unwrap(), opt);
    assert_eq!(parse_shortcut("enter").unwrap().key, KeyName::Return);
    assert_eq!(parse_shortcut("cmd+return").unwrap().key, KeyName::Return);
    assert_eq!(parse_shortcut("esc").unwrap().key, KeyName::Escape);
    assert_eq!(parse_shortcut("F5").unwrap().key, KeyName::F(5));
    assert_eq!(parse_shortcut("cmd+,").unwrap().key, KeyName::Char(','));
    assert_eq!(parse_shortcut("cmd+plus").unwrap().key, KeyName::Char('+'));
    assert_eq!(parse_shortcut("pagedown").unwrap().key, KeyName::PageDown);
    assert_eq!(
        parse_shortcut("forwarddelete").unwrap().key,
        KeyName::ForwardDelete
    );
}

#[test]
fn shortcut_parse_errors() {
    for s in [
        "cmd+",
        "cmd+a+b",
        "foo+a",
        "",
        "cmd",
        "cmd+shift",
        "+a",
        "f0",
        "f21",
        "cmd++",
    ] {
        assert!(
            matches!(parse_shortcut(s), Err(ScreenError::InvalidInput(_))),
            "{s:?}"
        );
    }
}

#[test]
fn shortcut_uses_layout_keycode() {
    // AZERTY : le caractère « a » est sur la touche physique Q (code 12).
    let azerty = FakeLayout::azerty();
    let plan = shortcut_plan(&parse_shortcut("cmd+a").unwrap(), &azerty).unwrap();
    let keys = keys(&plan);
    assert!(keys.contains(&(12, true, CMD)), "{keys:?}");
    assert!(keys.contains(&(12, false, CMD)), "{keys:?}");
    assert!(!keys.iter().any(|(code, _, _)| *code == 0), "{keys:?}");

    // Même raccourci en QWERTY : touche A (code 0).
    let us = FakeLayout::us();
    let plan = shortcut_plan(&parse_shortcut("cmd+a").unwrap(), &us).unwrap();
    assert!(keys_contains_down(&plan, 0));

    // cmd+w et cmd+l suivent aussi la disposition.
    let w = shortcut_plan(&parse_shortcut("cmd+w").unwrap(), &azerty).unwrap();
    assert!(keys_contains_down(&w, 6));
    let l = shortcut_plan(&parse_shortcut("cmd+l").unwrap(), &azerty).unwrap();
    assert!(keys_contains_down(&l, 37));
}

fn keys_contains_down(plan: &[InputEvent], code: u16) -> bool {
    keys(plan).iter().any(|(c, down, _)| *c == code && *down)
}

#[test]
fn shortcut_presses_modifiers_around_the_key() {
    let plan = shortcut_plan(&parse_shortcut("cmd+shift+t").unwrap(), &FakeLayout::us()).unwrap();
    let cmd_shift = Modifiers {
        cmd: true,
        shift: true,
        ..Modifiers::default()
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(
        keys(&plan),
        vec![
            (56, true, shift),      // Maj
            (55, true, cmd_shift),  // Commande
            (17, true, cmd_shift),  // T
            (17, false, cmd_shift), // T relâché
            (55, false, shift),
            (56, false, Modifiers::default()),
        ]
    );
}

#[test]
fn named_keys_ignore_layout() {
    let empty = FakeLayout::new(&[]);
    let plan = shortcut_plan(&parse_shortcut("return").unwrap(), &empty).unwrap();
    assert_eq!(
        keys(&plan),
        vec![
            (36, true, Modifiers::default()),
            (36, false, Modifiers::default())
        ]
    );
    for (s, code) in [
        ("tab", 48),
        ("escape", 53),
        ("delete", 51),
        ("forwarddelete", 117),
        ("up", 126),
        ("down", 125),
        ("left", 123),
        ("right", 124),
        ("home", 115),
        ("end", 119),
        ("pageup", 116),
        ("pagedown", 121),
        ("space", 49),
        ("f1", 122),
        ("f12", 111),
    ] {
        let plan = shortcut_plan(&parse_shortcut(s).unwrap(), &empty).unwrap();
        assert!(keys_contains_down(&plan, code), "{s}");
    }
}

#[test]
fn shortcut_char_missing_from_layout_is_refused() {
    let empty = FakeLayout::new(&[]);
    assert!(matches!(
        shortcut_plan(&parse_shortcut("cmd+a").unwrap(), &empty),
        Err(ScreenError::InvalidInput(_))
    ));
}

#[test]
fn typing_uses_unicode_events() {
    let plan = typing_plan("Café œuf 👍🏽", TypingPace::default(), &mut rng()).unwrap();
    let text = unicode(&plan);
    // Un événement par graphème, espaces compris : 10 (le plan en annonçait
    // 9 en oubliant une espace).
    assert_eq!(text.len(), 10, "{text:?}");
    assert_eq!(
        text,
        vec!["C", "a", "f", "é", " ", "œ", "u", "f", " ", "👍🏽"]
    );
    assert!(keys(&plan).is_empty());
}

#[test]
fn typing_newline_and_tab_are_keys() {
    let plan = typing_plan("a\nb\tc\r\nd", TypingPace::default(), &mut rng()).unwrap();
    assert_eq!(unicode(&plan), vec!["a", "b", "c", "d"]);
    let none = Modifiers::default();
    assert_eq!(
        keys(&plan),
        vec![
            (36, true, none),
            (36, false, none),
            (48, true, none),
            (48, false, none),
            (36, true, none),
            (36, false, none),
        ]
    );
}

#[test]
fn typing_keeps_long_graphemes_within_event_limit() {
    // Drapeau d'Écosse : un graphème de 14 unités UTF-16 ; « e » suivi de
    // 30 accents combinants : un graphème de 31 unités, découpé.
    let flag = "🏴\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
    let zalgo: String = std::iter::once('e')
        .chain(std::iter::repeat_n('\u{301}', 30))
        .collect();
    let plan = typing_plan(&format!("{flag}{zalgo}"), TypingPace::default(), &mut rng()).unwrap();
    let text = unicode(&plan);
    assert_eq!(text[0], flag);
    assert!(text
        .iter()
        .all(|s| s.encode_utf16().count() <= 20 && !s.is_empty()));
    assert_eq!(text.concat(), format!("{flag}{zalgo}"));
    // Les morceaux d'un même graphème se suivent sans pause.
    assert_eq!(sleeps(&plan).len(), 1);
}

#[test]
fn typing_pace_bounds() {
    let text = "Bonjour, ça va ? Très bien, merci.";
    let pace = TypingPace::default();
    assert_eq!((pace.min_ms, pace.max_ms), (15, 45));
    let plan = typing_plan(text, pace, &mut rng()).unwrap();
    let pauses = sleeps(&plan);
    assert_eq!(pauses.len(), text.chars().count() - 1);
    assert!(pauses.iter().all(|ms| (15..=45).contains(ms)), "{pauses:?}");
    assert!(pauses.iter().any(|ms| *ms != pauses[0]), "rythme constant");
    // Même graine, même plan.
    assert_eq!(plan, typing_plan(text, pace, &mut rng()).unwrap());

    let fixed = TypingPace {
        min_ms: 20,
        max_ms: 20,
    };
    assert!(sleeps(&typing_plan("abc", fixed, &mut rng()).unwrap())
        .iter()
        .all(|ms| *ms == 20));
    let inverted = TypingPace {
        min_ms: 50,
        max_ms: 10,
    };
    assert!(matches!(
        typing_plan("abc", inverted, &mut rng()),
        Err(ScreenError::InvalidInput(_))
    ));
}

#[test]
fn typing_rejects_over_limit() {
    let at_limit = "é".repeat(MAX_TYPED_CHARS);
    assert!(typing_plan(&at_limit, TypingPace::default(), &mut rng()).is_ok());
    let over = "xé".repeat(MAX_TYPED_CHARS / 2) + "z";
    let err = typing_plan(&over, TypingPace::default(), &mut rng()).unwrap_err();
    assert!(matches!(err, ScreenError::InvalidInput(_)));
    // Le message ne recopie jamais le texte (il peut être un secret).
    assert!(!err.to_string().contains("xé"), "{err}");
}

#[test]
fn typing_rejects_control_characters() {
    let err = typing_plan("motdepasse\u{1b}[2J", TypingPace::default(), &mut rng()).unwrap_err();
    assert!(matches!(err, ScreenError::InvalidInput(_)));
    assert!(!err.to_string().contains("motdepasse"));
}

#[test]
fn typing_empty_text_is_empty_plan() {
    assert!(typing_plan("", TypingPace::default(), &mut rng())
        .unwrap()
        .is_empty());
}

#[test]
fn recording_poster_records_and_tracks_cursor() {
    let poster = RecordingPoster::new(Point { x: 1.0, y: 2.0 });
    assert_eq!(poster.cursor().unwrap(), Point { x: 1.0, y: 2.0 });
    for ev in click_plan(P, MouseButton::Left, 1) {
        poster.post(&ev).unwrap();
    }
    assert_eq!(poster.events(), click_plan(P, MouseButton::Left, 1));
    assert_eq!(poster.cursor().unwrap(), P);
}

#[test]
fn mouse_button_serde_is_lowercase() {
    assert_eq!(
        serde_json::to_string(&MouseButton::Right).unwrap(),
        "\"right\""
    );
    assert_eq!(
        serde_json::from_str::<MouseButton>("\"left\"").unwrap(),
        MouseButton::Left
    );
}

#[test]
fn typing_pace_is_capped() {
    let slow = TypingPace {
        min_ms: 10,
        max_ms: MAX_TYPING_PAUSE_MS + 1,
    };
    assert!(matches!(
        typing_plan("ab", slow, &mut rng()),
        Err(ScreenError::InvalidInput(_))
    ));
    let at_cap = TypingPace {
        min_ms: 10,
        max_ms: MAX_TYPING_PAUSE_MS,
    };
    assert!(typing_plan("ab", at_cap, &mut rng()).is_ok());
}

#[test]
fn release_all_after_interrupted_shortcut() {
    let plan = shortcut_plan(&parse_shortcut("cmd+shift+t").unwrap(), &FakeLayout::us()).unwrap();
    let poster = RecordingPoster::new(P);
    // Interruption après l'appui de Maj, Commande et T.
    for ev in &plan[..3] {
        poster.post(ev).unwrap();
    }
    poster.release_all().unwrap();
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(
        keys(&poster.events()[3..]),
        vec![(55, false, shift), (56, false, Modifiers::default())]
    );
    assert!(poster.held().is_empty());
    // Plus rien à relâcher.
    poster.release_all().unwrap();
    assert_eq!(poster.events().len(), 5);
}

#[test]
fn release_all_after_interrupted_drag() {
    let from = Point { x: 0.0, y: 0.0 };
    let to = Point { x: 100.0, y: 50.0 };
    let plan = drag_plan(from, to);
    let poster = RecordingPoster::new(from);
    // Appui puis deux déplacements, et interruption.
    for ev in &plan[..7] {
        poster.post(ev).unwrap();
    }
    assert_eq!(poster.held().button(), Some(MouseButton::Left));
    poster.release_all().unwrap();
    let here = Point { x: 20.0, y: 10.0 };
    assert_eq!(
        poster.events().last(),
        Some(&InputEvent::MouseUp(MouseButton::Left, here, 1))
    );
    assert!(poster.held().is_empty());
}

#[test]
fn release_all_after_complete_plans_sends_nothing() {
    let poster = RecordingPoster::new(P);
    let mut all = click_plan(P, MouseButton::Right, 2);
    all.extend(drag_plan(P, Point { x: 1.0, y: 1.0 }));
    all.extend(
        shortcut_plan(
            &parse_shortcut("ctrl+alt+cmd+shift+f5").unwrap(),
            &FakeLayout::us(),
        )
        .unwrap(),
    );
    for ev in &all {
        poster.post(ev).unwrap();
    }
    poster.release_all().unwrap();
    assert_eq!(poster.events(), all);
}

#[test]
fn poster_enforces_bounds_itself() {
    let poster = RecordingPoster::new(P);
    let nan = Point {
        x: f64::NAN,
        y: 0.0,
    };
    let inf = Point {
        x: 0.0,
        y: f64::INFINITY,
    };
    for ev in [
        InputEvent::Scroll {
            at: P,
            dx: 0,
            dy: i32::MIN,
        },
        InputEvent::Scroll {
            at: P,
            dx: i32::MIN,
            dy: 0,
        },
        InputEvent::Scroll {
            at: P,
            dx: 51,
            dy: 0,
        },
        InputEvent::Scroll {
            at: nan,
            dx: 0,
            dy: 1,
        },
        InputEvent::Sleep(MAX_SLEEP_MS + 1),
        InputEvent::MouseMove(nan),
        InputEvent::MouseDown(MouseButton::Left, inf, 1),
        InputEvent::MouseUp(MouseButton::Left, P, 0),
        InputEvent::MouseDown(MouseButton::Left, P, 4),
        InputEvent::Unicode(String::new()),
        InputEvent::Unicode("é".repeat(21)),
    ] {
        assert!(
            matches!(poster.post(&ev), Err(ScreenError::InvalidInput(_))),
            "{ev:?}"
        );
    }
    assert!(poster.events().is_empty());
    assert!(validate_event(&InputEvent::Sleep(MAX_SLEEP_MS)).is_ok());
    assert!(validate_event(&InputEvent::Unicode("é".repeat(20))).is_ok());
}

#[test]
fn debug_never_shows_typed_text() {
    let ev = InputEvent::Unicode("secret".into());
    let shown = format!("{ev:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains('6'), "{shown}");
    let plan = typing_plan("motdepasse", TypingPace::default(), &mut rng()).unwrap();
    assert!(!format!("{plan:?}").contains('m'));
}

#[test]
fn human_pace_bounds() {
    let text = "J'arrive à 15 h, à tout à l'heure !".repeat(4);
    let plan = typing_plan(&text, TypingPace::HUMAN, &mut rng()).unwrap();
    let sleeps: Vec<u32> = plan
        .iter()
        .filter_map(|e| match e {
            InputEvent::Sleep(ms) => Some(*ms),
            _ => None,
        })
        .collect();
    assert!(!sleeps.is_empty());
    assert!(
        sleeps.iter().all(|ms| (70..=220).contains(ms)),
        "{sleeps:?}"
    );
}
