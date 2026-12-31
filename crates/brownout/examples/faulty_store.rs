//! A settings store with a fault that brownout finds, and the corrected store.
//!
//! The store keeps one value in one erase block and never erases. Each record
//! is a value of 4 bytes and a commit marker of 4 bytes. The last record with a
//! complete marker holds the value.
//!
//! ```sh
//! cargo run -p brownout --example faulty_store
//! ```

use brownout::{Changes, Error, Fault, Flash, Report, Runner};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

/// One erase block of 256 bytes, written in words of 4 bytes.
pub type Nor = Flash<1, 4, 256>;

const RECORD: u32 = 8;
const RECORDS: u32 = 256 / RECORD;
const MARKER: [u8; 4] = [0x00, 0xFF, 0xFF, 0xFF];

/// One of the two ways to write a value.
pub type Set = fn(&mut Nor, u32) -> Result<(), Error>;

fn read(flash: &mut Nor, record: u32) -> Result<[u8; 8], Error> {
    let mut bytes = [0; 8];
    flash.read(record * RECORD, &mut bytes)?;
    Ok(bytes)
}

/// The value of the last record that has a complete marker.
fn get(flash: &mut Nor) -> Result<Option<u32>, Error> {
    let mut value = None;
    for record in 0..RECORDS {
        let [a, b, c, d, marker @ ..] = read(flash, record)?;
        if marker == MARKER {
            value = Some(u32::from_le_bytes([a, b, c, d]));
        }
    }
    Ok(value)
}

/// The address of the first erased record. A half written record is not erased:
/// a second write to it can only clear more bits, so the store skips it. In a
/// full block, the address is past the end and the write fails.
fn free(flash: &mut Nor) -> Result<u32, Error> {
    for record in 0..RECORDS {
        if read(flash, record)? == [0xFF; 8] {
            return Ok(record * RECORD);
        }
    }
    Ok(RECORDS * RECORD)
}

/// THE FAULT: one write for the value and the marker. A cut can leave a random
/// part of the bits, with all of the marker and only some of the value.
pub fn set_faulty(flash: &mut Nor, value: u32) -> Result<(), Error> {
    let address = free(flash)?;
    let mut record = [0; 8];
    record[..4].copy_from_slice(&value.to_le_bytes());
    record[4..].copy_from_slice(&MARKER);
    flash.write(address, &record)
}

/// The correction: write the marker after the value is complete.
pub fn set(flash: &mut Nor, value: u32) -> Result<(), Error> {
    let address = free(flash)?;
    flash.write(address, &value.to_le_bytes())?;
    flash.write(address + 4, &MARKER)
}

/// Runs the store that writes with `set` under `runner`.
pub fn test(runner: Runner<1, 4, 256>, set: Set) -> Report {
    runner.run(
        // The workload changes the store. `Changes` keeps what it must hold.
        |flash, changes: &mut Changes<Option<u32>>| {
            for value in 1..=10 {
                changes.change(|state| *state = Some(value), || set(flash, value))?;
            }
            Ok::<(), Error>(())
        },
        // The check runs after each power cut.
        |flash, changes| {
            // Each completed change is there. The interrupted change is there
            // as a whole or not at all.
            changes.verify(get(flash)?);
            // The store must still accept a new value.
            changes.change(|state| *state = Some(100), || set(flash, 100))?;
            Ok::<(), Error>(())
        },
    )
}

fn main() {
    // Each runner has a name, so that a replay selects one of them. In a test,
    // the name of the test is the default, and `report.assert_ok()` is enough.
    let runner = |name| Runner::new(Nor::new(1)).name(name);

    println!("The faulty store, with cut and torn writes only:");
    let weak = runner("weak").faults(&[Fault::Cut, Fault::Torn]);
    let report = test(weak, set_faulty);
    println!("{report}\n");
    assert!(report.is_ok(), "these faults are too simple to find it");

    println!("The faulty store, with the default faults:");
    let report = test(runner("faulty"), set_faulty);
    println!("{report}\n");
    let replay = report
        .failure()
        .and_then(|failure| failure.replay())
        .expect("the default faults find the fault");
    println!("Run the failed case again with this command:");
    println!("  BROWNOUT_CASE='{replay}' cargo run -p brownout --example faulty_store\n");

    println!("The corrected store, with the default faults:");
    let report = test(runner("corrected"), set);
    println!("{report}");
    assert!(report.is_ok(), "the corrected store must pass");
}
