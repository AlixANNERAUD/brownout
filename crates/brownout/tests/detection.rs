//! Each fault model must find a store that has exactly its weakness, and a
//! correct store must pass.

mod common;

use brownout::{Changes, Error, Fault, Phase, Report, Runner};
use common::{Nor, Store, VALUES, Weakness, check_value, set_values};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

fn run(weakness: Weakness, runner: Runner<1, 4, 64>) -> Report {
    runner.run(
        |flash, changes| {
            // A worn block makes the workload stop. It is not a failure.
            let _ = set_values(flash, changes, weakness);
        },
        |flash, changes| {
            if flash.fault() == Some(Fault::Worn) {
                // A worn block stays worn: the check can only read.
                let store = Store::open(flash, weakness)?;
                changes.verify(store.get());
                Ok(())
            } else {
                check_value(flash, changes, weakness)
            }
        },
    )
}

fn runner(faults: &[Fault]) -> Runner<1, 4, 64> {
    Runner::new(Nor::new(2)).faults(faults)
}

#[track_caller]
fn passes(report: Report) {
    assert!(report.is_ok(), "{report}");
}

/// Expects a failed case with this fault.
#[track_caller]
fn fails(report: &Report, fault: Fault) {
    let failure = report.failure().expect("the weakness was not found");
    let case = failure.case().expect("it fails without a fault");
    assert_eq!(case.cut.fault, fault, "{report}");
}

const POWER_CUTS: [Fault; 3] = [Fault::Cut, Fault::Torn, Fault::Bits];

#[test]
fn a_correct_store_passes_each_power_cut() {
    let report = run(Weakness::None, runner(&POWER_CUTS).variants(16));
    assert!(!report.is_sampled());
    assert_eq!(report.uncut_operations(), 0);
    assert_eq!(report.operations(), VALUES as usize + 2);
    passes(report);
}

#[test]
fn a_correct_store_passes_a_second_cut() {
    let report = run(Weakness::None, runner(&POWER_CUTS).second_cut());
    assert!(report.cases() > 500, "{report}");
    passes(report);
}

#[test]
fn a_correct_store_passes_a_worn_block() {
    passes(run(Weakness::None, runner(&[Fault::Worn])));
}

#[test]
fn a_store_without_a_check_fails_with_a_torn_write() {
    passes(run(Weakness::NoCheck, runner(&[Fault::Cut])));
    fails(
        &run(Weakness::NoCheck, runner(&[Fault::Cut, Fault::Torn])),
        Fault::Torn,
    );
}

#[test]
fn a_marker_in_the_same_write_fails_with_partial_bits_only() {
    // A prefix of the write holds the marker only when the value is complete.
    passes(run(
        Weakness::TrailingMarker,
        runner(&[Fault::Cut, Fault::Torn]).variants(64),
    ));
    fails(
        &run(Weakness::TrailingMarker, runner(&POWER_CUTS)),
        Fault::Bits,
    );
}

#[test]
fn a_blank_check_of_one_word_fails_with_a_torn_erase() {
    passes(run(Weakness::BlankCheckOfOneWord, runner(&[Fault::Cut])));
    let report = run(
        Weakness::BlankCheckOfOneWord,
        runner(&[Fault::Cut, Fault::Torn]),
    );
    fails(&report, Fault::Torn);
    let operation = report.failure().and_then(|failure| failure.operation());
    assert!(
        matches!(operation, Some(brownout::Operation::Erase { .. })),
        "{report}"
    );
}

#[test]
fn an_ignored_erase_error_fails_with_a_worn_block() {
    passes(run(Weakness::IgnoresEraseError, runner(&POWER_CUTS)));
    fails(
        &run(Weakness::IgnoresEraseError, runner(&[Fault::Worn])),
        Fault::Worn,
    );
}

#[test]
fn a_repair_in_place_fails_with_a_second_cut_only() {
    passes(run(Weakness::RepairsInPlace, runner(&POWER_CUTS)));
    let report = run(Weakness::RepairsInPlace, runner(&POWER_CUTS).second_cut());
    let failure = report.failure().expect("the weakness was not found");
    assert!(
        failure.case().is_some_and(|case| case.then.is_some()),
        "{report}"
    );
    assert!(failure.recovery_operation().is_some(), "{report}");
}

#[test]
fn a_record_that_is_read_once_fails_with_unstable_bits() {
    fails(
        &run(Weakness::None, runner(&[Fault::Unstable])),
        Fault::Unstable,
    );
}

#[test]
fn a_fresh_copy_at_each_start_survives_unstable_bits() {
    let faults = [Fault::Cut, Fault::Torn, Fault::Bits, Fault::Unstable];
    passes(run(Weakness::Scrubs, runner(&faults)));
}

/// With a changed bit a completed change can be lost. A store must still not
/// give a value that nobody wrote.
fn run_bit_flips(weakness: Weakness, faults: &[Fault]) -> Report {
    runner(faults).variants(16).run(
        |flash, changes| set_values(flash, changes, weakness),
        |flash, changes: &mut Changes<Option<u16>>| {
            let flipped = flash.fault() == Some(Fault::BitFlip);
            let value = Store::open(flash, weakness)?.get();
            if flipped {
                assert!(value.is_none_or(|value| value <= VALUES), "read {value:?}");
            } else {
                changes.verify(value);
            }
            Ok::<(), Error>(())
        },
    )
}

#[test]
fn a_store_without_a_check_fails_with_a_changed_bit() {
    passes(run_bit_flips(Weakness::NoCheck, &[Fault::Cut]));
    passes(run_bit_flips(Weakness::None, &[Fault::BitFlip]));
    fails(
        &run_bit_flips(Weakness::NoCheck, &[Fault::BitFlip]),
        Fault::BitFlip,
    );
}

/// Erases the only copy, then writes it again.
#[test]
fn an_update_in_place_fails_with_a_cut() {
    fn get(flash: &mut Nor) -> Result<Option<u32>, Error> {
        let mut word = [0; 4];
        flash.read(0, &mut word)?;
        Ok((word != [0xFF; 4]).then(|| u32::from_le_bytes(word)))
    }
    let report = runner(&[Fault::Cut]).run(
        |flash, changes| {
            for value in 1..=3_u32 {
                changes.change(
                    |state| *state = Some(value),
                    || {
                        flash.erase(0, 64)?;
                        flash.write(0, &value.to_le_bytes())
                    },
                )?;
            }
            Ok::<(), Error>(())
        },
        |flash, changes| {
            changes.verify(get(flash)?);
            Ok::<(), Error>(())
        },
    );
    fails(&report, Fault::Cut);
    // The first value has no copy to lose. The loss is at the second update.
    let case = report.failure().and_then(|failure| failure.case());
    assert_eq!(case.map(|case| case.cut.operation), Some(4), "{report}");
}

/// The recovery moves a value from a journal and forgets to store it.
#[test]
fn a_recovery_that_works_once_fails_at_the_second_start() {
    let report = runner(&[Fault::Cut]).run(
        |flash, changes| {
            // The journal is block 1.
            changes.change(|state| *state = true, || flash.write(64, &[0; 4]))?;
            flash.write(68, &[0; 4])
        },
        |flash, changes| {
            let mut main = [0; 4];
            let mut journal = [0; 4];
            flash.read(0, &mut main)?;
            flash.read(64, &mut journal)?;
            if journal == [0; 4] {
                flash.erase(64, 128)?;
            }
            changes.verify(journal == [0; 4] || main == [0; 4]);
            Ok::<(), Error>(())
        },
    );
    let failure = report.failure().expect("the weakness was not found");
    assert_eq!(failure.phase(), Phase::SecondCheck, "{report}");
}

#[test]
fn a_torn_erase_finds_a_store_that_trusts_the_complement_alone() {
    // A cut in the first step of an erase leaves ones and then zeros.
    let report = run(Weakness::TrustsComplement, runner(&[Fault::Torn]));
    fails(&report, Fault::Torn);
}
