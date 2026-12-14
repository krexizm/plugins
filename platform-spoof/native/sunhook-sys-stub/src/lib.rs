//! Build-only stand-in for sunbird's `sunhook-sys`.
//!
//! `phoenix-hook` declares `Inline` hooks through this crate, but PlatformSpoof
//! only uses `Image::loaded` and `swap_words`; it never calls an inline hook.
//! The real crate's build script needs a git submodule and clang-cl on Windows,
//! so the five symbols `phoenix-hook` imports fail closed instead.

#![no_std]
#![allow(non_camel_case_types)]

use core::{
    ffi::{
        c_char,
        c_int,
        c_void,
    },
    ptr,
};

pub type shadowhook_mode_t = c_int;
pub const SHADOWHOOK_MODE_UNIQUE: shadowhook_mode_t = 1;
pub const SHADOWHOOK_ERRNO_NOT_SUPPORT: c_int = 38;

static ERRMSG: &[u8] = b"sunhook is stubbed in platform-spoof\0";

#[unsafe(no_mangle)]
pub extern "C" fn shadowhook_init(_default_mode: shadowhook_mode_t, _debuggable: bool) -> c_int {
    SHADOWHOOK_ERRNO_NOT_SUPPORT
}

#[unsafe(no_mangle)]
pub extern "C" fn shadowhook_get_errno() -> c_int {
    SHADOWHOOK_ERRNO_NOT_SUPPORT
}

#[unsafe(no_mangle)]
pub extern "C" fn shadowhook_to_errmsg(_error_number: c_int) -> *const c_char {
    ERRMSG.as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn shadowhook_hook_func_addr(
    _func_addr: *mut c_void,
    _new_addr: *mut c_void,
    _orig_addr: *mut *mut c_void,
) -> *mut c_void {
    ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn shadowhook_unhook(_stub: *mut c_void) -> c_int {
    -1
}
