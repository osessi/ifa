//! Calendar read through EventKit. Google, iCloud and Exchange accounts added in macOS appear
//! here with no connector. Nothing in this file can show the permission prompt.

use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEventStore};
use objc2_foundation::NSDate;

use crate::calendar::{permission, CalEvent, CalendarAuth, CalendarReader};
use crate::Result;

#[derive(Debug, Clone, Copy, Default)]
pub struct MacCalendar;

fn ms(d: &NSDate) -> i64 {
    (d.timeIntervalSince1970() * 1000.0) as i64
}

impl CalendarReader for MacCalendar {
    fn status(&self) -> CalendarAuth {
        let s = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
        match s {
            EKAuthorizationStatus::FullAccess => CalendarAuth::Granted,
            EKAuthorizationStatus::NotDetermined => CalendarAuth::NotDetermined,
            EKAuthorizationStatus::Restricted => CalendarAuth::Restricted,
            // Write-only access cannot read events.
            _ => CalendarAuth::Denied,
        }
    }

    fn events(&self, from_ms: i64, to_ms: i64, limit: usize) -> Result<Vec<CalEvent>> {
        if self.status() != CalendarAuth::Granted {
            return Err(permission());
        }
        // shortcut: a new store per read (a few ms), fine for a recap or a question; keep one if reads get frequent.
        let store = unsafe { EKEventStore::new() };
        let from = NSDate::dateWithTimeIntervalSince1970(from_ms as f64 / 1000.0);
        let to = NSDate::dateWithTimeIntervalSince1970(to_ms as f64 / 1000.0);
        let found = unsafe {
            let predicate =
                store.predicateForEventsWithStartDate_endDate_calendars(&from, &to, None);
            store.eventsMatchingPredicate(&predicate)
        };
        let mut out: Vec<CalEvent> = found
            .iter()
            .map(|e| unsafe {
                CalEvent {
                    id: e
                        .eventIdentifier()
                        .unwrap_or_else(|| e.calendarItemIdentifier())
                        .to_string(),
                    title: e.title().to_string(),
                    start: ms(&e.startDate()),
                    end: ms(&e.endDate()),
                    all_day: e.isAllDay(),
                    location: e
                        .location()
                        .map(|l| l.to_string())
                        .filter(|l| !l.is_empty()),
                    calendar: e
                        .calendar()
                        .map(|c| c.title().to_string())
                        .unwrap_or_default(),
                }
            })
            .collect();
        out.sort_by_key(|e| e.start);
        out.truncate(limit);
        Ok(out)
    }
}
