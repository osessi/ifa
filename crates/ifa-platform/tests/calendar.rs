use ifa_platform::{
    read_events, CalEvent, CalendarAuth, CalendarReader, FakeCalendar, PlatformError,
    UnsupportedCalendar, CALENDAR_MAX_RANGE_MS,
};

const H: i64 = 3_600_000;

fn ev(id: &str, start: i64) -> CalEvent {
    CalEvent {
        id: id.into(),
        title: format!("Event {id}"),
        start,
        end: start + H,
        all_day: false,
        location: None,
        calendar: "Travail".into(),
    }
}

#[test]
fn events_refused_without_permission() {
    for status in [
        CalendarAuth::NotDetermined,
        CalendarAuth::Denied,
        CalendarAuth::Restricted,
        CalendarAuth::Unsupported,
    ] {
        let cal = FakeCalendar::new(status, vec![ev("a", H)]);
        assert_eq!(
            read_events(&cal, 0, 2 * H, 10),
            Err(PlatformError::InvalidInput("permission".into())),
            "{status:?}"
        );
        assert_eq!(cal.api_calls(), 0, "{status:?}");
    }
    assert_eq!(UnsupportedCalendar.status(), CalendarAuth::Unsupported);
    assert!(UnsupportedCalendar.events(0, H, 1).is_err());
}

#[test]
fn range_over_8_days_rejected() {
    let cal = FakeCalendar::new(CalendarAuth::Granted, vec![]);
    let range = Err(PlatformError::InvalidInput("range".into()));
    assert_eq!(read_events(&cal, 0, CALENDAR_MAX_RANGE_MS + 1, 10), range);
    assert_eq!(read_events(&cal, 10, 5, 10), range);
    assert_eq!(read_events(&cal, -1, 5, 10), range);
    assert!(read_events(&cal, 0, 5, 0).is_err());
    assert!(read_events(&cal, 0, 5, 201).is_err());
    assert_eq!(cal.api_calls(), 0);
    assert_eq!(read_events(&cal, 0, CALENDAR_MAX_RANGE_MS, 10), Ok(vec![]));
}

#[test]
fn events_sorted_capped_and_cut() {
    let mut long = ev("long", 3 * H);
    long.title = format!("{}\n{}", "t".repeat(150), "u".repeat(150));
    long.location = Some("l".repeat(500));
    long.calendar = "c".repeat(500);
    let mut bad = ev("bad", 4 * H);
    bad.end = bad.start - 1;
    let cal = FakeCalendar::new(
        CalendarAuth::Granted,
        vec![long, ev("b", 2 * H), ev("a", H), bad],
    );
    let got = read_events(&cal, 0, 10 * H, 2).unwrap();
    assert_eq!(
        got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let all = read_events(&cal, 0, 10 * H, 10).unwrap();
    assert_eq!(all.len(), 3, "an event ending before it starts is dropped");
    let long = &all[2];
    assert_eq!(long.title.chars().count(), 200);
    assert!(!long.title.contains('\n'));
    assert_eq!(long.location.as_ref().unwrap().chars().count(), 200);
    assert_eq!(long.calendar.chars().count(), 80);
}

#[test]
fn event_serializes_to_protocol_shape() {
    let v = serde_json::to_value(ev("a", H)).unwrap();
    assert_eq!(
        v,
        serde_json::json!({ "id": "a", "title": "Event a", "start": H, "end": 2 * H,
            "allDay": false, "location": null, "calendar": "Travail" })
    );
    assert_eq!(
        serde_json::to_value(CalendarAuth::NotDetermined).unwrap(),
        "not_determined"
    );
}
