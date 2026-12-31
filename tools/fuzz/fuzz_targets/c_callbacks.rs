//! The C callbacks of `Flash::c_flash`, used as C code uses them: through the
//! structure of `include/brownout.h`.
//!
//! Each pointer obeys the contract: the context is null or from the structure,
//! and a buffer is null or has the length of the call.

#![no_main]

use core::ffi::{c_int, c_void};
use core::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use arbitrary::Arbitrary;
use brownout::c::CFlash;
use brownout::{Error, Flash};
use brownout_fuzz::{Control, Model, Place, pattern, with_geometry};
use libfuzzer_sys::fuzz_target;

/// The most calls in one input.
const CALLS: usize = 128;

// The status codes of `include/brownout.h`.
const OK: c_int = 0;
const NO_POWER: c_int = -1;
const NOT_ALIGNED: c_int = -2;
const OUT_OF_BOUNDS: c_int = -3;
const WRITTEN_TWICE: c_int = -4;
const WORN: c_int = -5;
const RUNAWAY: c_int = -6;
const INVALID: c_int = -7;

/// `brownout_flash_t` of `include/brownout.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Brownout {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, usize) -> c_int,
    write: unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize) -> c_int,
    erase: unsafe extern "C" fn(*mut c_void, u32, usize) -> c_int,
    read_size: u32,
    write_size: u32,
    erase_size: u32,
    capacity: u32,
}

/// A length that C code can give.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Length {
    Small(Place),
    /// Down from the largest `size_t`.
    Largest(u8),
    /// Around the largest 32-bit value.
    Wide(i8),
}

impl Length {
    fn value(self, unit: usize, capacity: usize) -> usize {
        match self {
            Length::Small(place) => place.length(unit, capacity),
            Length::Largest(less) => usize::MAX - usize::from(less),
            Length::Wide(more) => (u32::MAX as usize).wrapping_add_signed(isize::from(more)),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Call {
    Read {
        offset: Place,
        length: Length,
        null_context: bool,
        null_buffer: bool,
        shift: u8,
    },
    Write {
        offset: Place,
        length: Length,
        data: Vec<u8>,
        null_context: bool,
        null_data: bool,
        shift: u8,
    },
    Erase {
        offset: Place,
        length: Length,
        null_context: bool,
    },
    Control(Control),
}

#[derive(Arbitrary, Debug)]
struct Input {
    geometry: u8,
    blocks: u8,
    write_once: bool,
    seed: u64,
    calls: Vec<Call>,
}

fn result_of(status: c_int) -> Result<(), Error> {
    match status {
        OK => Ok(()),
        NO_POWER => Err(Error::NoPower),
        NOT_ALIGNED => Err(Error::NotAligned),
        OUT_OF_BOUNDS => Err(Error::OutOfBounds),
        WRITTEN_TWICE => Err(Error::WrittenTwice),
        WORN => Err(Error::Worn),
        RUNAWAY => Err(Error::Runaway),
        _ => panic!("unknown status {status}"),
    }
}

/// Checks a call that does not go to the flash: a null context, a length that
/// no flash has or a null buffer. Returns false for a call that goes to the
/// flash.
fn refused(
    model: &mut Model,
    status: c_int,
    null_context: bool,
    null_buffer: bool,
    too_long: bool,
) -> bool {
    if null_context {
        assert_eq!(status, INVALID, "null context");
    } else if too_long && !(null_buffer && status == INVALID) {
        assert_eq!(result_of(status), Err(model.refuse()), "too long");
    } else if null_buffer {
        assert_eq!(status, INVALID, "null buffer");
    } else {
        return false;
    }
    true
}

/// The structure that C code gets.
fn structure(callbacks: &CFlash<'_>) -> Brownout {
    assert_eq!(size_of::<CFlash<'_>>(), size_of::<Brownout>());
    assert_eq!(align_of::<CFlash<'_>>(), align_of::<Brownout>());
    // SAFETY: `CFlash` is `repr(C)` and has the layout of the header.
    unsafe { ptr::from_ref(callbacks).cast::<Brownout>().read() }
}

/// The flash writes a message the first time that C code goes past twice the
/// limit. One time for each process is enough.
fn may_be_endless() -> bool {
    static SEEN: AtomicBool = AtomicBool::new(false);
    !SEEN.swap(true, Ordering::Relaxed)
}

fn run<const R: usize, const W: usize, const E: usize>(input: &Input) {
    let blocks = usize::from(input.blocks % 6);
    let mut flash = Flash::<R, W, E>::new(blocks);
    let mut model = Model::new(R, W, E, blocks, input.write_once);
    if input.write_once {
        flash = flash.write_once();
    }
    flash.set_seed(input.seed);
    let capacity = model.capacity();
    // A buffer can be at any address, so it starts at `shift` in its
    // allocation. It ends where the allocation ends.
    let allocation = |shift: u8, bytes: &[u8]| {
        [&vec![0; usize::from(shift % 8)], bytes]
            .concat()
            .into_boxed_slice()
    };

    for call in input.calls.iter().take(CALLS) {
        if !matches!(call, Call::Control(_)) && model.next_call_is_endless() && !may_be_endless() {
            continue;
        }
        match *call {
            Call::Control(control) => control.apply(&mut flash, &mut model),
            Call::Read {
                offset,
                length,
                null_context,
                null_buffer,
                shift,
            } => {
                let offset = offset.offset(R, capacity);
                let length = length.value(R, capacity);
                // No buffer can have a very large length.
                let null_buffer = null_buffer || length > 1 << 20;
                let before = vec![0xA5; if null_buffer { 0 } else { length }];
                let mut buffer = allocation(shift, &before);
                let start = usize::from(shift % 8);
                let callbacks = flash.c_flash();
                let c = structure(&callbacks);
                let context = if null_context {
                    ptr::null_mut()
                } else {
                    c.context
                };
                let pointer: *mut c_void = if null_buffer {
                    ptr::null_mut()
                } else {
                    buffer[start..].as_mut_ptr().cast()
                };
                // SAFETY: the context is null or from the structure, and the
                // buffer is null or has `length` bytes.
                let status = unsafe { (c.read)(context, offset, pointer, length) };
                let found = &buffer[start..];
                let null_buffer = null_buffer && length > 0;
                if refused(
                    &mut model,
                    status,
                    null_context,
                    null_buffer,
                    length > capacity,
                ) {
                    assert_eq!(found, before, "a refused read changed the buffer");
                } else {
                    model.read(offset, &before, found, result_of(status));
                }
            }
            Call::Write {
                offset,
                length,
                ref data,
                null_context,
                null_data,
                shift,
            } => {
                let offset = offset.offset(W, capacity);
                let length = length.value(W, capacity);
                let null_data = null_data || length > 1 << 20;
                let bytes = pattern(data, if null_data { 0 } else { length });
                let buffer = allocation(shift, &bytes);
                let callbacks = flash.c_flash();
                let c = structure(&callbacks);
                let context = if null_context {
                    ptr::null_mut()
                } else {
                    c.context
                };
                let pointer: *const c_void = if null_data {
                    ptr::null()
                } else {
                    buffer[usize::from(shift % 8)..].as_ptr().cast()
                };
                // SAFETY: the context is null or from the structure, and the
                // data is null or has `length` bytes.
                let status = unsafe { (c.write)(context, offset, pointer, length) };
                let null_data = null_data && length > 0;
                if !refused(
                    &mut model,
                    status,
                    null_context,
                    null_data,
                    length > capacity,
                ) {
                    model.write(offset, &bytes, result_of(status), flash.bytes());
                }
            }
            Call::Erase {
                offset,
                length,
                null_context,
            } => {
                let offset = offset.offset(E, capacity);
                let length = length.value(E, capacity);
                let callbacks = flash.c_flash();
                let c = structure(&callbacks);
                let context = if null_context {
                    ptr::null_mut()
                } else {
                    c.context
                };
                // SAFETY: the context is null or from the structure.
                let status = unsafe { (c.erase)(context, offset, length) };
                let end = u32::try_from(u128::from(offset) + length as u128);
                if !refused(&mut model, status, null_context, false, end.is_err())
                    && let Ok(end) = end
                {
                    model.erase(offset, end, result_of(status), flash.bytes());
                }
            }
        }
        model.compare(&flash);
    }

    let callbacks = flash.c_flash();
    let c = structure(&callbacks);
    assert_eq!(
        [c.read_size, c.write_size, c.erase_size, c.capacity],
        [R, W, E, capacity].map(|size| size as u32)
    );
}

fuzz_target!(|input: Input| {
    with_geometry!(input.geometry, run(&input));
});
