//! The queue of `sequential-storage` under brownout.
//!
//! [`queue`] runs one workload with a runner that the caller set up.

use std::collections::VecDeque;

use brownout::{Changes, Error, Flash, Report, Runner, block_on};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::queue::{QueueConfig, QueueStorage};

/// Four pages of 256 bytes, written in words of 4 bytes.
pub type Nor = Flash<1, 4, 256>;

const PAGES: usize = 4;
const BYTES: u32 = (PAGES * 256) as u32;

type Failure = sequential_storage::Error<Error>;

/// Without a cache, each start reads the state from the flash, as after a cut.
type NoCache<K> = Cache<Uncached, Uncached, Uncached, K>;

/// An erased flash of the size that the workload uses.
pub fn flash() -> Nor {
    Nor::new(PAGES)
}

/// Pushes and pops items until the queue used each page, with a check of the
/// whole queue after each power cut.
pub fn queue(runner: &Runner<1, 4, 256>) -> Report {
    fn open(flash: &mut Nor) -> QueueStorage<&mut Nor, NoCache<()>> {
        QueueStorage::new(flash, QueueConfig::new(0..BYTES), Cache::new_uncached())
    }

    runner.run(
        |flash, changes: &mut Changes<VecDeque<u32>>| {
            let mut queue = open(flash);
            let mut buffer = [0; 32];
            for step in 0..60_u32 {
                changes.change(
                    |model| model.push_back(step),
                    || block_on(queue.push(&step.to_le_bytes(), false)),
                )?;
                if step % 4 != 0 {
                    changes.change(
                        |model| {
                            model.pop_front();
                        },
                        || block_on(queue.pop(&mut buffer)).map(drop),
                    )?;
                }
            }
            Ok::<(), Failure>(())
        },
        |flash, changes| {
            let mut queue = open(flash);
            let mut buffer = [0; 32];
            let mut found = VecDeque::new();
            {
                let mut items = block_on(queue.iter())?;
                while let Some(item) = block_on(items.next(&mut buffer))? {
                    // An item with another length is not one that was pushed.
                    let bytes = <[u8; 4]>::try_from(&item[..]).expect("an item of 4 bytes");
                    found.push_back(u32::from_le_bytes(bytes));
                }
            }
            changes.verify(found);
            // The queue must accept new items after the recovery.
            changes.change(
                |model| model.push_back(1000),
                || block_on(queue.push(&1000_u32.to_le_bytes(), false)),
            )?;
            Ok::<(), Failure>(())
        },
    )
}
