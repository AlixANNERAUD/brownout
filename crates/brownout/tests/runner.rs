//! What the runner reports: failures, replay, samples and misuse.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};

use brownout::{Changes, Error, Fault, Operation, Phase, Report, Runner, Step};
use common::{Nor, VALUES, Weakness, check_value, set_values};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

fn run(weakness: Weakness, runner: &Runner<1, 4, 64>) -> Report {
    runner.run(
        |flash, changes| set_values(flash, changes, weakness),
        |flash, changes| check_value(flash, changes, weakness),
    )
}

fn runner() -> Runner<1, 4, 64> {
    Runner::new(Nor::new(2))
}

/// One write for each of `count` words.
fn words(count: u32, runner: &Runner<1, 4, 64>) -> Report {
    runner.run(
        |flash, _: &mut Changes<()>| {
            for word in 0..count {
                flash.write(word * 4, &[0; 4])?;
            }
            Ok::<(), Error>(())
        },
        |_, _| (),
    )
}

#[test]
fn a_report_names_the_operation_and_the_command() {
    let report = run(Weakness::NoCheck, &runner());
    assert!(!report.is_ok());
    assert!(report.failed_cases() > 1);
    let failure = report.failure().unwrap();
    let case = failure.case().unwrap();
    assert_eq!(case.cut.operation, 1, "{report}");
    assert_eq!(
        failure.operation(),
        Some(Operation::Write {
            offset: 0,
            length: 8
        })
    );
    assert_eq!(failure.phase(), Phase::Check);
    let replay = failure.replay().unwrap();
    assert_eq!(
        replay,
        format!("a_report_names_the_operation_and_the_command@0:{case}")
    );
    assert_eq!(
        failure.command().unwrap(),
        format!(
            "BROWNOUT_CASE='{replay}' cargo test -- --exact a_report_names_the_operation_and_the_command --nocapture"
        )
    );
    let text = report.to_string();
    for part in [
        "FAILED",
        "operation 1 of 22",
        "write of 8 bytes at 0x0000",
        "BROWNOUT_CASE=",
        "not covered",
    ] {
        assert!(text.contains(part), "{part:?} is not in:\n{text}");
    }
}

#[test]
fn a_replay_runs_the_same_case_again() {
    let report = run(Weakness::NoCheck, &runner());
    let failure = report.failure().unwrap();
    let again = run(
        Weakness::NoCheck,
        &runner().replay(&failure.replay().unwrap()),
    );
    let other = again.failure().unwrap();
    assert_eq!(other.case(), failure.case());
    assert_eq!(other.message(), failure.message());
    assert_eq!(again.cases(), 1);
    assert!(
        again.to_string().contains("replayed case FAILED"),
        "{again}"
    );
}

#[test]
fn a_replay_of_a_passing_case_says_that_no_other_case_ran() {
    let name = "a_replay_of_a_passing_case_says_that_no_other_case_ran";
    let report = run(
        Weakness::None,
        &runner().replay(&format!("{name}@0:3.cut.0+1.cut.0")),
    );
    assert!(report.is_ok(), "{report}");
    assert_eq!(report.cases(), 1);
    assert!(report.to_string().contains("No other case ran"), "{report}");
}

#[test]
fn a_replay_for_another_runner_has_no_effect() {
    let report = run(Weakness::None, &runner().replay("another@0:3.cut.0"));
    assert!(report.cases() > 1, "{report}");
}

#[test]
fn a_replay_string_with_an_error_fails_the_run() {
    let report = run(Weakness::None, &runner().replay("3.cut"));
    assert_eq!(report.failure().unwrap().phase(), Phase::Setup, "{report}");
}

#[test]
fn a_replay_of_an_operation_that_does_not_exist_fails() {
    let report = run(Weakness::None, &runner().name("x").replay("x@0:500.cut.0"));
    assert!(
        report
            .failure()
            .unwrap()
            .message()
            .contains("does not exist"),
        "{report}"
    );
}

#[test]
fn above_the_limit_the_report_says_that_it_sampled() {
    let report = words(16, &runner().limit(20));
    assert!(report.is_ok(), "{report}");
    assert!(report.is_sampled());
    assert_eq!(report.cases(), 20);
    // One cut, two torn prefixes... for each of 16 operations: more than 20.
    assert!(report.possible_cases() > 20);
    // The sample takes one case of each operation and fault first.
    assert_eq!(report.uncut_operations(), 0, "{report}");
    assert!(report.to_string().contains("SAMPLED"), "{report}");
}

#[test]
fn a_very_small_limit_reports_the_operations_that_were_not_cut() {
    let report = words(16, &runner().limit(5));
    assert_eq!(report.cases(), 5);
    assert!(report.uncut_operations() >= 11, "{report}");
    assert!(report.to_string().contains("NOT CUT"), "{report}");
}

#[test]
fn a_report_without_a_sample_does_not_claim_complete_coverage() {
    let report = words(2, &runner());
    let text = report.to_string();
    assert!(!report.is_sampled());
    assert!(!text.contains("SAMPLED"), "{text}");
    assert!(
        text.contains("not covered: other partial states than these variants"),
        "{text}"
    );
    assert!(text.contains("second cuts: off"), "{text}");
}

#[test]
fn a_sample_still_reports_the_simplest_failure() {
    let exhaustive = run(Weakness::NoCheck, &runner());
    let sampled = run(Weakness::NoCheck, &runner().limit(30));
    assert!(sampled.is_sampled());
    assert_eq!(
        sampled.failure().unwrap().case(),
        exhaustive.failure().unwrap().case(),
        "{sampled}"
    );
}

#[test]
fn the_report_does_not_depend_on_the_number_of_threads() {
    let runner = || runner().second_cut().limit(200).name("x");
    let one = run(Weakness::RepairsInPlace, &runner().threads(1));
    let many = run(Weakness::RepairsInPlace, &runner().threads(8));
    assert_eq!(one.to_string(), many.to_string());
}

#[test]
fn a_second_cut_uses_a_quarter_of_the_limit_or_more() {
    let report = run(Weakness::None, &runner().second_cut().limit(100));
    assert!(report.is_ok(), "{report}");
    assert!(
        report.to_string().contains("second cuts: SAMPLED, 25 of"),
        "{report}"
    );
    assert_eq!(report.cases(), 100);
}

#[test]
fn a_panic_after_the_cut_does_not_count() {
    let report = runner().run(
        |flash, _: &mut Changes<()>| {
            flash.write(0, &[0; 4]).unwrap();
            flash.write(4, &[0; 4]).unwrap();
        },
        |_, _| (),
    );
    assert!(report.is_ok(), "{report}");
}

#[test]
fn a_panic_in_the_recovery_fails_the_case() {
    let report = runner().run(
        |flash, _: &mut Changes<()>| flash.write(0, &[0; 8]),
        |flash, _| {
            let mut bytes = [0; 8];
            flash.read(0, &mut bytes)?;
            assert_eq!(bytes[0], bytes[7], "half a record");
            Ok::<(), Error>(())
        },
    );
    let failure = report.failure().expect("the panic is not reported");
    assert!(failure.message().contains("half a record"), "{report}");
    assert!(failure.message().contains("runner.rs"), "{report}");
}

#[test]
fn an_error_of_the_workload_without_a_fault_fails_the_run() {
    let report = runner().run(
        |flash, _: &mut Changes<()>| flash.write(1, &[0; 4]),
        |_, _| (),
    );
    let failure = report.failure().unwrap();
    assert_eq!(failure.case(), None);
    assert_eq!(failure.message(), "error: NotAligned");
    assert!(
        report.to_string().contains("without a power cut"),
        "{report}"
    );
}

#[test]
fn a_check_that_fails_without_a_fault_fails_the_run() {
    let report = runner().run(
        |flash, _: &mut Changes<()>| flash.write(0, &[0; 4]),
        |_, _| assert!(VALUES == 0, "wrong"),
    );
    assert_eq!(report.failure().unwrap().case(), None);
    assert_eq!(report.cases(), 0);
}

#[test]
fn a_workload_without_a_write_fails_the_run() {
    let report = runner().run(|_, _: &mut Changes<()>| (), |_, _| ());
    assert!(
        report
            .failure()
            .unwrap()
            .message()
            .contains("did not write"),
        "{report}"
    );
}

#[test]
fn a_workload_that_is_not_the_same_each_time_is_reported() {
    let calls = AtomicU32::new(0);
    let report = runner().threads(1).run(
        |flash, _: &mut Changes<()>| {
            let call = calls.fetch_add(1, Ordering::Relaxed);
            flash.write(call % 8 * 4, &[0; 4])
        },
        |_, _| (),
    );
    assert!(
        report
            .failure()
            .unwrap()
            .message()
            .contains("the same operations"),
        "{report}"
    );
}

#[test]
fn a_recovery_that_does_not_end_fails_the_case() {
    let report = runner().operation_limit(1000).run(
        |flash, _: &mut Changes<()>| flash.write(0, &[0; 4]),
        |flash, _| {
            let mut word = [0; 4];
            // Waits for a word that a cut leaves erased.
            loop {
                let _ = flash.read(0, &mut word);
                if word == [0; 4] {
                    break;
                }
            }
        },
    );
    let failure = report.failure().expect("the loop is not reported");
    assert!(failure.message().contains("does not end"), "{report}");
}

#[test]
fn the_flash_keeps_its_content_before_the_workload() {
    let mut flash = Nor::new(2);
    flash.write(64, &[7; 4]).unwrap();
    let report = Runner::new(flash).run(
        |flash, changes: &mut Changes<bool>| {
            changes.assume(false);
            changes.change(|done| *done = true, || flash.write(0, &[0; 4]))
        },
        |flash, changes| {
            let mut words = [0; 8];
            flash.read(0, &mut words[..4])?;
            flash.read(64, &mut words[4..])?;
            assert_eq!(words[4..], [7; 4]);
            changes.verify(words[..4] == [0; 4]);
            Ok::<(), Error>(())
        },
    );
    report.assert_ok();
}

#[test]
fn a_change_that_was_seen_must_stay() {
    // The first start reports the value from the journal, then removes the
    // journal. The second start does not find it.
    let report = runner().faults(&[Fault::Cut]).run(
        |flash, changes: &mut Changes<bool>| {
            changes.change(
                |done| *done = true,
                || {
                    flash.write(0, &[0; 4])?;
                    flash.write(4, &[0; 4])
                },
            )
        },
        |flash, changes| {
            let mut journal = [0; 4];
            flash.read(0, &mut journal)?;
            changes.verify(journal == [0; 4]);
            flash.erase(0, 64)?;
            Ok::<(), Error>(())
        },
    );
    assert!(!report.is_ok(), "{report}");
}

#[cfg(feature = "async")]
mod asynchronous {
    use std::collections::BTreeMap;

    use brownout::{Changes, Error, Flash, Runner, block_on};
    use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};

    type Nor = Flash<1, 4, 64>;

    // A log of (key, value, complement) records.
    async fn put(flash: &mut Nor, slot: u32, key: u8, value: u8) -> Result<(), Error> {
        flash.write(slot * 4, &[key, value, !key, !value]).await
    }

    async fn load(flash: &mut Nor) -> Result<BTreeMap<u8, u8>, Error> {
        let mut map = BTreeMap::new();
        for slot in 0..16 {
            let mut record = [0; 4];
            flash.read(slot * 4, &mut record).await?;
            if record[0] == !record[2] && record[1] == !record[3] {
                map.insert(record[0], record[1]);
            }
        }
        Ok(map)
    }

    #[test]
    fn a_map_with_an_asynchronous_workload() {
        Runner::new(Nor::new(1))
            .second_cut()
            .run(
                |flash, changes: &mut Changes<BTreeMap<u8, u8>>| {
                    for slot in 0..8 {
                        let (key, value) = (slot as u8 % 3, slot as u8);
                        changes.change(
                            |map| {
                                map.insert(key, value);
                            },
                            || block_on(put(flash, slot, key, value)),
                        )?;
                    }
                    Ok::<(), Error>(())
                },
                |flash, changes| {
                    changes.verify(block_on(load(flash))?);
                    Ok::<(), Error>(())
                },
            )
            .assert_ok();
    }
}

#[test]
fn variants_are_at_most_64() {
    let report = runner()
        .variants(u32::MAX)
        .run(|flash, _: &mut Changes<()>| flash.erase(0, 64), |_, _| ());
    assert!(report.is_ok(), "{report}");
    assert!(report.cases() <= 1 + 64 + 64, "{report}");
}

#[test]
fn faults_are_named_once_and_in_order() {
    let report = words(1, &runner().faults(&[Fault::Bits, Fault::Cut, Fault::Bits]));
    assert!(
        report.to_string().contains("faults: cut, bits,"),
        "{report}"
    );
}

#[test]
fn steps_and_cases_have_a_text_form() {
    let step = Step {
        operation: 3,
        fault: Fault::Unstable,
        variant: 2,
    };
    assert_eq!(step.to_string(), "3.unstable.2");
    for text in [
        "name@0:1.cut.0",
        "a::b@18446744073709551615:12.bitflip.63+1.torn.1",
        "with@sign@5:2.worn.1",
    ] {
        let replay: brownout::Replay = text.parse().unwrap();
        assert_eq!(replay.to_string(), text);
    }
    for text in [
        "",
        "name",
        "name@",
        "name@0",
        "name@0:",
        "name@0:0.cut.0",
        "name@+1:1.cut.0",
        "name@0:1.cut",
        "name@0:1.cut.0.0",
        "name@0:1.fire.0",
        "name@0:1.cut.0+",
        "name@0:1.cut.0+1.cut.0+1.cut.0",
        "name@0:1.cut.4294967296",
        "name@18446744073709551616:1.cut.0",
    ] {
        assert!(text.parse::<brownout::Replay>().is_err(), "{text:?}");
    }
    assert_eq!(VALUES, 20);
}
