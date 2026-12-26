//! The few libxdo functions the input needs, loaded at run time: the app still opens without libxdo.
use libc::{c_char, c_int, c_uint, c_ulong};
use std::sync::OnceLock;

#[repr(C)]
pub struct xdo_t { _private: [u8; 0] }
pub type Window = c_ulong;
#[allow(non_camel_case_types)]
pub type useconds_t = c_uint;
pub const CURRENTWINDOW: Window = 0;

fn lib() -> Option<&'static libloading::Library> {
    static LIB: OnceLock<Option<libloading::Library>> = OnceLock::new();
    LIB.get_or_init(|| ["libxdo.so.4", "libxdo.so.3", "libxdo.so"].iter()
        .find_map(|name| unsafe { libloading::Library::new(name) }.ok())).as_ref()
}

macro_rules! functions {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $missing:expr;)*) => {$(
        pub unsafe fn $name($($arg: $ty),*) -> $ret {
            static F: OnceLock<Option<unsafe extern "C" fn($($ty),*) -> $ret>> = OnceLock::new();
            match F.get_or_init(|| lib().and_then(|l| l.get(stringify!($name).as_bytes()).ok().map(|f| *f))) {
                Some(f) => f($($arg),*),
                None => $missing,
            }
        }
    )*};
}

functions! {
    xdo_new(display: *const c_char) -> *mut xdo_t = std::ptr::null_mut();
    xdo_free(xdo: *mut xdo_t) -> () = ();
    xdo_move_mouse(xdo: *const xdo_t, x: c_int, y: c_int, screen: c_int) -> c_int = 1;
    xdo_move_mouse_relative(xdo: *const xdo_t, x: c_int, y: c_int) -> c_int = 1;
    xdo_mouse_down(xdo: *const xdo_t, window: Window, button: c_int) -> c_int = 1;
    xdo_mouse_up(xdo: *const xdo_t, window: Window, button: c_int) -> c_int = 1;
    xdo_click_window(xdo: *const xdo_t, window: Window, button: c_int) -> c_int = 1;
    xdo_get_input_state(xdo: *const xdo_t) -> c_uint = 0;
    xdo_enter_text_window(xdo: *const xdo_t, window: Window, text: *const c_char, delay: useconds_t) -> c_int = 1;
    xdo_send_keysequence_window(xdo: *const xdo_t, window: Window, keys: *const c_char, delay: useconds_t) -> c_int = 1;
    xdo_send_keysequence_window_down(xdo: *const xdo_t, window: Window, keys: *const c_char, delay: useconds_t) -> c_int = 1;
    xdo_send_keysequence_window_up(xdo: *const xdo_t, window: Window, keys: *const c_char, delay: useconds_t) -> c_int = 1;
}
