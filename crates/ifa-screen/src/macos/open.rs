//! Opening an https address in the default browser (`NSWorkspace.openURL`, no prompt).

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};

use crate::open::UrlOpener;
use crate::{Result, ScreenError};

pub(crate) struct MacOpener;

impl UrlOpener for MacOpener {
    fn open(&self, url: &str) -> Result<()> {
        let Some(u) = NSURL::URLWithString(&NSString::from_str(url)) else {
            return Err(ScreenError::InvalidInput("adresse illisible".into()));
        };
        // Same scheme as checked by the session, as Foundation reads it.
        if !u
            .scheme()
            .is_some_and(|s| s.to_string().eq_ignore_ascii_case("https"))
        {
            return Err(ScreenError::InvalidInput(
                "seules les adresses https sont ouvertes".into(),
            ));
        }
        if NSWorkspace::sharedWorkspace().openURL(&u) {
            Ok(())
        } else {
            Err(ScreenError::Failed(
                "l'adresse n'a pas pu être ouverte".into(),
            ))
        }
    }
}
