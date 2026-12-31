//! What the runner reports when a recovery is not the same each time.

use std::sync::atomic::{AtomicU32, Ordering};

use brownout::{Changes, Error, Fault, Flash, Phase, Runner};
use embedded_storage::nor_flash::NorFlash;

type Nor = Flash<1, 4, 64>;

#[test]
fn a_recovery_with_fewer_operations_than_before_is_reported() {
    let calls = AtomicU32::new(0);
    let report = Runner::new(Nor::new(1))
        .faults(&[Fault::Cut])
        .second_cut()
        .threads(1)
        .run(
            |flash, _: &mut Changes<()>| flash.write(0, &[0; 4]),
            |flash, _| {
                // The check writes in the run without a fault and in the first
                // cut case, two times each. It does not write after that.
                if calls.fetch_add(1, Ordering::Relaxed) < 4 {
                    flash.write(4, &[0; 4])?;
                }
                Ok::<(), Error>(())
            },
        );
    let failure = report.failure().expect("no report of the recovery");
    assert_eq!(failure.phase(), Phase::Setup, "{report}");
    assert!(failure.message().contains("fewer operations"), "{report}");
}
