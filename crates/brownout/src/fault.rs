//! Fault models: what an interrupted write or erase leaves in the flash.
//!
//! The data here is a slice of the flash array that one operation changes.

use core::fmt;
use core::ops::Range;

use crate::rng::{Rng, spread};

/// What happens at one write or erase.
///
/// The variants are in order of simplicity: the runner reports the simplest
/// fault that shows a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Fault {
    /// The power fails before the operation. The flash does not change.
    Cut,
    /// The power fails and one contiguous part of the operation is done.
    ///
    /// A write programs its first bytes only. An erase erases one contiguous
    /// part only, or programs one contiguous part to 0 and stops before the
    /// rest.
    Torn,
    /// The power fails and a random subset of the bits is done.
    ///
    /// An erase first programs its cells to 0, then erases them. A cut erase
    /// can therefore set bits to 1, clear bits to 0, change only a few bits or
    /// leave each bit at 0.
    ///
    /// A cut write of several units can have bits of a later unit without the
    /// bits of an earlier one. Parts that program in order cannot do that, and
    /// the traits do not say that a part programs in order.
    Bits,
    /// The power fails at the end of the operation. Some bits are marginal:
    /// each read of such a bit gives a random value.
    ///
    /// Correct stores often fail this fault. It is off by default.
    Unstable,
    /// The erase block wears out. The operation fails after a part of it, and
    /// each later erase of the block fails without a change. Writes to the
    /// block still clear bits, as on a real part. The power stays on.
    Worn,
    /// The power fails before the operation and one bit of a programmed byte
    /// changes.
    BitFlip,
}

impl Fault {
    /// All fault models.
    pub const ALL: [Fault; 6] = [
        Fault::Cut,
        Fault::Torn,
        Fault::Bits,
        Fault::Unstable,
        Fault::Worn,
        Fault::BitFlip,
    ];

    /// The name in reports and in the replay string.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Fault::Cut => "cut",
            Fault::Torn => "torn",
            Fault::Bits => "bits",
            Fault::Unstable => "unstable",
            Fault::Worn => "worn",
            Fault::BitFlip => "bitflip",
        }
    }

    /// Reports whether this fault can also interrupt a recovery.
    pub(crate) const fn can_cut_recovery(self) -> bool {
        matches!(
            self,
            Fault::Cut | Fault::Torn | Fault::Bits | Fault::Unstable
        )
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One write or erase. An erase of several blocks is one operation per block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operation {
    /// Bytes programmed with one call.
    Write {
        /// Address of the first byte.
        offset: u32,
        /// Number of bytes.
        length: u32,
    },
    /// One erase block.
    Erase {
        /// Address of the block.
        offset: u32,
        /// Size of the block.
        length: u32,
    },
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, offset, length) = match *self {
            Operation::Write { offset, length } => ("write", offset, length),
            Operation::Erase { offset, length } => ("erase", offset, length),
        };
        write!(f, "{name} of {length} bytes at {offset:#06x}")
    }
}

/// One operation with the number of bits that it changes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Traced {
    pub(crate) operation: Operation,
    pub(crate) changing: u64,
    /// A hash of the data of a write, to compare two runs.
    pub(crate) data: u64,
}

/// Sizes that change what the fault models do.
#[derive(Clone, Copy)]
pub(crate) struct Units {
    pub(crate) write: usize,
}

impl Units {
    /// The part of an erase block that a torn erase keeps or erases.
    fn erase_part(self, block: usize) -> usize {
        self.write.max(4).min(block)
    }
}

/// The number of variants of `fault` for one operation, at most `most`. A
/// variant of random bits is a draw, so two variants can give the same state.
pub(crate) fn variants(fault: Fault, traced: &Traced, units: Units, most: u32) -> u32 {
    let changing = traced.changing;
    let count: u64 = match (fault, traced.operation) {
        (Fault::Cut, _) => 1,
        (Fault::Torn, Operation::Write { length, .. }) if changing >= 2 => {
            torn_write_points(length as usize, units.write)
        }
        // Also on an erased block: the first step of the erase changes it.
        (Fault::Torn, Operation::Erase { length, .. }) => {
            torn_erase_parts(length as usize, units.erase_part(length as usize))
        }
        (Fault::Torn, _) => 0,
        (Fault::Bits, Operation::Write { .. }) if changing >= 2 => u64::from(most),
        (Fault::Bits, Operation::Write { .. }) => 0,
        (Fault::Unstable, _) if changing >= 1 => 3,
        (Fault::Unstable, _) => 0,
        (Fault::Bits | Fault::BitFlip, _) => u64::from(most),
        (Fault::Worn, _) => 3,
    };
    u32::try_from(count).unwrap_or(u32::MAX).min(most)
}

/// The number of lengths that a torn write can stop at.
fn torn_write_points(length: usize, unit: usize) -> u64 {
    if length < 2 {
        return 0;
    }
    let mut count = if length == 2 { 1 } else { 2 };
    count += boundaries(length, unit).count();
    count as u64
}

/// Write unit boundaries inside a write, without the two fixed points.
fn boundaries(length: usize, unit: usize) -> impl Iterator<Item = usize> {
    (1..length)
        .map(move |index| index * unit)
        .take_while(move |&at| at < length)
        .filter(move |&at| at != 1 && at != length - 1)
}

/// The number of bytes of a torn write that are programmed.
fn torn_write_length(length: usize, unit: usize, variant: u32, seed: u64) -> usize {
    match variant {
        0 => length - 1,
        1 if length > 2 => 1,
        _ => {
            let points: Vec<usize> = boundaries(length, unit).collect();
            let first = if length > 2 { 2 } else { 1 };
            let index = u64::from(variant.saturating_sub(first));
            match points.len() as u64 {
                0 => 1,
                total => points[spread(index % total, total, seed) as usize],
            }
        }
    }
}

/// The number of different states that one contiguous part of a torn erase can
/// give.
fn torn_erase_parts(length: usize, part: usize) -> u64 {
    let units = (length / part) as u64;
    match units {
        0 | 1 => 0,
        2 => 4,
        _ => units * 2 - 1,
    }
}

/// The bytes of a block that a torn erase changes, and their new value. The
/// first step of an erase programs the cells to 0, the second one sets them to
/// 1. A cut can stop each step after a contiguous part.
fn torn_erase_range(length: usize, part: usize, variant: u32, seed: u64) -> (Range<usize>, u8) {
    let units = (length / part) as u64;
    match variant {
        // Only the start is erased: a header is gone, the rest stays.
        0 => (0..part, 0xFF),
        // All but the start is erased: a header stays.
        1 => (part..length, 0xFF),
        // Only the start is programmed to 0.
        2 => (0..part, 0x00),
        // All but the start is programmed to 0. On an erased block, the first
        // word reads as ones and the next one as zeros.
        3 => (part..length, 0x00),
        // All but the end is erased.
        4 if units > 2 => (0..length - part, 0xFF),
        // A start of another size, from 2 to `units - 2` parts.
        _ if units > 3 => {
            let total = units - 3;
            let other = u64::from(variant.saturating_sub(5));
            let index = (other / 2) % total;
            let end = (spread(index, total, seed) as usize + 2) * part;
            (0..end, if other % 2 == 0 { 0xFF } else { 0x00 })
        }
        _ => (0..part, 0xFF),
    }
}

/// How large a part of the changing bits is done.
#[derive(Clone, Copy)]
enum Density {
    Few,
    Half,
    Most,
    All,
}

impl Density {
    fn mask(self, rng: &mut Rng) -> u8 {
        let [a, b, c, d, ..] = rng.next().to_le_bytes();
        match self {
            Density::Few => a & b & c & d,
            Density::Half => a,
            Density::Most => a | b | c | d,
            Density::All => 0xFF,
        }
    }
}

fn differing_bits(data: &[u8], target: &[u8]) -> u64 {
    data.iter()
        .zip(target)
        .map(|(a, b)| u64::from((a ^ b).count_ones()))
        .sum()
}

/// Toggles the bit of `data` that is number `index` among the bits that differ
/// between `reference` and `other`.
fn toggle_differing(data: &mut [u8], reference: &[u8], other: &[u8], mut index: u64) {
    for ((byte, a), b) in data.iter_mut().zip(reference).zip(other) {
        let mut difference = a ^ b;
        let here = u64::from(difference.count_ones());
        if index < here {
            for _ in 0..index {
                difference &= difference - 1;
            }
            *byte ^= difference & difference.wrapping_neg();
            return;
        }
        index -= here;
    }
}

/// Moves a random part of the differing bits of `data` to `target`. With two
/// differing bits or more, at least one moves and at least one stays.
fn move_some_bits(data: &mut [u8], target: &[u8], density: Density, rng: &mut Rng) {
    let old = data.to_vec();
    for (byte, goal) in data.iter_mut().zip(target) {
        *byte ^= (*byte ^ goal) & density.mask(rng);
    }
    let total = differing_bits(&old, target);
    if total < 2 || matches!(density, Density::All) {
        return;
    }
    let moved = differing_bits(&old, data);
    if moved == 0 || moved == total {
        toggle_differing(data, &old, target, rng.below(total));
    }
}

/// Applies a cut write. `target` is what the write gives when it completes.
/// The result is the number of bytes that the write reached.
pub(crate) fn partial_write(
    data: &mut [u8],
    target: &[u8],
    fault: Fault,
    variant: u32,
    units: Units,
    order: u64,
    rng: &mut Rng,
) -> usize {
    match fault {
        Fault::Torn if data.len() >= 2 => {
            let done = torn_write_length(data.len(), units.write, variant, order);
            data[..done].copy_from_slice(&target[..done]);
            return done;
        }
        Fault::Bits | Fault::Worn => {
            let density = match variant % 3 {
                0 => Density::Half,
                1 => Density::Most,
                _ => Density::Few,
            };
            move_some_bits(data, target, density, rng);
        }
        _ => return 0,
    }
    data.len()
}

/// Applies a cut erase of one block. The result is the part of the block that
/// the erase reached.
pub(crate) fn partial_erase(
    data: &mut [u8],
    fault: Fault,
    variant: u32,
    units: Units,
    order: u64,
    rng: &mut Rng,
) -> Range<usize> {
    let length = data.len();
    match fault {
        Fault::Torn => {
            let part = units.erase_part(length);
            if torn_erase_parts(length, part) > 0 {
                let (range, value) = torn_erase_range(length, part, variant, order);
                data[range.clone()].fill(value);
                return range;
            }
        }
        Fault::Bits | Fault::Worn => {
            // The cells are first programmed to 0, then erased. The first
            // variants are the states that a store confuses most easily.
            let (goal, density) = match variant % 5 {
                // Between the two steps: each cell is programmed.
                0 => (0x00, Density::All),
                // The first step just started: the old content is almost there.
                1 => (0x00, Density::Few),
                // The second step almost ended.
                2 => (0xFF, Density::Most),
                3 => (0x00, Density::Half),
                _ => (0xFF, Density::Half),
            };
            move_some_bits(data, &vec![goal; length], density, rng);
            return 0..length;
        }
        _ => {}
    }
    0..0
}

/// Selects the marginal bits among the bits that an operation changed.
pub(crate) fn unstable_bits(old: &[u8], new: &[u8], variant: u32, rng: &mut Rng) -> Vec<u8> {
    let mut mask = vec![0; old.len()];
    let total = differing_bits(old, new);
    if total == 0 {
        return mask;
    }
    match variant % 3 {
        // One marginal bit.
        0 => {}
        // About one bit in sixteen.
        1 => {
            for ((bit, a), b) in mask.iter_mut().zip(old).zip(new) {
                *bit = (a ^ b) & Density::Few.mask(rng);
            }
        }
        // Each changed bit.
        _ => {
            for ((bit, a), b) in mask.iter_mut().zip(old).zip(new) {
                *bit = a ^ b;
            }
        }
    }
    if mask.iter().all(|&byte| byte == 0) {
        toggle_differing(&mut mask, old, new, rng.below(total));
    }
    mask
}

/// Changes one bit. It takes a programmed byte when the flash has one.
pub(crate) fn flip_bit(data: &mut [u8], rng: &mut Rng) -> Option<usize> {
    let programmed = data.iter().filter(|&&byte| byte != 0xFF).count() as u64;
    let index = if programmed == 0 {
        if data.is_empty() {
            return None;
        }
        rng.below(data.len() as u64) as usize
    } else {
        let wanted = rng.below(programmed) as usize;
        data.iter()
            .enumerate()
            .filter(|&(_, &byte)| byte != 0xFF)
            .nth(wanted)?
            .0
    };
    data[index] ^= 1 << rng.below(8);
    Some(index)
}
