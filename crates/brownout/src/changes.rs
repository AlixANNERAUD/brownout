//! What the store must hold after a power cut.

use core::fmt::Debug;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The state that the store must hold, kept beside the flash.
///
/// `S` is a model of the content of the store: an `Option<u32>` for one value,
/// a `BTreeMap` for a key and value store, a `Vec` for a log. The first state
/// is `S::default()`.
///
/// The workload records each change with [`change`](Self::change). The check
/// reads the store and gives the result to [`verify`](Self::verify).
#[derive(Debug)]
pub struct Changes<S> {
    done: S,
    interrupted: Option<S>,
    powered: Arc<AtomicBool>,
    verified: bool,
    /// The check read the model with `verify`, `done` or `interrupted`.
    looked: AtomicBool,
    /// A change was recorded.
    recorded: bool,
}

impl<S: Clone + PartialEq + Debug> Changes<S> {
    pub(crate) fn new(powered: Arc<AtomicBool>) -> Self
    where
        S: Default,
    {
        Changes {
            done: S::default(),
            interrupted: None,
            powered,
            verified: false,
            looked: AtomicBool::new(false),
            recorded: false,
        }
    }

    /// Starts a new part of a case: [`was_verified`](Self::was_verified) is
    /// false again.
    pub(crate) fn begin_part(&mut self) {
        self.verified = false;
        *self.looked.get_mut() = false;
    }

    /// Reports whether changes were recorded and this part did not look at
    /// them.
    pub(crate) fn not_compared(&self) -> bool {
        self.recorded && !self.looked.load(Ordering::Relaxed)
    }

    pub(crate) fn was_verified(&self) -> bool {
        self.verified
    }

    fn has_power(&self) -> bool {
        self.powered.load(Ordering::Relaxed)
    }

    /// Records one change: `update` changes the model and `operation` changes
    /// the store. The change is complete when `operation` returns `Ok` and the
    /// power is still on. It is interrupted when not.
    ///
    /// A change that fails with the power on, on a worn block for example, is
    /// also interrupted: the check accepts the store with or without it. Stop
    /// the workload there.
    ///
    /// Several calls to the store that become durable together are one change.
    ///
    /// # Errors
    ///
    /// The result of `operation`.
    ///
    /// # Panics
    ///
    /// If an earlier change failed or was interrupted and
    /// [`verify`](Self::verify) did not run since: the store can hold that
    /// change or not. A check must call `verify` before its first change.
    pub fn change<T, E>(
        &mut self,
        update: impl FnOnce(&mut S),
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        // After a cut the program does not run on a real device.
        if !self.has_power() {
            return operation();
        }
        assert!(
            self.interrupted.is_none(),
            "an earlier change failed or was interrupted: call `verify` before the next change"
        );
        let mut next = self.done.clone();
        update(&mut next);
        self.interrupted = Some(next);
        self.recorded = true;
        let result = operation();
        if self.has_power() && result.is_ok() {
            if let Some(next) = self.interrupted.take() {
                self.done = next;
            }
        }
        result
    }

    /// Sets the state without a change, for a flash that already has content.
    pub fn assume(&mut self, state: S) {
        if self.has_power() {
            self.done = state;
            self.interrupted = None;
        }
    }

    /// Checks what the store holds: each completed change is there, and the
    /// interrupted change is there as a whole or not at all.
    ///
    /// The state that the store gave becomes the state for the rest of the
    /// case. A change that was seen must not go away later, and a change that
    /// was not seen must not come back.
    ///
    /// # Panics
    ///
    /// If `found` is not one of the two states. The runner reports the panic.
    #[track_caller]
    pub fn verify(&mut self, found: S) {
        if !self.has_power() {
            return;
        }
        self.verified = true;
        *self.looked.get_mut() = true;
        if found == self.done {
            self.interrupted = None;
        } else if self.interrupted.as_ref() == Some(&found) {
            self.done = found;
            self.interrupted = None;
        } else if let Some(interrupted) = &self.interrupted {
            panic!(
                "the store does not hold what it must\n  found:    {found:?}\n  expected: {:?}\n  or:       {interrupted:?} (with the interrupted change)",
                self.done
            );
        } else {
            panic!(
                "the store does not hold what it must\n  found:    {found:?}\n  expected: {:?}",
                self.done
            );
        }
    }

    /// The state with all completed changes.
    #[must_use]
    pub fn done(&self) -> &S {
        self.looked.store(true, Ordering::Relaxed);
        &self.done
    }

    /// The state with the interrupted change, if a change was interrupted and
    /// [`verify`](Self::verify) did not decide yet.
    #[must_use]
    pub fn interrupted(&self) -> Option<&S> {
        self.looked.store(true, Ordering::Relaxed);
        self.interrupted.as_ref()
    }
}
