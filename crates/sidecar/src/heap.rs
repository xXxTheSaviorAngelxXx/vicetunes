//! A global allocator over the process heap, so the plugin can use `alloc` without a CRT heap
//! dependency of its own.

use crate::sys;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;

pub struct ProcessHeap;

// SAFETY: HeapAlloc returns memory aligned to 16 bytes on x64; larger alignments are refused.
unsafe impl GlobalAlloc for ProcessHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 16 {
            return core::ptr::null_mut();
        }
        sys::HeapAlloc(sys::GetProcessHeap(), 0, layout.size().max(1)) as *mut u8
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        sys::HeapFree(sys::GetProcessHeap(), 0, ptr as *mut c_void);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.align() > 16 {
            return core::ptr::null_mut();
        }
        sys::HeapReAlloc(
            sys::GetProcessHeap(),
            0,
            ptr as *mut c_void,
            new_size.max(1),
        ) as *mut u8
    }
}

#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: ProcessHeap = ProcessHeap;
