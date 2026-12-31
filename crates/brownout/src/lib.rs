//! Power-cut tests for code that stores data in NOR flash.
//!
//! A [`Runner`] runs a workload on a simulated [`Flash`], cuts the power at
//! each write and erase, and runs a check on what the flash holds.
//!
//! The faults are in [`Fault`]. A power cut on a real part leaves one of a
//! very large number of states. brownout runs a sample of them: a run that
//! passes does not prove that the code is correct.
//!
//! # A cut stops the program
//!
//! After a cut, each flash operation returns [`Error::NoPower`]. Nothing that
//! the program does later counts, a panic included: a real device does not run
//! that code. The flash does not change. For the content of the flash this is
//! the same as a future that is dropped at the cut, so asynchronous code needs
//! no other fault model. [`block_on`] runs its futures.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(unsafe_code)]

#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
mod asynchronous;
#[cfg(feature = "c")]
#[cfg_attr(docsrs, doc(cfg(feature = "c")))]
#[allow(unsafe_code, reason = "C callbacks take raw pointers")]
pub mod c;
mod case;
mod changes;
mod executor;
mod fault;
mod flash;
mod panic;
mod report;
mod rng;
mod runner;

pub use case::{Case, ParseReplayError, Replay, Step};
pub use changes::Changes;
pub use executor::block_on;
pub use fault::{Fault, Operation};
pub use flash::{Error, Flash};
pub use report::{Failure, Phase, Report};
pub use runner::{Outcome, Runner};

/// Compiles and runs the examples of the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
