//! Calls on a `Flash`, compared with the reference model. Each input runs
//! twice, to check that the same seed gives the same result.

#![no_main]

use arbitrary::Arbitrary;
use brownout::{Error, Flash};
use brownout_fuzz::{Control, Model, Place, pattern, with_geometry};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use libfuzzer_sys::fuzz_target;

/// The most calls in one input.
const CALLS: usize = 128;

#[derive(Arbitrary, Debug)]
enum Call {
    Read {
        offset: Place,
        length: Place,
    },
    Write {
        offset: Place,
        length: Place,
        data: Vec<u8>,
    },
    /// An erase of complete blocks.
    EraseBlocks {
        first: u8,
        count: u8,
    },
    Erase {
        from: Place,
        to: Place,
    },
    Control(Control),
}

#[derive(Arbitrary, Debug)]
struct Input {
    geometry: u8,
    blocks: u8,
    write_once: bool,
    seed: u64,
    calls: Vec<Call>,
}

/// All that one call shows.
#[derive(PartialEq, Debug)]
struct Seen {
    result: Result<(), Error>,
    buffer: Vec<u8>,
    content: Vec<u8>,
}

/// Runs the input and checks each call. With `copy`, each call runs on a new
/// copy of the flash.
fn run<const R: usize, const W: usize, const E: usize>(input: &Input, copy: bool) -> Vec<Seen> {
    let blocks = usize::from(input.blocks % 6);
    let mut flash = Flash::<R, W, E>::new(blocks);
    let mut model = Model::new(R, W, E, blocks, input.write_once);
    if input.write_once {
        flash = flash.write_once();
    }
    flash.set_seed(input.seed);
    assert_eq!(flash.capacity(), blocks * E);
    assert_eq!(Flash::<R, W, E>::READ_SIZE, R);
    assert_eq!(Flash::<R, W, E>::WRITE_SIZE, W);
    assert_eq!(Flash::<R, W, E>::ERASE_SIZE, E);
    model.compare(&flash);

    let capacity = model.capacity();
    let mut seen = Vec::new();
    for call in input.calls.iter().take(CALLS) {
        if copy {
            flash = flash.clone();
        }
        let (from, to) = match *call {
            Call::Control(control) => {
                control.apply(&mut flash, &mut model);
                model.compare(&flash);
                continue;
            }
            // A call past twice the limit panics, as documented.
            _ if model.next_call_is_endless() => continue,
            Call::EraseBlocks { first, count } => {
                let first = usize::from(first) % (blocks + 1);
                let last = first + usize::from(count % 4);
                ((first * E) as u32, (last * E) as u32)
            }
            Call::Erase { from, to } => (from.offset(E, capacity), to.offset(E, capacity)),
            Call::Read { offset, length } => {
                let offset = offset.offset(R, capacity);
                let before = vec![0xA5; length.length(R, capacity)];
                let mut buffer = before.clone();
                let result = flash.read(offset, &mut buffer);
                model.read(offset, &before, &buffer, result);
                model.compare(&flash);
                seen.push(Seen {
                    result,
                    buffer,
                    content: flash.bytes().to_vec(),
                });
                continue;
            }
            Call::Write {
                offset,
                length,
                ref data,
            } => {
                let offset = offset.offset(W, capacity);
                let bytes = pattern(data, length.length(W, capacity));
                let result = flash.write(offset, &bytes);
                model.write(offset, &bytes, result, flash.bytes());
                model.compare(&flash);
                seen.push(Seen {
                    result,
                    buffer: Vec::new(),
                    content: flash.bytes().to_vec(),
                });
                continue;
            }
        };
        let result = flash.erase(from, to);
        model.erase(from, to, result, flash.bytes());
        model.compare(&flash);
        seen.push(Seen {
            result,
            buffer: Vec::new(),
            content: flash.bytes().to_vec(),
        });
    }
    seen
}

fn twice<const R: usize, const W: usize, const E: usize>(input: &Input) {
    let first = run::<R, W, E>(input, false);
    let second = run::<R, W, E>(input, true);
    assert_eq!(first, second, "the same seed gives another result");
}

fuzz_target!(|input: Input| {
    with_geometry!(input.geometry, twice(&input));
});
