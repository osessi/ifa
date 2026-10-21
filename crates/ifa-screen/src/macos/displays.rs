//! Liste des écrans actifs par Core Graphics. Aucune de ces fonctions ne
//! demande d'autorisation ni n'affiche d'invite.

use std::ptr;

use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode,
    CGDisplayPixelsHigh, CGDisplayPixelsWide, CGError, CGGetActiveDisplayList, CGMainDisplayID,
};

use crate::geometry::{DisplayLayout, DisplaySource};
use crate::types::{DisplayInfo, Rect};
use crate::{Result, ScreenError};

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacDisplays;

fn check(err: CGError) -> Result<()> {
    if err == CGError::Success {
        Ok(())
    } else {
        Err(ScreenError::Failed(format!(
            "liste des écrans indisponible (erreur {})",
            err.0
        )))
    }
}

fn active_ids() -> Result<Vec<CGDirectDisplayID>> {
    let mut count = 0u32;
    // SAFETY : pointeur nul accepté quand max_displays vaut 0 ; `count` valide.
    check(unsafe { CGGetActiveDisplayList(0, ptr::null_mut(), &mut count) })?;
    let mut ids: Vec<CGDirectDisplayID> = vec![0; count as usize];
    // SAFETY : `ids` a la place de `count` identifiants.
    check(unsafe { CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut count) })?;
    ids.truncate(count as usize);
    Ok(ids)
}

fn display_info(id: CGDirectDisplayID, main: CGDirectDisplayID) -> DisplayInfo {
    let b = CGDisplayBounds(id);
    let bounds = Rect::new(b.origin.x, b.origin.y, b.size.width, b.size.height);
    // Pixels natifs du mode courant ; CGDisplayPixelsWide donne des points en
    // mode Retina mis à l'échelle, d'où le repli seulement sans mode.
    let (pixel_w, pixel_h) = match CGDisplayCopyDisplayMode(id) {
        Some(mode) => (
            CGDisplayMode::pixel_width(Some(&mode)),
            CGDisplayMode::pixel_height(Some(&mode)),
        ),
        None => (CGDisplayPixelsWide(id), CGDisplayPixelsHigh(id)),
    };
    let to_u32 = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
    DisplayInfo::from_native(id, bounds, to_u32(pixel_w), to_u32(pixel_h), id == main)
}

impl DisplaySource for MacDisplays {
    fn layout(&self) -> Result<DisplayLayout> {
        let main = CGMainDisplayID();
        let displays = active_ids()?
            .into_iter()
            .map(|id| display_info(id, main))
            .collect();
        Ok(DisplayLayout { displays })
    }
}
