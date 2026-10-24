//! Windows back-ends, type-checked from macOS (`--target x86_64-pc-windows-msvc`) and built by
//! the Windows CI. No tests here: the logic they feed is tested with fakes.

pub(crate) mod listen;
pub(crate) mod paste;
pub(crate) mod secure;
