//! Allocateur de test qui compte les allocations et libérations du fil courant : preuve que
//! les callbacks audio (micro, lecteur) n'allouent ni ne libèrent rien. Un seul allocateur
//! global par binaire de test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|n| n.set(n.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        FREES.with(|n| n.set(n.get() + 1));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Allocations faites par le fil courant depuis son démarrage.
pub(crate) fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

/// Libérations faites par le fil courant depuis son démarrage.
pub(crate) fn frees() -> usize {
    FREES.with(Cell::get)
}
