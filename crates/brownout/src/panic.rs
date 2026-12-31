//! Runs a closure and turns a panic into a message, without output.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Once;

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static MESSAGE: RefCell<Option<String>> = const { RefCell::new(None) };
}

thread_local! {
    static CASE: RefCell<String> = const { RefCell::new(String::new()) };
}

static HOOK: Once = Once::new();

/// The case of this thread, for a panic that stops the process.
pub(crate) fn set_case(case: String) {
    CASE.set(case);
}

fn text_of(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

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
            let text = text_of(information.payload());
            let message = match information.location() {
                Some(location) => format!("{text}\nat {location}"),
                None => text.to_owned(),
            };
            // A panic in `Drop` while another one unwinds stops the process, so
            // no report follows. A program that catches its own panics can
            // also get here. The message goes to the error output at once, past the
            // capture of the test harness.
            MESSAGE.with_borrow(|first| {
                if let Some(first) = first {
                    let case = CASE.with_borrow(Clone::clone);
                    let _ = writeln!(
                        std::io::stderr(),
                        "brownout: a second panic in case {case}. If the process stops here, a `Drop` implementation panicked while the first panic unwound.\nfirst: {first}\nsecond: {message}"
                    );
                }
            });
            MESSAGE.set(Some(message));
        }));
    });
}

/// Calls `run`. A panic becomes `Err` with its message and location.
pub(crate) fn catch<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    install_hook();
    let outer = QUIET.replace(true);
    MESSAGE.set(None);
    // Each case has its own flash and its own `Changes`, and the case ends
    // here: nothing sees a value that the panic left half changed.
    let result = panic::catch_unwind(AssertUnwindSafe(run));
    QUIET.set(outer);
    // Another hook can replace this one later. The payload still has the text.
    result.map_err(|payload| {
        MESSAGE
            .take()
            .unwrap_or_else(|| text_of(payload.as_ref()).to_owned())
    })
}
