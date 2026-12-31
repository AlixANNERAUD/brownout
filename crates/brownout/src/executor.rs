//! The smallest executor that runs a flash operation.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

/// Runs a future to its end on the current thread.
///
/// The simulated flash never waits, so this function only polls. Use it for a
/// future that waits for the flash only. A future that waits for a timer or an
/// interrupt needs its own executor.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::yield_now();
    }
}
