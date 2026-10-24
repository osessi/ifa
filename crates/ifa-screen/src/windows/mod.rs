//! Windows back-ends: notification toasts (calls), and for the zone capture the displays, the
//! top-level windows (for the privacy verdict), a desktop `BitBlt` capture and the image
//! clipboard. Built only by the crate's `default_*()` functions; compiled by CI, verified by the
//! owner. On Windows, global points are the virtual screen's physical pixels (Tauri runs
//! per-monitor DPI aware), scale 1.

pub(crate) mod capture_gdi;
pub(crate) mod clipboard;
pub(crate) mod displays;
pub(crate) mod toasts;
pub(crate) mod window_list;
