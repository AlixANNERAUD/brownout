//! The status that the C callbacks return, as C code sees the structure.

#![cfg(feature = "c")]

use core::ffi::{c_int, c_void};

use brownout::c::{NO_POWER, NOT_ALIGNED, OK, OUT_OF_BOUNDS};
use brownout::{Fault, Flash};

/// The start of `brownout_flash_t` in `include/brownout.h`.
#[repr(C)]
struct Callbacks {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, usize) -> c_int,
    write: unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize) -> c_int,
}

#[test]
fn the_read_callback_returns_the_error_of_the_flash() {
    let mut flash = Flash::<4, 4, 64>::new(1);
    flash.inject(1, Fault::Cut, 0);
    let c_flash = flash.c_flash();
    // SAFETY: the structure has the layout of the header, which starts with
    // these fields, and `c_flash` exists for as long as the reference.
    let callbacks = unsafe { &*(&raw const c_flash).cast::<Callbacks>() };
    let mut buffer = [7_u8; 4];
    let pointer: *mut c_void = buffer.as_mut_ptr().cast();
    // SAFETY: the context is from the same structure, and the buffer has the 4
    // bytes of each call.
    unsafe {
        assert_eq!((callbacks.read)(callbacks.context, 0, pointer, 4), OK);
        assert_eq!(
            (callbacks.read)(callbacks.context, 2, pointer, 4),
            NOT_ALIGNED
        );
        assert_eq!(
            (callbacks.read)(callbacks.context, 64, pointer, 4),
            OUT_OF_BOUNDS
        );
        assert_eq!(
            (callbacks.write)(callbacks.context, 0, pointer, 4),
            NO_POWER
        );
        assert_eq!((callbacks.read)(callbacks.context, 0, pointer, 4), NO_POWER);
    }
}
