//! A reference model of the flash, and the input parts that the targets share.
//!
//! The model follows the documentation of `brownout`. It does not predict the
//! content that a fault leaves. It checks that the content is one that the
//! documentation permits, and then takes that content as its own.

use arbitrary::Arbitrary;
use brownout::{Error, Fault, Flash, Operation};

/// An offset or a length. Most values are near the flash.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub enum Place {
    /// A multiple of the unit of the call.
    Unit(u8),
    /// Any value up to a little past the end.
    Near(u16),
    /// Any value.
    Raw(u32),
}

impl Place {
    /// The value as an offset.
    pub fn offset(self, unit: usize, capacity: usize) -> u32 {
        match self {
            Place::Unit(count) => (usize::from(count) % (capacity / unit + 3) * unit) as u32,
            Place::Near(value) => (usize::from(value) % (capacity + 80)) as u32,
            Place::Raw(value) => value,
        }
    }

    /// The value as the length of a buffer that the target can allocate.
    pub fn length(self, unit: usize, capacity: usize) -> usize {
        match self {
            Place::Unit(count) => usize::from(count % 9) * unit,
            Place::Near(value) => usize::from(value) % (capacity + 80),
            Place::Raw(value) => value as usize % (2 * capacity + 80),
        }
    }
}

/// `length` bytes that repeat `pattern`.
pub fn pattern(pattern: &[u8], length: usize) -> Vec<u8> {
    match pattern {
        [] => vec![0; length],
        _ => pattern.iter().copied().cycle().take(length).collect(),
    }
}

/// What the documentation says about one write unit of a write-once flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    /// A write must accept it.
    Clean,
    /// An interrupted write covered it and changed no bit in it. The
    /// documentation does not say if this counts as a write.
    Unknown,
    /// A write must refuse it.
    Written,
}

/// The reference model.
pub struct Model {
    read_size: usize,
    write_size: usize,
    erase_size: usize,
    data: Vec<u8>,
    /// The bits that can read as 0 or as 1.
    marginal: Vec<u8>,
    /// Empty when a second write is permitted.
    units: Vec<Unit>,
    worn: Vec<bool>,
    powered: bool,
    calls: u64,
    limit: u64,
    operations: Vec<Operation>,
    planned: Option<(usize, Fault)>,
    fault: Option<Fault>,
}

/// Reports whether `found` is the start of `first` and then the end of
/// `second`, with the change at one of `at`.
fn is_split(
    found: &[u8],
    first: &[u8],
    second: &[u8],
    mut at: impl Iterator<Item = usize>,
) -> bool {
    at.any(|at| found[..at] == first[..at] && found[at..] == second[at..])
}

impl Model {
    /// An erased flash.
    pub fn new(
        read_size: usize,
        write_size: usize,
        erase_size: usize,
        blocks: usize,
        write_once: bool,
    ) -> Self {
        let capacity = blocks * erase_size;
        Model {
            read_size,
            write_size,
            erase_size,
            data: vec![0xFF; capacity],
            marginal: vec![0; capacity],
            units: match write_once {
                true => vec![Unit::Clean; capacity / write_size],
                false => Vec::new(),
            },
            worn: vec![false; blocks],
            powered: true,
            calls: 0,
            limit: 1_000_000,
            operations: Vec::new(),
            planned: None,
            fault: None,
        }
    }

    pub fn capacity(&self) -> usize {
        self.data.len()
    }

    pub fn is_powered(&self) -> bool {
        self.powered
    }

    pub fn inject(&mut self, operation: usize, fault: Fault) {
        self.planned = Some((self.operations.len().saturating_add(operation), fault));
    }

    pub fn power_cycle(&mut self) {
        self.powered = true;
        self.planned = None;
        self.calls = 0;
        self.operations.clear();
    }

    pub fn set_limit(&mut self, limit: u64) {
        self.limit = limit;
    }

    /// A change of the content that is not an operation.
    pub fn damage(&mut self, index: usize, value: u8) {
        self.data[index] = value;
    }

    /// Counts a call that a C callback refuses because of its length, and
    /// gives its error.
    pub fn refuse(&mut self) -> Error {
        self.begin().err().unwrap_or(Error::OutOfBounds)
    }

    /// Reports whether the next call is past twice the operation limit.
    pub fn next_call_is_endless(&self) -> bool {
        self.calls.saturating_add(1) > self.limit.saturating_mul(2)
    }

    /// Compares all that the flash shows with the model.
    pub fn compare<const R: usize, const W: usize, const E: usize>(&self, flash: &Flash<R, W, E>) {
        assert_eq!(flash.bytes(), self.data, "content");
        assert_eq!(flash.operations(), self.operations, "operations");
        assert_eq!(flash.operation_count(), self.operations.len());
        assert_eq!(flash.is_powered(), self.powered, "power");
        assert_eq!(flash.fault(), self.fault, "last fault");
    }

    fn begin(&mut self) -> Result<(), Error> {
        self.calls += 1;
        if !self.powered {
            Err(Error::NoPower)
        } else if self.calls > self.limit {
            Err(Error::Runaway)
        } else {
            Ok(())
        }
    }

    /// The errors that fit a range. Empty for a correct range.
    fn refusals(&self, offset: u32, length: usize, unit: usize) -> Vec<Error> {
        let mut errors = Vec::new();
        if u64::from(offset) + length as u64 > self.capacity() as u64 {
            errors.push(Error::OutOfBounds);
        }
        if !(offset as usize).is_multiple_of(unit) || !length.is_multiple_of(unit) {
            errors.push(Error::NotAligned);
        }
        errors
    }

    fn take_fault(&mut self) -> Option<Fault> {
        let (at, fault) = self.planned?;
        if at != self.operations.len() {
            return None;
        }
        self.planned = None;
        self.fault = Some(fault);
        Some(fault)
    }

    /// The status of a fault, and its effect on the power.
    fn fail(&mut self, fault: Fault) -> Error {
        if fault == Fault::Worn {
            Error::Worn
        } else {
            self.powered = false;
            Error::NoPower
        }
    }

    /// Checks one read. `before` is the buffer before the call and `found` is
    /// the buffer after it.
    pub fn read(&mut self, offset: u32, before: &[u8], found: &[u8], result: Result<(), Error>) {
        if let Err(error) = self.begin() {
            assert_eq!(result, Err(error), "read");
            assert_eq!(found, before, "a refused read changed the buffer");
            return;
        }
        let refusals = self.refusals(offset, found.len(), self.read_size);
        if !refusals.is_empty() {
            let error = result.expect_err("a wrong read passed");
            assert!(refusals.contains(&error), "read: {error:?}");
            assert_eq!(found, before, "a refused read changed the buffer");
            return;
        }
        assert_eq!(result, Ok(()), "read");
        let start = offset as usize;
        for (index, &byte) in found.iter().enumerate() {
            let stable = !self.marginal[start + index];
            assert_eq!(
                byte & stable,
                self.data[start + index] & stable,
                "read at {}",
                start + index
            );
        }
    }

    /// Checks that one bit of the flash changed, as the `BitFlip` fault says.
    fn flipped(&mut self, after: &[u8]) {
        let mut changed = 0;
        let programmed = self.data.iter().any(|&byte| byte != 0xFF);
        for (&old, &new) in self.data.iter().zip(after) {
            if old != new {
                changed += (old ^ new).count_ones();
                // One bit of a programmed byte changes.
                assert!(!programmed || old != 0xFF, "a flip in an erased byte");
            }
        }
        assert_eq!(changed, 1, "a bit flip changes one bit");
        self.data.copy_from_slice(after);
    }

    /// Checks one write. `after` is the content of the flash after the call.
    pub fn write(&mut self, offset: u32, bytes: &[u8], result: Result<(), Error>, after: &[u8]) {
        let outcome = self.expect_write(offset, bytes, result, after);
        if let Some(expected) = outcome {
            assert_eq!(result, expected, "write");
        }
        assert_eq!(after, self.data, "content after a write");
    }

    /// Changes the model. Returns the result that the call must give, or
    /// `None` when this function checked it.
    fn expect_write(
        &mut self,
        offset: u32,
        bytes: &[u8],
        result: Result<(), Error>,
        after: &[u8],
    ) -> Option<Result<(), Error>> {
        if let Err(error) = self.begin() {
            return Some(Err(error));
        }
        let refusals = self.refusals(offset, bytes.len(), self.write_size);
        if !refusals.is_empty() {
            let error = result.expect_err("a wrong write passed");
            assert!(refusals.contains(&error), "write: {error:?}");
            return None;
        }
        if bytes.is_empty() {
            return Some(Ok(()));
        }
        let start = offset as usize;
        let range = start..start + bytes.len();
        let units = start / self.write_size..range.end / self.write_size;
        if !self.units.is_empty() {
            let units = &self.units[units.clone()];
            if units.contains(&Unit::Written) {
                return Some(Err(Error::WrittenTwice));
            }
            if units.contains(&Unit::Unknown) && result == Err(Error::WrittenTwice) {
                return None;
            }
        }
        self.operations.push(Operation::Write {
            offset,
            length: bytes.len() as u32,
        });
        let old = self.data[range.clone()].to_vec();
        let target: Vec<u8> = old.iter().zip(bytes).map(|(a, b)| a & b).collect();
        let Some(fault) = self.take_fault() else {
            self.data[range.clone()].copy_from_slice(&target);
            for (mask, &byte) in self.marginal[range].iter_mut().zip(bytes) {
                *mask &= byte;
            }
            if !self.units.is_empty() {
                self.units[units].fill(Unit::Written);
            }
            return Some(Ok(()));
        };
        let error = self.fail(fault);
        match fault {
            Fault::Cut => {}
            Fault::BitFlip => self.flipped(after),
            Fault::Unstable => {
                self.data[range.clone()].copy_from_slice(&target);
                for (index, mask) in self.marginal[range].iter_mut().enumerate() {
                    *mask = (*mask & bytes[index]) | (old[index] ^ target[index]);
                }
                if !self.units.is_empty() {
                    self.units[units].fill(Unit::Written);
                }
            }
            _ => {
                let found = &after[range.clone()];
                if fault == Fault::Torn {
                    assert!(
                        is_split(found, &target, &old, 0..old.len()),
                        "a torn write does the first bytes only: {old:?} {target:?} {found:?}"
                    );
                } else {
                    for ((&new, &a), &b) in found.iter().zip(&old).zip(&target) {
                        assert_eq!((new ^ a) & !(a ^ b), 0, "a bit that is not in the write");
                    }
                }
                self.data[range.clone()].copy_from_slice(found);
                if !self.units.is_empty() {
                    let size = self.write_size;
                    for ((unit, old), new) in self.units[units]
                        .iter_mut()
                        .zip(old.chunks(size))
                        .zip(found.chunks(size))
                    {
                        *unit = if old == new {
                            Unit::Unknown
                        } else {
                            Unit::Written
                        };
                    }
                }
                if fault == Fault::Worn {
                    let size = self.erase_size;
                    self.worn[start / size..range.end.div_ceil(size)].fill(true);
                }
            }
        }
        Some(Err(error))
    }

    /// Checks one erase. `after` is the content of the flash after the call.
    pub fn erase(&mut self, from: u32, to: u32, result: Result<(), Error>, after: &[u8]) {
        let outcome = self.expect_erase(from, to, result, after);
        if let Some(expected) = outcome {
            assert_eq!(result, expected, "erase");
        }
        assert_eq!(after, self.data, "content after an erase");
    }

    fn expect_erase(
        &mut self,
        from: u32,
        to: u32,
        result: Result<(), Error>,
        after: &[u8],
    ) -> Option<Result<(), Error>> {
        if let Err(error) = self.begin() {
            return Some(Err(error));
        }
        let size = self.erase_size;
        let mut refusals = Vec::new();
        if to < from || to as usize > self.capacity() {
            refusals.push(Error::OutOfBounds);
        }
        if !(from as usize).is_multiple_of(size) || !(to as usize).is_multiple_of(size) {
            refusals.push(Error::NotAligned);
        }
        if !refusals.is_empty() {
            let error = result.expect_err("a wrong erase passed");
            assert!(refusals.contains(&error), "erase: {error:?}");
            return None;
        }
        for (index, block) in (from as usize / size..to as usize / size).enumerate() {
            // Each block counts against the operation limit.
            if index > 0
                && let Err(error) = self.begin()
            {
                return Some(Err(error));
            }
            if self.worn[block] {
                return Some(Err(Error::Worn));
            }
            let range = block * size..(block + 1) * size;
            self.operations.push(Operation::Erase {
                offset: range.start as u32,
                length: size as u32,
            });
            let old = self.data[range.clone()].to_vec();
            let erased = vec![0xFF; size];
            let Some(fault) = self.take_fault() else {
                self.data[range.clone()].fill(0xFF);
                self.marginal[range.clone()].fill(0);
                self.clean(range);
                continue;
            };
            let error = self.fail(fault);
            match fault {
                Fault::Cut => {}
                Fault::BitFlip => self.flipped(after),
                Fault::Unstable => {
                    self.data[range.clone()].fill(0xFF);
                    for (mask, &byte) in self.marginal[range.clone()].iter_mut().zip(&old) {
                        *mask = !byte;
                    }
                    self.clean(range);
                }
                _ => {
                    let found = &after[range.clone()];
                    if fault == Fault::Torn {
                        // One step of the erase, ones or zeros, did the first
                        // or the last part only.
                        let zeros = vec![0; size];
                        assert!(
                            [&erased, &zeros].into_iter().any(|step| {
                                is_split(found, step, &old, 0..size)
                                    || is_split(found, &old, step, 0..=size)
                            }),
                            "a torn erase does the first or the last part only: {old:?} {found:?}"
                        );
                    }
                    self.data[range.clone()].copy_from_slice(found);
                    self.units_after_cut_erase(range, &old);
                    if fault == Fault::Worn {
                        self.worn[block] = true;
                    }
                }
            }
            return Some(Err(error));
        }
        Some(Ok(()))
    }

    /// After a cut erase, a unit that reads as erased accepts a write. The
    /// documentation says nothing about a unit that the erase did not change,
    /// or that does not read as erased.
    fn units_after_cut_erase(&mut self, range: core::ops::Range<usize>, old: &[u8]) {
        if self.units.is_empty() {
            return;
        }
        let size = self.write_size;
        let found = self.data[range.clone()].chunks(size);
        let units = &mut self.units[range.start / size..range.end / size];
        for ((unit, old), new) in units.iter_mut().zip(old.chunks(size)).zip(found) {
            let erased = new.iter().all(|&byte| byte == 0xFF);
            *unit = match (erased, old != new, *unit) {
                (true, true, _) | (true, false, Unit::Clean) => Unit::Clean,
                (false, _, Unit::Written) => Unit::Written,
                _ => Unit::Unknown,
            };
        }
    }

    fn clean(&mut self, range: core::ops::Range<usize>) {
        if !self.units.is_empty() {
            let size = self.write_size;
            self.units[range.start / size..range.end / size].fill(Unit::Clean);
        }
    }
}

/// The variant of a fault. The runner uses small numbers, so most values are
/// small.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub enum Variant {
    Small(u8),
    Any(u32),
}

/// The calls on a flash that are not flash operations.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub enum Control {
    Inject {
        operation: u8,
        fault: u8,
        variant: Variant,
    },
    PowerCycle,
    Limit(u8),
    Seed(u64),
    Damage {
        at: u16,
        value: u8,
    },
}

impl Control {
    /// Does the call on the flash and on the model.
    pub fn apply<const R: usize, const W: usize, const E: usize>(
        self,
        flash: &mut Flash<R, W, E>,
        model: &mut Model,
    ) {
        match self {
            Control::Inject {
                operation,
                fault,
                variant,
            } => {
                let operation = match operation {
                    u8::MAX => usize::MAX,
                    _ => usize::from(operation % 6),
                };
                let variant = match variant {
                    Variant::Small(value) => u32::from(value % 16),
                    Variant::Any(value) => value,
                };
                let fault = Fault::ALL[usize::from(fault) % Fault::ALL.len()];
                flash.inject(operation, fault, variant);
                model.inject(operation, fault);
            }
            Control::PowerCycle => {
                flash.power_cycle();
                model.power_cycle();
            }
            Control::Limit(limit) => {
                flash.set_operation_limit(u64::from(limit));
                model.set_limit(u64::from(limit));
            }
            Control::Seed(seed) => flash.set_seed(seed),
            Control::Damage { at, value } => {
                if model.capacity() > 0 {
                    let at = usize::from(at) % model.capacity();
                    flash.bytes_mut()[at] = value;
                    model.damage(at, value);
                }
            }
        }
    }
}

/// Calls `$run` with the geometry that `$selector` selects.
#[macro_export]
macro_rules! with_geometry {
    ($selector:expr, $run:ident($($argument:expr),*)) => {
        match $selector % 8 {
            0 => $run::<1, 4, 256>($($argument),*),
            1 => $run::<1, 4, 64>($($argument),*),
            2 => $run::<1, 1, 16>($($argument),*),
            3 => $run::<4, 8, 64>($($argument),*),
            4 => $run::<3, 5, 45>($($argument),*),
            5 => $run::<2, 6, 30>($($argument),*),
            6 => $run::<16, 16, 16>($($argument),*),
            _ => $run::<1, 1, 1>($($argument),*),
        }
    };
}
