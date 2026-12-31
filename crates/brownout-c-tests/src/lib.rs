//! The functions of the C counter, in its correct form and without its check.
//!
//! This crate is not published. It tests the C callbacks of brownout.

use core::ffi::c_int;

use brownout::c::CFlash;

unsafe extern "C" {
    /// Gives the newest value, or 0 when there is none.
    pub fn counter_get(flash: *const CFlash<'_>, value: *mut u16) -> c_int;
    /// Appends a value.
    pub fn counter_set(flash: *const CFlash<'_>, value: u16) -> c_int;
    /// [`counter_get`] without the check of a record.
    pub fn faulty_counter_get(flash: *const CFlash<'_>, value: *mut u16) -> c_int;
    /// [`counter_set`] without the check of a record.
    pub fn faulty_counter_set(flash: *const CFlash<'_>, value: u16) -> c_int;
}
