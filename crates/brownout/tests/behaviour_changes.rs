//! What `Changes` accepts after a cut.

use brownout::{Changes, Error, Fault, Flash, Report, Runner};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

type Nor = Flash<1, 4, 64>;

fn cuts(flash: Nor) -> Runner<1, 4, 64> {
    Runner::new(flash).faults(&[Fault::Cut])
}

fn is_written(flash: &mut Nor, offset: u32) -> Result<bool, Error> {
    let mut word = [0; 4];
    flash.read(offset, &mut word)?;
    Ok(word == [0; 4])
}

#[test]
fn a_change_is_not_complete_when_its_operation_returns_ok_after_the_cut() {
    cuts(Nor::new(1))
        .run(
            |flash, changes: &mut Changes<bool>| {
                changes.change(
                    |done| *done = true,
                    || {
                        let _ = flash.write(0, &[0; 4]);
                        Ok::<(), Error>(())
                    },
                )
            },
            |flash, changes| {
                changes.verify(is_written(flash, 0)?);
                Ok::<(), Error>(())
            },
        )
        .assert_ok();
}

#[test]
fn a_change_after_the_cut_is_not_recorded() {
    cuts(Nor::new(1))
        .run(
            |flash, changes: &mut Changes<u8>| {
                // The errors are ignored, so the second change also runs
                // after a cut in the first one.
                let _ = changes.change(
                    |value| *value = 1,
                    || {
                        flash.write(0, &[0; 4])?;
                        flash.write(4, &[0; 4])
                    },
                );
                let _ = changes.change(|value| *value = 2, || flash.write(8, &[0; 4]));
            },
            |flash, changes| {
                let value = if is_written(flash, 8)? {
                    2
                } else {
                    u8::from(is_written(flash, 0)?)
                };
                changes.verify(value);
                Ok::<(), Error>(())
            },
        )
        .assert_ok();
}

#[test]
fn a_change_that_a_check_did_not_see_must_not_come_back() {
    // A journal at 0, the value at 4. The first start reports no value, then
    // applies the journal. The second start finds the value.
    let report: Report = cuts(Nor::new(1)).run(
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
            let done = is_written(flash, 4)?;
            changes.verify(done);
            if !done && is_written(flash, 0)? {
                flash.write(4, &[0; 4])?;
            }
            Ok::<(), Error>(())
        },
    );
    let failure = report.failure().expect("the change came back");
    assert_eq!(failure.phase(), brownout::Phase::SecondCheck, "{report}");
}

#[test]
fn assume_sets_the_state_of_a_flash_with_content() {
    let mut flash = Nor::new(1);
    flash.write(0, &[0; 4]).unwrap();
    cuts(flash)
        .run(
            |flash, changes: &mut Changes<bool>| {
                changes.assume(true);
                flash.write(4, &[0; 4])
            },
            |flash, changes| {
                changes.verify(is_written(flash, 0)?);
                Ok::<(), Error>(())
            },
        )
        .assert_ok();
}
