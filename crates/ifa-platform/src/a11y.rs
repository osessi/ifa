//! Accessibility display preferences (reduce motion, increase contrast, reduce transparency).
//! Reading them never needs a permission.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Mirror of `A11yPrefs` in `apps/desktop/src/theme/theme.ts`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A11yPrefs {
    pub reduce_motion: bool,
    pub increase_contrast: bool,
    pub reduce_transparency: bool,
    /// The macOS accent colour in sRGB (Graphite is grey); `None` when it cannot be read.
    pub accent: Option<[u8; 3]>,
}

/// Keeps a `watch` alive; dropping it stops the notifications.
pub struct WatchGuard(#[allow(dead_code)] Box<dyn Send>);

impl WatchGuard {
    pub fn new(inner: impl Send + 'static) -> Self {
        Self(Box::new(inner))
    }
}

pub trait A11yPrefsSource: Send + Sync {
    fn read(&self) -> A11yPrefs;
    /// Calls `on_change` with the new preferences each time the owner changes one.
    fn watch(&self, on_change: Box<dyn Fn(A11yPrefs) + Send + Sync>) -> WatchGuard;
}

type Watchers = Mutex<Vec<(u64, Arc<dyn Fn(A11yPrefs) + Send + Sync>)>>;

/// Test source: `set` changes the preferences and notifies the live watchers.
#[derive(Default)]
pub struct FakeA11y {
    prefs: Mutex<A11yPrefs>,
    watchers: Arc<Watchers>,
    next_id: Mutex<u64>,
}

struct FakeWatch {
    id: u64,
    watchers: Arc<Watchers>,
}

impl Drop for FakeWatch {
    fn drop(&mut self) {
        self.watchers
            .lock()
            .unwrap()
            .retain(|(id, _)| *id != self.id);
    }
}

impl FakeA11y {
    pub fn set(&self, p: A11yPrefs) {
        *self.prefs.lock().unwrap() = p;
        let watchers: Vec<_> = self
            .watchers
            .lock()
            .unwrap()
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for f in watchers {
            f(p);
        }
    }
}

impl A11yPrefsSource for FakeA11y {
    fn read(&self) -> A11yPrefs {
        *self.prefs.lock().unwrap()
    }
    fn watch(&self, on_change: Box<dyn Fn(A11yPrefs) + Send + Sync>) -> WatchGuard {
        let mut next = self.next_id.lock().unwrap();
        *next += 1;
        self.watchers
            .lock()
            .unwrap()
            .push((*next, Arc::from(on_change)));
        WatchGuard::new(FakeWatch {
            id: *next,
            watchers: self.watchers.clone(),
        })
    }
}
