//! Runs a closure and turns a panic into a message, without output.

use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe};
use std::sync::Once;

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
}

static HOOK: Once = Once::new();

/// Keeps the message of a panic in a quiet thread. Other panics go to the hook
/// that was there before.
fn install_hook() {
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |information| {
            if !QUIET.get() {
                previous(information);
                return;
            }
            let payload = information.payload();
            let text = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("a panic without a message");
            let message = match information.location() {
                Some(location) => format!("{text}\nat {location}"),
                None => text.to_owned(),
            };
            MESSAGE.set(Some(message));
        }));
    });
}

/// Calls `run`. A panic becomes `Err` with its message and location.
pub(crate) fn catch<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    install_hook();
    let outer = QUIET.replace(true);
    // Each case has its own flash and its own `Changes`, and the case ends
    // here: nothing sees a value that the panic left half changed.
    let result = panic::catch_unwind(AssertUnwindSafe(run));
    QUIET.set(outer);
    result.map_err(|_| MESSAGE.take().unwrap_or_else(|| "a panic".to_owned()))
}
