//! Monitors by `EnumDisplayMonitors` (no permission on Windows). Ids are the monitors' order,
//! main monitor flagged; bounds in physical pixels of the virtual screen.

use ::windows::core::BOOL;
use ::windows::Win32::Foundation::{LPARAM, RECT};
use ::windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};

use crate::geometry::{DisplayLayout, DisplaySource};
use crate::types::{DisplayInfo, Rect};
use crate::{Result, ScreenError};

/// `MONITORINFOF_PRIMARY`.
const MONITORINFOF_PRIMARY: u32 = 1;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WinDisplays;

unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `Vec` passed by `monitors`, alive for the whole enumeration.
    let list = unsafe { &mut *(data.0 as *mut Vec<(RECT, bool)>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: a monitor handle given by the enumeration, a sized MONITORINFO.
    if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() {
        list.push((info.rcMonitor, info.dwFlags & MONITORINFOF_PRIMARY != 0));
    }
    true.into()
}

/// Monitors in enumeration order: physical rectangle and whether it is the main one.
pub(crate) fn monitors() -> Result<Vec<(RECT, bool)>> {
    let mut list: Vec<(RECT, bool)> = Vec::new();
    // SAFETY: the callback only writes to `list`, which outlives the call.
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut list as *mut _ as isize),
        )
    };
    if !ok.as_bool() || list.is_empty() {
        return Err(ScreenError::Failed("liste des écrans indisponible".into()));
    }
    Ok(list)
}

pub(crate) fn rect(r: &RECT) -> Rect {
    Rect::new(
        f64::from(r.left),
        f64::from(r.top),
        f64::from(r.right - r.left),
        f64::from(r.bottom - r.top),
    )
}

impl DisplaySource for WinDisplays {
    fn layout(&self) -> Result<DisplayLayout> {
        let displays = monitors()?
            .iter()
            .enumerate()
            .map(|(i, (r, main))| {
                let (w, h) = (
                    (r.right - r.left).max(0) as u32,
                    (r.bottom - r.top).max(0) as u32,
                );
                DisplayInfo::from_native(i as u32 + 1, rect(r), w, h, *main)
            })
            .collect();
        Ok(DisplayLayout { displays })
    }
}
