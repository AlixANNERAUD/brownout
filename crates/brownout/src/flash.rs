//! The simulated NOR flash.

use core::fmt;
use core::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use embedded_storage::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

use crate::fault::{
    Fault, Operation, Traced, Units, flip_bit, partial_erase, partial_write, unstable_bits,
};
use crate::rng::Rng;

/// The default number of calls between two power cycles after which the flash
/// stops the program.
pub(crate) const DEFAULT_OPERATION_LIMIT: u64 = 1_000_000;

/// An operation that the flash did not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The power is off. The operation did not complete.
    NoPower,
    /// An offset or a length is not a multiple of the read, write or erase size.
    NotAligned,
    /// The operation goes past the end of the flash.
    OutOfBounds,
    /// A second write to a write unit on a [`Flash::write_once`] flash.
    WrittenTwice,
    /// The erase block is worn out.
    Worn,
    /// More calls than the operation limit: the program probably does not end.
    Runaway,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::NoPower => "the power is off",
            Error::NotAligned => "the offset or length is not aligned",
            Error::OutOfBounds => "the operation goes past the end of the flash",
            Error::WrittenTwice => "a write unit is written twice without an erase",
            Error::Worn => "the erase block is worn out",
            Error::Runaway => "too many flash operations",
        })
    }
}

impl std::error::Error for Error {}

impl NorFlashError for Error {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Error::NotAligned => NorFlashErrorKind::NotAligned,
            Error::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            _ => NorFlashErrorKind::Other,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Injection {
    /// Number of the operation since the last power cycle, from 1.
    operation: usize,
    fault: Fault,
    variant: u32,
}

/// The flash array and its faults, with sizes known at run time.
#[derive(Debug)]
pub(crate) struct Nor {
    pub(crate) read_size: usize,
    pub(crate) write_size: usize,
    pub(crate) erase_size: usize,
    data: Vec<u8>,
    /// Mask of the marginal bits. Empty until a fault makes one.
    marginal: Vec<u8>,
    /// Write units that were written since their erase. Empty if a second
    /// write is permitted.
    written: Vec<bool>,
    worn: Vec<usize>,
    powered: Arc<AtomicBool>,
    seed: u64,
    noise: Rng,
    trace: Vec<Traced>,
    injection: Option<Injection>,
    fault: Option<Fault>,
    /// A runner has this flash: the caller cannot plan faults or restart it.
    managed: bool,
    /// A call gave [`Error::Worn`] since the last restart.
    met_worn: bool,
    calls: u64,
    limit: u64,
}

impl Clone for Nor {
    fn clone(&self) -> Self {
        Nor {
            read_size: self.read_size,
            write_size: self.write_size,
            erase_size: self.erase_size,
            data: self.data.clone(),
            marginal: self.marginal.clone(),
            written: self.written.clone(),
            worn: self.worn.clone(),
            // A copy has its own power supply.
            powered: Arc::new(AtomicBool::new(self.is_powered())),
            seed: self.seed,
            noise: self.noise.clone(),
            trace: self.trace.clone(),
            injection: self.injection,
            fault: self.fault,
            // A copy is not the flash of the runner.
            managed: false,
            met_worn: self.met_worn,
            calls: self.calls,
            limit: self.limit,
        }
    }
}

impl Nor {
    fn new(read_size: usize, write_size: usize, erase_size: usize, blocks: usize) -> Self {
        let capacity = blocks
            .checked_mul(erase_size)
            .filter(|&capacity| u32::try_from(capacity).is_ok())
            .expect("the flash capacity must fit in 32 bits");
        Nor {
            read_size,
            write_size,
            erase_size,
            data: vec![0xFF; capacity],
            marginal: Vec::new(),
            written: Vec::new(),
            worn: Vec::new(),
            powered: Arc::new(AtomicBool::new(true)),
            seed: 0,
            noise: Rng::new(0, &[]),
            trace: Vec::new(),
            injection: None,
            fault: None,
            managed: false,
            met_worn: false,
            calls: 0,
            limit: DEFAULT_OPERATION_LIMIT,
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.data.len()
    }

    pub(crate) fn is_powered(&self) -> bool {
        self.powered.load(Ordering::Relaxed)
    }

    pub(crate) fn power(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.powered)
    }

    pub(crate) fn trace(&self) -> &[Traced] {
        &self.trace
    }

    pub(crate) fn set_seed(&mut self, seed: u64) {
        self.seed = seed;
        self.noise = Rng::new(seed, &[u64::MAX]);
    }

    /// Gives this flash to a runner. See [`Flash::power_cycle`].
    pub(crate) fn manage(&mut self) {
        self.managed = true;
    }

    pub(crate) fn is_managed(&self) -> bool {
        self.managed
    }

    pub(crate) fn met_worn(&self) -> bool {
        self.met_worn
    }

    pub(crate) fn is_write_once(&self) -> bool {
        !self.written.is_empty()
    }

    /// Reports whether the planned fault did not occur yet.
    pub(crate) fn has_pending_fault(&self) -> bool {
        self.injection.is_some()
    }

    /// Reports whether the calls are so far above the limit that the program
    /// probably ignores each error in an endless loop.
    pub(crate) fn is_endless(&self) -> bool {
        self.calls > self.limit.saturating_mul(2)
    }

    /// Reports the first call for which [`is_endless`](Self::is_endless) is
    /// true.
    #[cfg(feature = "c")]
    pub(crate) fn has_just_become_endless(&self) -> bool {
        self.calls == self.limit.saturating_mul(2).saturating_add(1)
    }

    pub(crate) fn exceeded_limit(&self) -> bool {
        self.calls > self.limit
    }

    /// Counts one call, and checks what each call needs.
    pub(crate) fn begin(&mut self) -> Result<(), Error> {
        self.calls = self.calls.saturating_add(1);
        if !self.is_powered() {
            return Err(Error::NoPower);
        }
        if self.calls > self.limit {
            return Err(Error::Runaway);
        }
        Ok(())
    }

    fn range(&self, offset: u32, length: usize, unit: usize) -> Result<Range<usize>, Error> {
        let start = usize::try_from(offset).map_err(|_| Error::OutOfBounds)?;
        let end = start.checked_add(length).ok_or(Error::OutOfBounds)?;
        if end > self.data.len() {
            return Err(Error::OutOfBounds);
        }
        if start % unit != 0 || length % unit != 0 {
            return Err(Error::NotAligned);
        }
        Ok(start..end)
    }

    pub(crate) fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Error> {
        self.begin()?;
        let range = self.range(offset, bytes.len(), self.read_size)?;
        bytes.copy_from_slice(&self.data[range.clone()]);
        if !self.marginal.is_empty() {
            for (byte, &mask) in bytes.iter_mut().zip(&self.marginal[range]) {
                if mask != 0 {
                    let [noise, ..] = self.noise.next().to_le_bytes();
                    *byte = (*byte & !mask) | (noise & mask);
                }
            }
        }
        Ok(())
    }

    /// Adds the operation to the trace and gives the fault that hits it.
    fn record(
        &mut self,
        operation: Operation,
        changing: u64,
        data: u64,
    ) -> Option<(Injection, Rng)> {
        self.trace.push(Traced {
            operation,
            changing,
            data,
        });
        let number = self.trace.len();
        let injection = self.injection.filter(|one| one.operation == number)?;
        self.injection = None;
        self.fault = Some(injection.fault);
        let rng = Rng::new(
            self.seed,
            &[
                number as u64,
                injection.fault as u64,
                u64::from(injection.variant),
            ],
        );
        Some((injection, rng))
    }

    /// The order in which the variants of one fault take their states. It does
    /// not depend on the variant, so each variant takes another state.
    fn order(&self, injection: Injection) -> u64 {
        Rng::new(
            self.seed,
            &[injection.operation as u64, injection.fault as u64],
        )
        .next()
    }

    fn units(&self) -> Units {
        Units {
            write: self.write_size,
        }
    }

    fn mark_written(&mut self, range: Range<usize>) {
        if !self.written.is_empty() {
            let units = range.start / self.write_size..range.end.div_ceil(self.write_size);
            self.written[units].fill(true);
        }
    }

    /// After a cut erase, a write unit of a write-once flash accepts a write
    /// when it reads as erased.
    fn mark_after_erase(&mut self, range: Range<usize>) {
        if !self.written.is_empty() {
            for unit in range.start / self.write_size..range.end / self.write_size {
                let bytes = &self.data[unit * self.write_size..(unit + 1) * self.write_size];
                self.written[unit] = bytes.iter().any(|&byte| byte != 0xFF);
            }
        }
    }

    fn worn_error(&mut self) -> Error {
        self.met_worn = true;
        Error::Worn
    }

    fn set_marginal(&mut self, start: usize, mask: &[u8]) {
        if self.marginal.is_empty() {
            self.marginal = vec![0; self.data.len()];
        }
        for (bits, &new) in self.marginal[start..].iter_mut().zip(mask) {
            *bits |= new;
        }
    }

    /// Cuts the power.
    fn cut(&mut self) -> Result<(), Error> {
        self.powered.store(false, Ordering::Relaxed);
        Err(Error::NoPower)
    }

    pub(crate) fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Error> {
        self.begin()?;
        let range = self.range(offset, bytes.len(), self.write_size)?;
        if bytes.is_empty() {
            return Ok(());
        }
        if !self.written.is_empty() {
            let units = range.start / self.write_size..range.end / self.write_size;
            if self.written[units].contains(&true) {
                return Err(Error::WrittenTwice);
            }
        }
        let old = &self.data[range.clone()];
        let target: Vec<u8> = old.iter().zip(bytes).map(|(a, b)| a & b).collect();
        let changing = old
            .iter()
            .zip(&target)
            .map(|(a, b)| u64::from((a ^ b).count_ones()))
            .sum();
        // The length fits in 32 bits because it fits in the capacity.
        let operation = Operation::Write {
            offset,
            length: bytes.len() as u32,
        };
        let Some((injection, mut rng)) = self.record(operation, changing, hash(bytes)) else {
            self.complete_write(range, &target, bytes);
            return Ok(());
        };
        let units = self.units();
        let order = self.order(injection);
        match injection.fault {
            Fault::Cut => return self.cut(),
            Fault::BitFlip => {
                self.flip(&mut rng);
                return self.cut();
            }
            Fault::Unstable => {
                let mask = unstable_bits(
                    &self.data[range.clone()],
                    &target,
                    injection.variant,
                    &mut rng,
                );
                self.complete_write(range.clone(), &target, bytes);
                self.set_marginal(range.start, &mask);
                return self.cut();
            }
            Fault::Torn | Fault::Bits | Fault::Worn => {}
        }
        let reached = partial_write(
            &mut self.data[range.clone()],
            &target,
            injection.fault,
            injection.variant,
            units,
            order,
            &mut rng,
        );
        self.mark_written(range.start..range.start + reached);
        // The part of a torn write that completed has clean levels.
        if injection.fault == Fault::Torn && !self.marginal.is_empty() {
            let done = &mut self.marginal[range.start..range.start + reached];
            for (mask, &byte) in done.iter_mut().zip(bytes) {
                *mask &= byte;
            }
        }
        if injection.fault == Fault::Worn {
            let blocks = range.start / self.erase_size..range.end.div_ceil(self.erase_size);
            self.worn.extend(blocks);
            return Err(self.worn_error());
        }
        self.cut()
    }

    fn complete_write(&mut self, range: Range<usize>, target: &[u8], bytes: &[u8]) {
        if !self.marginal.is_empty() {
            // A bit that the write programs to 0 is no longer marginal. A 1 in
            // the data does not touch the cell.
            for (mask, &byte) in self.marginal[range.clone()].iter_mut().zip(bytes) {
                *mask &= byte;
            }
        }
        self.data[range.clone()].copy_from_slice(target);
        self.mark_written(range);
    }

    pub(crate) fn erase(&mut self, from: u32, to: u32) -> Result<(), Error> {
        self.begin()?;
        let length = to.checked_sub(from).ok_or(Error::OutOfBounds)?;
        let range = self.range(from, length as usize, self.erase_size)?;
        for (index, start) in range.step_by(self.erase_size).enumerate() {
            // Each block counts against the operation limit.
            if index > 0 {
                self.begin()?;
            }
            self.erase_block(start)?;
        }
        Ok(())
    }

    fn erase_block(&mut self, start: usize) -> Result<(), Error> {
        let block = start / self.erase_size;
        if self.worn.contains(&block) {
            return Err(self.worn_error());
        }
        let range = start..start + self.erase_size;
        let changing = self.data[range.clone()]
            .iter()
            .map(|byte| u64::from(byte.count_zeros()))
            .sum();
        // Both fit in 32 bits because the capacity does.
        let operation = Operation::Erase {
            offset: start as u32,
            length: self.erase_size as u32,
        };
        let Some((injection, mut rng)) = self.record(operation, changing, 0) else {
            self.complete_erase(range);
            return Ok(());
        };
        match injection.fault {
            Fault::Cut => return self.cut(),
            Fault::BitFlip => {
                self.flip(&mut rng);
                return self.cut();
            }
            Fault::Unstable => {
                let erased = vec![0xFF; self.erase_size];
                let mask = unstable_bits(
                    &self.data[range.clone()],
                    &erased,
                    injection.variant,
                    &mut rng,
                );
                self.complete_erase(range);
                self.set_marginal(start, &mask);
                return self.cut();
            }
            Fault::Torn | Fault::Bits | Fault::Worn => {}
        }
        let units = self.units();
        let order = self.order(injection);
        let before = self.data[range.clone()].to_vec();
        let reached = partial_erase(
            &mut self.data[range.clone()],
            injection.fault,
            injection.variant,
            units,
            order,
            &mut rng,
        );
        self.mark_after_erase(start + reached.start..start + reached.end);
        if injection.fault == Fault::Torn && !self.marginal.is_empty() {
            self.marginal[start + reached.start..start + reached.end].fill(0);
        }
        if !self.marginal.is_empty() {
            // The erase pulses give a changed bit a clean level again.
            let data = &self.data[range.clone()];
            for ((mask, a), b) in self.marginal[range].iter_mut().zip(&before).zip(data) {
                *mask &= !(a ^ b);
            }
        }
        if injection.fault == Fault::Worn {
            self.worn.push(block);
            return Err(self.worn_error());
        }
        self.cut()
    }

    fn complete_erase(&mut self, range: Range<usize>) {
        self.data[range.clone()].fill(0xFF);
        if !self.marginal.is_empty() {
            self.marginal[range.clone()].fill(0);
        }
        if !self.written.is_empty() {
            self.written[range.start / self.write_size..range.end / self.write_size].fill(false);
        }
    }

    fn flip(&mut self, rng: &mut Rng) {
        if let Some(index) = flip_bit(&mut self.data, rng) {
            if !self.marginal.is_empty() {
                self.marginal[index] = 0;
            }
        }
    }

    pub(crate) fn inject(&mut self, operation: usize, fault: Fault, variant: u32) {
        self.injection = Some(Injection {
            operation: self.trace.len().saturating_add(operation),
            fault,
            variant,
        });
    }

    /// Turns the power off and on.
    pub(crate) fn restart(&mut self) {
        self.powered.store(true, Ordering::Relaxed);
        self.met_worn = false;
        self.injection = None;
        self.calls = 0;
        self.trace.clear();
    }
}

/// FNV-1a, to see that two writes have the same data.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// A NOR flash in memory with erase blocks of `ERASE` bytes.
///
/// `READ`, `WRITE` and `ERASE` are the read, write and erase sizes in bytes.
/// An erase sets each bit of a block to 1. A write can only clear bits.
///
/// The type implements the blocking `embedded-storage` traits, and the
/// asynchronous ones with the `async` feature.
///
/// A write unit can be written again before its erase, as the
/// `MultiwriteNorFlash` trait permits. The `NorFlash` trait does not permit it.
/// Use [`write_once`](Self::write_once) to test code that must write each unit
/// only once. The type has the `MultiwriteNorFlash` trait in both cases.
///
/// ```
/// use brownout::{Fault, Flash};
/// use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
///
/// let mut flash = Flash::<1, 4, 256>::new(2);
/// flash.inject(2, Fault::Cut, 0);
/// flash.write(0, &[1, 2, 3, 4])?;
/// assert!(flash.write(4, &[5, 6, 7, 8]).is_err());
/// flash.power_cycle();
/// let mut bytes = [0; 8];
/// flash.read(0, &mut bytes)?;
/// assert_eq!(bytes, [1, 2, 3, 4, 255, 255, 255, 255]);
/// # Ok::<(), brownout::Error>(())
/// ```
#[derive(Clone, Debug)]
pub struct Flash<const READ: usize, const WRITE: usize, const ERASE: usize> {
    pub(crate) nor: Nor,
}

impl<const READ: usize, const WRITE: usize, const ERASE: usize> Flash<READ, WRITE, ERASE> {
    /// An erased flash of `blocks` erase blocks.
    ///
    /// The sizes are checked when the program is compiled: each must be more
    /// than 0, and `ERASE` must be a multiple of `READ` and of `WRITE`.
    ///
    /// # Panics
    ///
    /// If the capacity does not fit in 32 bits.
    #[must_use]
    pub fn new(blocks: usize) -> Self {
        const {
            assert!(READ > 0 && WRITE > 0 && ERASE > 0, "a size is 0");
            assert!(ERASE % READ == 0, "ERASE is not a multiple of READ");
            assert!(ERASE % WRITE == 0, "ERASE is not a multiple of WRITE");
        }
        Flash {
            nor: Nor::new(READ, WRITE, ERASE, blocks),
        }
    }

    /// Permits one write to each write unit between two erases, as flash with
    /// error correction codes does. A second write gives
    /// [`Error::WrittenTwice`]. A write that the power cuts also counts.
    ///
    /// After a cut erase, a unit that the erase reached and that reads as
    /// erased accepts a write. A unit that it did not reach stays as it was.
    ///
    /// Call it on an erased flash, before the first write.
    #[must_use]
    pub fn write_once(mut self) -> Self {
        self.nor.written = vec![false; self.nor.capacity() / WRITE];
        self
    }

    /// The content of the flash. Marginal bits show their stored value.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.nor.data
    }

    /// The content of the flash, to prepare or to damage it. A change here is
    /// not an operation.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.nor.data
    }

    /// Sets the seed of the random choices of the fault models.
    pub fn set_seed(&mut self, seed: u64) {
        self.nor.set_seed(seed);
    }

    /// Plans one fault at the `operation`-th write or erase from now, from 1.
    /// `variant` selects one of the states that the fault can give.
    ///
    /// Use it for a single test without a [`Runner`](crate::Runner).
    ///
    /// # Panics
    ///
    /// In a workload or a check of a runner, which plans its own faults.
    #[track_caller]
    pub fn inject(&mut self, operation: usize, fault: Fault, variant: u32) {
        assert!(
            !self.nor.managed,
            "the runner plans the faults: a workload or a check cannot call `inject`"
        );
        self.nor.inject(operation, fault, variant);
    }

    /// Turns the power off and on. A planned fault that did not occur is
    /// removed. Worn blocks and marginal bits stay.
    ///
    /// # Panics
    ///
    /// In a workload or a check of a runner. To simulate a restart there, drop
    /// the store and open it again.
    #[track_caller]
    pub fn power_cycle(&mut self) {
        assert!(
            !self.nor.managed,
            "the runner controls the power: a workload or a check cannot call `power_cycle`"
        );
        self.nor.restart();
    }

    /// Reports whether the flash has power.
    #[must_use]
    pub fn is_powered(&self) -> bool {
        self.nor.is_powered()
    }

    /// The last fault that occurred. A second fault replaces the first one.
    #[must_use]
    pub fn fault(&self) -> Option<Fault> {
        self.nor.fault
    }

    /// The writes and erases since the last power cycle. A call that the flash
    /// refuses is not in the list, and no planned fault can hit it.
    #[must_use]
    pub fn operations(&self) -> Vec<Operation> {
        self.nor.trace.iter().map(|one| one.operation).collect()
    }

    /// The number of writes and erases since the last power cycle.
    #[must_use]
    pub fn operation_count(&self) -> usize {
        self.nor.trace.len()
    }

    /// Sets the number of calls between two power cycles after which each call
    /// fails with [`Error::Runaway`]. After twice that number, a call of a Rust
    /// trait panics, to stop a loop that ignores errors.
    pub fn set_operation_limit(&mut self, limit: u64) {
        self.nor.limit = limit;
    }

    /// Stops a program that ignores errors in an endless loop.
    fn stop_endless_loop<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        assert!(
            result.is_ok() || !self.nor.is_endless(),
            "the program ignores flash errors and does not end"
        );
        result
    }
}

impl<const R: usize, const W: usize, const E: usize> ErrorType for Flash<R, W, E> {
    type Error = Error;
}

impl<const R: usize, const W: usize, const E: usize> ReadNorFlash for Flash<R, W, E> {
    const READ_SIZE: usize = R;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Error> {
        let result = self.nor.read(offset, bytes);
        self.stop_endless_loop(result)
    }

    fn capacity(&self) -> usize {
        self.nor.capacity()
    }
}

impl<const R: usize, const W: usize, const E: usize> NorFlash for Flash<R, W, E> {
    const WRITE_SIZE: usize = W;
    const ERASE_SIZE: usize = E;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Error> {
        let result = self.nor.erase(from, to);
        self.stop_endless_loop(result)
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Error> {
        let result = self.nor.write(offset, bytes);
        self.stop_endless_loop(result)
    }
}

impl<const R: usize, const W: usize, const E: usize> MultiwriteNorFlash for Flash<R, W, E> {}
