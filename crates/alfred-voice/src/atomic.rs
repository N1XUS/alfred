//! The three libatomic functions the ARMv7 libvosk.so imports (64-bit builds link libatomic but
//! use nothing from it). ARMv7 has native 64-bit atomics, so these are single instructions.
//! The hub's users have no root, so `apt install libatomic1` is not an option.
#![allow(clippy::missing_safety_doc)]

#[cfg(target_arch = "arm")]
mod arm {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

    // SAFETY (all): the caller is compiled C++ passing a valid, 8-byte aligned pointer, as the
    // libatomic ABI requires. SeqCst satisfies every requested ordering.
    #[no_mangle]
    pub unsafe extern "C" fn __atomic_load_8(p: *const AtomicU64, _order: i32) -> u64 {
        unsafe { (*p).load(SeqCst) }
    }

    #[no_mangle]
    pub unsafe extern "C" fn __atomic_store_8(p: *const AtomicU64, v: u64, _order: i32) {
        unsafe { (*p).store(v, SeqCst) }
    }

    #[no_mangle]
    pub unsafe extern "C" fn __atomic_fetch_or_8(p: *const AtomicU64, v: u64, _order: i32) -> u64 {
        unsafe { (*p).fetch_or(v, SeqCst) }
    }
}
