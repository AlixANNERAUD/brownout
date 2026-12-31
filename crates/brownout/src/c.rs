//! The flash as `read`, `write` and `erase` callbacks for C code.
//!
//! The header `include/brownout.h` declares the same structure and status
//! codes. All `unsafe` code of the library is in this module.

use core::ffi::{c_int, c_void};
use core::marker::PhantomData;
use core::slice;
use std::io::Write;

use crate::flash::{Error, Flash, Nor};

/// The operation completed.
pub const OK: c_int = 0;
/// The power is off.
pub const NO_POWER: c_int = -1;
/// An offset or a length is not aligned.
pub const NOT_ALIGNED: c_int = -2;
/// The operation goes past the end of the flash.
pub const OUT_OF_BOUNDS: c_int = -3;
/// A second write to a write unit of a write-once flash.
pub const WRITTEN_TWICE: c_int = -4;
/// The erase block is worn out.
pub const WORN: c_int = -5;
/// More calls than the operation limit.
pub const RUNAWAY: c_int = -6;
/// A null pointer.
pub const INVALID: c_int = -7;

/// The `brownout_flash_t` structure that C code gets.
///
/// ```no_run
/// use brownout::Flash;
/// use brownout::c::CFlash;
///
/// unsafe extern "C" {
///     fn counter_set(flash: *const CFlash<'_>, value: u32) -> i32;
/// }
///
/// let mut flash = Flash::<1, 4, 256>::new(4);
/// let callbacks = flash.c_flash();
/// // SAFETY: the C function uses `callbacks` only during this call.
/// let status = unsafe { counter_set(&callbacks, 1) };
/// ```
///
/// A call with a null pointer gives [`INVALID`], also without power, and does
/// not count toward the operation limit.
///
/// The C code can call the callbacks while this value exists. The callbacks
/// check the offset and the length. The C code must give buffers of that
/// length, and must use one flash on one thread at a time. A C library with
/// global variables also needs [`Runner::threads`](crate::Runner::threads)
/// set to 1.
#[repr(C)]
#[derive(Debug)]
pub struct CFlash<'a> {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, usize) -> c_int,
    write: unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize) -> c_int,
    erase: unsafe extern "C" fn(*mut c_void, u32, usize) -> c_int,
    read_size: u32,
    write_size: u32,
    erase_size: u32,
    capacity: u32,
    flash: PhantomData<&'a mut Nor>,
}

impl<const R: usize, const W: usize, const E: usize> Flash<R, W, E> {
    /// The callbacks and sizes of this flash for C code.
    pub fn c_flash(&mut self) -> CFlash<'_> {
        // The sizes fit in 32 bits because the capacity does.
        CFlash {
            context: (&raw mut self.nor).cast(),
            read,
            write,
            erase,
            read_size: R as u32,
            write_size: W as u32,
            erase_size: E as u32,
            capacity: self.nor.capacity() as u32,
            flash: PhantomData,
        }
    }
}

fn status(flash: &Nor, result: Result<(), Error>) -> c_int {
    // Rust code stops with a panic. A panic cannot cross into C code, so tell
    // why the test does not end. `eprintln` output is hidden in a test.
    if flash.has_just_become_endless() {
        let _ = writeln!(
            std::io::stderr(),
            "brownout: the C code ignores flash errors and does not end"
        );
    }
    match result {
        Ok(()) => OK,
        Err(Error::NoPower) => NO_POWER,
        Err(Error::NotAligned) => NOT_ALIGNED,
        Err(Error::OutOfBounds) => OUT_OF_BOUNDS,
        Err(Error::WrittenTwice) => WRITTEN_TWICE,
        Err(Error::Worn) => WORN,
        Err(Error::Runaway) => RUNAWAY,
    }
}

/// Refuses a call that is too long. It counts as a call, and without power it
/// gives [`NO_POWER`] as each call does.
fn refuse(flash: &mut Nor) -> c_int {
    let result = flash.begin().and(Err(Error::OutOfBounds));
    status(flash, result)
}

/// # Safety
///
/// `context` is null or the pointer of a [`CFlash`] that exists, and no other
/// call uses it. `buffer` is null or has `length` bytes.
unsafe extern "C" fn read(
    context: *mut c_void,
    offset: u32,
    buffer: *mut c_void,
    length: usize,
) -> c_int {
    // SAFETY: `context` is null or points to the `Nor` that `CFlash` borrows,
    // and the caller makes one call at a time.
    let Some(flash) = (unsafe { context.cast::<Nor>().as_mut() }) else {
        return INVALID;
    };
    if buffer.is_null() && length > 0 {
        return INVALID;
    }
    if length > flash.capacity() {
        return refuse(flash);
    }
    // The C buffer can be uninitialised, so it is not a Rust slice.
    let mut bytes = vec![0; length];
    let result = flash.read(offset, &mut bytes);
    if result.is_ok() && length > 0 {
        // SAFETY: `buffer` is not null and has `length` bytes, and `bytes` is
        // a new allocation that cannot overlap it.
        unsafe { bytes.as_ptr().copy_to_nonoverlapping(buffer.cast(), length) };
    }
    status(flash, result)
}

/// # Safety
///
/// `context` is null or the pointer of a [`CFlash`] that exists, and no other
/// call uses it. `data` is null or has `length` bytes.
unsafe extern "C" fn write(
    context: *mut c_void,
    offset: u32,
    data: *const c_void,
    length: usize,
) -> c_int {
    // SAFETY: as in `read`.
    let Some(flash) = (unsafe { context.cast::<Nor>().as_mut() }) else {
        return INVALID;
    };
    if data.is_null() && length > 0 {
        return INVALID;
    }
    if length > flash.capacity() {
        return refuse(flash);
    }
    let bytes = if length == 0 {
        &[]
    } else {
        // SAFETY: `data` is not null, has `length` bytes, and the flash array
        // that the write changes is a separate allocation.
        unsafe { slice::from_raw_parts(data.cast::<u8>(), length) }
    };
    let result = flash.write(offset, bytes);
    status(flash, result)
}

/// # Safety
///
/// `context` is null or the pointer of a [`CFlash`] that exists, and no other
/// call uses it.
unsafe extern "C" fn erase(context: *mut c_void, offset: u32, length: usize) -> c_int {
    // SAFETY: as in `read`.
    let Some(flash) = (unsafe { context.cast::<Nor>().as_mut() }) else {
        return INVALID;
    };
    let end = u32::try_from(length)
        .ok()
        .and_then(|length| offset.checked_add(length));
    match end {
        Some(end) => {
            let result = flash.erase(offset, end);
            status(flash, result)
        }
        None => refuse(flash),
    }
}

#[cfg(test)]
mod tests {
    use core::ptr;

    use super::*;

    #[test]
    fn callbacks_refuse_wrong_arguments() {
        let mut flash = Flash::<1, 4, 64>::new(2);
        let callbacks = flash.c_flash();
        let context = callbacks.context;
        let mut buffer = [0_u8; 8];
        let pointer: *mut c_void = buffer.as_mut_ptr().cast();
        // SAFETY: `context` is from `callbacks`, which exists, and each
        // non-null buffer has 8 bytes. A longer length is refused before the
        // buffer is used.
        unsafe {
            assert_eq!((callbacks.read)(ptr::null_mut(), 0, pointer, 8), INVALID);
            assert_eq!((callbacks.write)(ptr::null_mut(), 0, pointer, 8), INVALID);
            assert_eq!((callbacks.erase)(ptr::null_mut(), 0, 64), INVALID);
            assert_eq!((callbacks.read)(context, 0, ptr::null_mut(), 8), INVALID);
            assert_eq!(
                (callbacks.read)(context, 0, ptr::null_mut(), usize::MAX),
                INVALID
            );
            assert_eq!(
                (callbacks.write)(context, 0, ptr::null(), usize::MAX),
                INVALID
            );
            assert_eq!((callbacks.write)(context, 0, ptr::null(), 8), INVALID);
            assert_eq!((callbacks.read)(context, 0, ptr::null_mut(), 0), OK);
            assert_eq!((callbacks.write)(context, 0, ptr::null(), 0), OK);
            assert_eq!(
                (callbacks.read)(context, 0, pointer, usize::MAX),
                OUT_OF_BOUNDS
            );
            assert_eq!(
                (callbacks.write)(context, 0, pointer, usize::MAX),
                OUT_OF_BOUNDS
            );
            assert_eq!((callbacks.erase)(context, 64, usize::MAX), OUT_OF_BOUNDS);
            assert_eq!((callbacks.erase)(context, u32::MAX, 64), OUT_OF_BOUNDS);
            assert_eq!((callbacks.erase)(context, 0, 1), NOT_ALIGNED);
            assert_eq!((callbacks.write)(context, 2, pointer, 8), NOT_ALIGNED);
            assert_eq!((callbacks.write)(context, 124, pointer, 8), OUT_OF_BOUNDS);
            assert_eq!((callbacks.write)(context, 0, pointer, 8), OK);
            assert_eq!((callbacks.erase)(context, 0, 128), OK);
        }
        assert_eq!(flash.operation_count(), 3);
        flash.inject(1, crate::Fault::Cut, 0);
        let callbacks = flash.c_flash();
        let context = callbacks.context;
        // SAFETY: as above.
        unsafe {
            assert_eq!((callbacks.erase)(context, 0, 64), NO_POWER);
            assert_eq!((callbacks.read)(context, 0, pointer, usize::MAX), NO_POWER);
            assert_eq!((callbacks.write)(context, 0, pointer, usize::MAX), NO_POWER);
            assert_eq!((callbacks.erase)(context, 0, usize::MAX), NO_POWER);
        }
    }
}
