//! Each operation of the workload is cut, and each recovery is cut again.

use brownout::Runner;
use brownout_sequential_storage::{flash, queue};

#[test]
fn the_queue_survives_power_cuts() {
    let report = queue(&Runner::new(flash()).second_cut());
    report.assert_ok();
    assert_eq!(report.uncut_operations(), 0);
}
