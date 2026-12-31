//! A C store under brownout, in a correct and in a faulty form.

use core::ffi::c_int;

use brownout::c::{CFlash, OK};
use brownout::{Changes, Fault, Flash, Report, Runner};
use brownout_c_tests::{counter_get, counter_set, faulty_counter_get, faulty_counter_set};

type Nor = Flash<1, 4, 64>;
type Get = unsafe extern "C" fn(*const CFlash<'_>, *mut u16) -> c_int;
type Set = unsafe extern "C" fn(*const CFlash<'_>, u16) -> c_int;

fn get(flash: &mut Nor, get: Get) -> Result<u16, c_int> {
    let callbacks = flash.c_flash();
    let mut value = 0;
    // SAFETY: the C function uses the two pointers during this call only.
    match unsafe { get(&callbacks, &mut value) } {
        OK => Ok(value),
        status => Err(status),
    }
}

fn set(flash: &mut Nor, set: Set, value: u16) -> Result<(), c_int> {
    let callbacks = flash.c_flash();
    // SAFETY: the C function uses the pointer during this call only.
    match unsafe { set(&callbacks, value) } {
        OK => Ok(()),
        status => Err(status),
    }
}

fn run(read: Get, write: Set) -> Report {
    Runner::new(Nor::new(2)).second_cut().run(
        |flash, changes: &mut Changes<u16>| {
            for value in 1..=20 {
                changes.change(|state| *state = value, || set(flash, write, value))?;
            }
            Ok::<(), c_int>(())
        },
        |flash, changes| {
            changes.verify(get(flash, read)?);
            changes.change(|state| *state = 100, || set(flash, write, 100))
        },
    )
}

#[test]
fn the_c_counter_survives_each_power_cut() {
    run(counter_get, counter_set).assert_ok();
}

#[test]
fn the_c_counter_without_its_check_fails_with_a_torn_write() {
    let report = run(faulty_counter_get, faulty_counter_set);
    let case = report.failure().and_then(|failure| failure.case());
    assert_eq!(
        case.map(|case| case.cut.fault),
        Some(Fault::Torn),
        "{report}"
    );
}
