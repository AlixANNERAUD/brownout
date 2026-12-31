//! Cases where a test could pass without testing, and cases where a correct
//! store could fail.

use std::sync::atomic::{AtomicU32, Ordering};

use brownout::{Changes, Error, Fault, Flash, Phase, Report, Runner};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

type Nor = Flash<1, 4, 64>;

fn read<const N: usize>(flash: &mut Nor, offset: u32) -> [u8; N] {
    let mut bytes = [0; N];
    flash.read(offset, &mut bytes).unwrap();
    bytes
}

/// Writes two words and checks nothing.
fn two_words(runner: &Runner<1, 4, 64>, during: impl Fn(&mut Nor) + Sync) -> Report {
    runner.run(
        |flash, _: &mut Changes<()>| {
            flash.write(0, &[0; 4])?;
            during(flash);
            flash.write(4, &[0; 4])
        },
        |_, _| (),
    )
}

#[track_caller]
fn message(report: &Report) -> &str {
    report.failure().expect("a failure").message()
}

#[test]
fn a_cut_erase_can_stop_before_after_and_during_the_first_step() {
    let states: Vec<[u8; 64]> = (0..5)
        .map(|variant| {
            let mut flash = Nor::new(1);
            flash.write(0, &[0x0F; 32]).unwrap();
            flash.inject(1, Fault::Bits, variant);
            assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
            flash.power_cycle();
            read(&mut flash, 0)
        })
        .collect();
    let mut before = [0xFF; 64];
    before[..32].fill(0x0F);
    let changed = |state: &[u8; 64]| -> u32 {
        state
            .iter()
            .zip(before)
            .map(|(a, b)| (a ^ b).count_ones())
            .sum()
    };
    assert!(states.contains(&[0; 64]), "all cells programmed");
    assert!(
        states.iter().any(|state| (1..64).contains(&changed(state))),
        "a few bits changed"
    );
}

#[test]
fn a_workload_that_cuts_the_power_supply_itself_fails() {
    let actions: [fn(&mut Nor); 3] = [
        |flash| flash.power_cycle(),
        |flash| flash.inject(1, Fault::Cut, 0),
        |flash| *flash = Nor::new(1),
    ];
    for during in actions {
        let report = two_words(&Runner::new(Nor::new(1)), during);
        assert!(!report.is_ok(), "{report}");
    }
}

#[test]
fn a_run_without_a_case_fails() {
    let report = two_words(&Runner::new(Nor::new(1)).faults(&[]), |_| ());
    assert!(message(&report).contains("no case"), "{report}");
}

#[test]
fn two_runners_of_one_test_have_two_names() {
    let replay = || {
        let report = Runner::new(Nor::new(1)).run(
            |flash, _: &mut Changes<()>| flash.write(0, &[0; 4]),
            |_, _| -> () { panic!("always") },
        );
        report.failure().unwrap().replay()
    };
    assert_eq!(replay(), None, "a failure without a cut has no case");
    let after_a_cut = || {
        let report = Runner::new(Nor::new(1)).faults(&[Fault::Cut]).run(
            |flash, _: &mut Changes<()>| flash.write(0, &[0; 4]),
            |flash, _| assert_ne!(read::<1>(flash, 0), [0xFF]),
        );
        report.failure().unwrap().replay().unwrap()
    };
    let (first, second) = (after_a_cut(), after_a_cut());
    assert_ne!(first, second);
    assert!(second.contains("#3@"), "{second}");
}

#[test]
fn a_write_once_flash_takes_a_write_where_a_cut_erase_left_ones() {
    for variant in [0, 2] {
        let mut flash = Nor::new(1).write_once();
        flash.write(0, &[0; 64]).unwrap();
        flash.inject(1, Fault::Torn, variant);
        assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
        flash.power_cycle();
        for offset in (0..64).step_by(4) {
            let blank = read::<4>(&mut flash, offset) == [0xFF; 4];
            let result = flash.write(offset, &[0; 4]);
            assert_eq!(result.is_ok(), blank, "variant {variant}, offset {offset}");
        }
    }
}

#[test]
fn a_write_once_flash_refuses_a_unit_that_a_cut_erase_left_programmed() {
    let mut flash = Nor::new(1).write_once();
    // All cells at 0: no unit reads as erased, also the ones never written.
    flash.inject(1, Fault::Bits, 0);
    assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
    flash.power_cycle();
    assert_eq!(flash.write(8, &[0; 4]), Err(Error::WrittenTwice));
}

#[test]
fn a_check_that_does_not_compare_the_changes_fails() {
    let report = Runner::new(Nor::new(1)).run(
        |flash, changes: &mut Changes<u8>| {
            changes.change(|count| *count = 1, || flash.write(0, &[0; 4]))
        },
        |_, _| (),
    );
    assert!(message(&report).contains("did not compare"), "{report}");
}

#[test]
fn a_check_can_compare_with_the_state_itself() {
    let report = Runner::new(Nor::new(1)).faults(&[Fault::Cut]).run(
        |flash, changes: &mut Changes<u8>| {
            changes.change(|count| *count = 1, || flash.write(0, &[0; 4]))
        },
        |flash, changes| assert_eq!(read::<1>(flash, 0) == [0], *changes.done() == 1),
    );
    assert!(report.is_ok(), "{report}");
}

#[test]
fn a_sampled_report_says_when_a_simpler_case_did_not_run() {
    let report = Runner::new(Nor::new(2)).limit(3).run(
        |flash, _: &mut Changes<()>| {
            for word in 0..32 {
                flash.write(word * 4, &[0; 4])?;
            }
            Ok::<(), Error>(())
        },
        // Each cut after the tenth write fails.
        |flash, _| assert!(read::<4>(flash, 40) == [0xFF; 4] || read::<4>(flash, 124) == [0; 4]),
    );
    assert!(report.to_string().contains("that ran"), "{report}");
}

#[test]
fn a_panic_in_drop_after_a_cut_names_the_case() {
    const NAME: &str = "a_panic_in_drop_after_a_cut_names_the_case";
    const CHILD: &str = "BROWNOUT_DROP_CHILD";

    struct Flush<'a>(&'a mut Nor);
    impl Drop for Flush<'_> {
        fn drop(&mut self) {
            self.0.write(4, &[0; 4]).unwrap();
        }
    }

    if std::env::var_os(CHILD).is_some() {
        let _ = Runner::new(Nor::new(1)).faults(&[Fault::Cut]).run(
            |flash, _: &mut Changes<()>| {
                let store = Flush(flash);
                store.0.write(0, &[0; 4]).unwrap();
            },
            |_, _| (),
        );
        return;
    }
    // The process stops, so a child runs the case.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains(&format!("a second panic in case {NAME}@0:1.cut.0")),
        "{text}"
    );
}

#[test]
fn a_write_of_ones_leaves_an_unstable_bit_unstable() {
    let mut flash = Nor::new(1);
    flash.inject(1, Fault::Unstable, 2);
    assert_eq!(flash.write(0, &[0; 4]), Err(Error::NoPower));
    flash.power_cycle();
    flash.write(0, &[0xFF; 4]).unwrap();
    let first = read::<4>(&mut flash, 0);
    assert!((0..32).any(|_| read::<4>(&mut flash, 0) != first));
}

#[test]
fn a_store_that_reports_a_worn_block_passes() {
    let report = Runner::new(Nor::new(1)).faults(&[Fault::Worn]).run(
        |flash, changes: &mut Changes<usize>| {
            changes.change(|count| *count = 1, || flash.write(0, &[0; 4]))?;
            changes.change(|count| *count = 2, || flash.write(4, &[0; 4]))
        },
        |flash, changes| {
            // A partial word is not an item.
            let words = read::<8>(flash, 0);
            changes.verify(words.chunks(4).take_while(|&word| word == [0; 4]).count());
            changes.change(|count| *count = 0, || flash.erase(0, 64))
        },
    );
    assert!(report.is_ok(), "{report}");
}

#[test]
fn an_error_from_a_worn_block_does_not_hide_a_check_that_did_not_verify() {
    let report = Runner::new(Nor::new(1)).faults(&[Fault::Worn]).run(
        |flash, _: &mut Changes<()>| flash.erase(0, 64),
        |flash, _| flash.erase(0, 64),
    );
    assert!(!report.is_ok(), "{report}");
}

#[test]
fn a_change_before_the_check_verified_fails_with_the_reason() {
    let report = Runner::new(Nor::new(1)).faults(&[Fault::Cut]).run(
        |flash, changes: &mut Changes<u8>| {
            changes.change(|count| *count = 1, || flash.write(0, &[0; 4]))
        },
        |flash, changes| changes.change(|count| *count = 2, || flash.write(4, &[0; 4])),
    );
    assert!(message(&report).contains("verify"), "{report}");
}

#[test]
fn a_workload_that_fails_before_the_fault_shows_its_error() {
    let runs = AtomicU32::new(0);
    let report = Runner::new(Nor::new(1)).threads(1).run(
        |flash, _: &mut Changes<()>| {
            flash.write(0, &[0; 4]).unwrap();
            assert!(runs.fetch_add(1, Ordering::Relaxed) == 0, "the second run");
            flash.write(4, &[0; 4]).unwrap();
        },
        |_, _| (),
    );
    assert!(!report.is_ok());
    let text = report.to_string();
    assert!(text.contains("the second run"), "{text}");
}

#[test]
fn a_workload_with_other_data_in_each_run_fails() {
    let runs = AtomicU32::new(0);
    let report = Runner::new(Nor::new(1)).run(
        |flash, _: &mut Changes<()>| {
            let run = runs.fetch_add(1, Ordering::Relaxed);
            flash.write(0, &run.to_le_bytes())?;
            flash.write(4, &[0; 4])
        },
        |_, _| (),
    );
    assert_eq!(report.failure().unwrap().phase(), Phase::Setup, "{report}");
}

#[test]
fn a_replay_does_not_claim_coverage() {
    let report = two_words(
        &Runner::new(Nor::new(1)).name("x").replay("x@0:1.cut.0"),
        |_| (),
    );
    assert!(report.is_ok(), "{report}");
    assert!(report.is_sampled());
    assert_eq!(report.uncut_operations(), 1);
}

#[test]
fn the_operation_limit_counts_each_erased_block() {
    let mut flash = Nor::new(4);
    flash.set_operation_limit(2);
    assert_eq!(flash.erase(0, 256), Err(Error::Runaway));
    assert_eq!(flash.operation_count(), 2);
}

#[test]
fn the_report_says_that_a_second_write_was_permitted() {
    let text = two_words(&Runner::new(Nor::new(1)), |_| ()).to_string();
    assert!(text.contains("write_once"), "{text}");
    let text = two_words(&Runner::new(Nor::new(1).write_once()), |_| ()).to_string();
    assert!(!text.contains("write_once"), "{text}");
}

#[test]
fn each_torn_variant_of_one_operation_is_another_state() {
    for seed in 0..20 {
        // A write of 16 bytes can stop after 15, 1, 4, 8 and 12 bytes.
        let writes: Vec<[u8; 16]> = (0..5)
            .map(|variant| {
                let mut flash = Nor::new(1);
                flash.set_seed(seed);
                flash.inject(1, Fault::Torn, variant);
                assert_eq!(flash.write(0, &[0; 16]), Err(Error::NoPower));
                flash.power_cycle();
                read(&mut flash, 0)
            })
            .collect();
        for (index, state) in writes.iter().enumerate() {
            assert!(!writes[..index].contains(state), "write, seed {seed}");
        }
        // A block of 16 units has 16 torn states. The first 5 differ.
        let erases: Vec<[u8; 64]> = (0..5)
            .map(|variant| {
                let mut flash = Nor::new(1);
                flash.set_seed(seed);
                flash.write(0, &[0x0F; 64]).unwrap();
                flash.inject(1, Fault::Torn, variant);
                assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
                flash.power_cycle();
                read(&mut flash, 0)
            })
            .collect();
        for (index, state) in erases.iter().enumerate() {
            assert!(!erases[..index].contains(state), "erase, seed {seed}");
        }
    }
}
