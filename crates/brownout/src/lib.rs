//! Power-cut tests for code that stores data in NOR flash.

#![forbid(unsafe_code)]

mod fault;
mod flash;
mod rng;

pub use fault::{Fault, Operation};
pub use flash::{Error, Flash};
