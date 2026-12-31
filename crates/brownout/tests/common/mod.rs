//! Small stores for the tests. Each one has exactly one weakness, or none.

#![allow(dead_code, reason = "each test program uses a part of this module")]

use brownout::{Changes, Error, Flash};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

pub type Nor = Flash<1, 4, 64>;

const RECORD: usize = 8;
const SLOTS: usize = 64 / RECORD;

/// The values that [`set_values`] writes.
pub const VALUES: u16 = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Weakness {
    /// Correct with each fault except unstable bits and bit flips.
    None,
    /// As `None`, and it writes a fresh copy of the value at each start. This
    /// also survives unstable bits.
    Scrubs,
    /// It does not check a record: a half written one is a value.
    NoCheck,
    /// It checks a marker at the end of the record, written with the record.
    TrailingMarker,
    /// It reads only the first word of a block to know that it is erased.
    BlankCheckOfOneWord,
    /// It ignores the result of an erase.
    IgnoresEraseError,
    /// It repairs a half written record by erasing the only copy.
    RepairsInPlace,
    /// It takes each record with a good complement, also one that no write
    /// makes.
    TrustsComplement,
}

/// A log of one value in two erase blocks. A record is a sequence number, the
/// value and the complement of both. A write that stops in the middle cannot
/// give a valid record.
pub struct Store<'a> {
    flash: &'a mut Nor,
    weakness: Weakness,
    sequence: u16,
    value: u16,
    block: usize,
    next: usize,
}

impl<'a> Store<'a> {
    pub fn open(flash: &'a mut Nor, weakness: Weakness) -> Result<Self, Error> {
        let mut best: Option<(u16, u16, usize)> = None;
        let mut used = [0; 2];
        let mut damaged = [false; 2];
        for block in 0..2 {
            for slot in 0..SLOTS {
                let mut record = [0; RECORD];
                flash.read((block * 64 + slot * RECORD) as u32, &mut record)?;
                if record == [0xFF; RECORD] {
                    continue;
                }
                used[block] = slot + 1;
                let sequence = u16::from_le_bytes([record[0], record[1]]);
                let value = u16::from_le_bytes([record[2], record[3]]);
                let valid = match weakness {
                    Weakness::NoCheck => sequence != 0xFFFF,
                    Weakness::TrailingMarker => sequence != 0xFFFF && record[4] == 0,
                    Weakness::TrustsComplement => (0..4).all(|i| record[i] == !record[i + 4]),
                    // A half erased record can have a good complement: the
                    // erase first sets all cells to 0, then sets words to 1.
                    // No write makes these two sequence numbers.
                    _ => {
                        sequence != 0
                            && sequence != 0xFFFF
                            && (0..4).all(|i| record[i] == !record[i + 4])
                    }
                };
                if !valid {
                    damaged[block] = true;
                } else if best.is_none_or(|(newest, _, _)| sequence >= newest) {
                    best = Some((sequence, value, block));
                }
            }
        }
        let (sequence, value, block) = best.unwrap_or((0, 0, 0));
        let mut store = Store {
            flash,
            weakness,
            sequence,
            value,
            block,
            next: used[block],
        };
        match weakness {
            Weakness::Scrubs => {
                // Newer than a record that this start could not read.
                store.sequence += 1;
                store.append(value)?;
            }
            Weakness::RepairsInPlace if damaged[block] => {
                store
                    .flash
                    .erase(block as u32 * 64, block as u32 * 64 + 64)?;
                store.next = 0;
                store.append(value)?;
            }
            _ => {}
        }
        Ok(store)
    }

    pub fn get(&self) -> Option<u16> {
        (self.value != 0).then_some(self.value)
    }

    pub fn set(&mut self, value: u16) -> Result<(), Error> {
        self.append(value)
    }

    fn append(&mut self, value: u16) -> Result<(), Error> {
        if self.next >= SLOTS {
            let other = 1 - self.block;
            let start = other as u32 * 64;
            let mut word = [0; 4];
            self.flash.read(start, &mut word)?;
            match self.weakness {
                Weakness::BlankCheckOfOneWord if word == [0xFF; 4] => {}
                Weakness::IgnoresEraseError => {
                    let _ = self.flash.erase(start, start + 64);
                }
                _ => self.flash.erase(start, start + 64)?,
            }
            self.block = other;
            self.next = 0;
        }
        let sequence = self.sequence + 1;
        let mut record = [0xFF; RECORD];
        record[..2].copy_from_slice(&sequence.to_le_bytes());
        record[2..4].copy_from_slice(&value.to_le_bytes());
        match self.weakness {
            Weakness::NoCheck => {}
            Weakness::TrailingMarker => record[4] = 0,
            _ => {
                for i in 0..4 {
                    record[i + 4] = !record[i];
                }
            }
        }
        self.flash
            .write((self.block * 64 + self.next * RECORD) as u32, &record)?;
        self.sequence = sequence;
        self.value = value;
        self.next += 1;
        Ok(())
    }
}

/// Writes the values 1 to [`VALUES`].
pub fn set_values(
    flash: &mut Nor,
    changes: &mut Changes<Option<u16>>,
    weakness: Weakness,
) -> Result<(), Error> {
    let mut store = Store::open(flash, weakness)?;
    for value in 1..=VALUES {
        changes.change(|state| *state = Some(value), || store.set(value))?;
    }
    Ok(())
}

/// Checks the value, then writes a new one: a recovery must leave a store that
/// still works.
pub fn check_value(
    flash: &mut Nor,
    changes: &mut Changes<Option<u16>>,
    weakness: Weakness,
) -> Result<(), Error> {
    let mut store = Store::open(flash, weakness)?;
    changes.verify(store.get());
    changes.change(|state| *state = Some(100), || store.set(100))
}
