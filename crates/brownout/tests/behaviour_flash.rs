//! Fault models of the simulated flash that need their own checks.

use std::collections::BTreeSet;

use brownout::{Error, Fault, Flash};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

type Nor = Flash<1, 4, 64>;

fn differing_bits(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).map(|(a, b)| (a ^ b).count_ones()).sum()
}

#[test]
fn a_torn_write_can_stop_at_each_write_unit_boundary() {
    let mut lengths = BTreeSet::new();
    for seed in 0..20 {
        for variant in 0..5 {
            let mut flash = Nor::new(1);
            flash.set_seed(seed);
            flash.inject(1, Fault::Torn, variant);
            assert_eq!(flash.write(0, &[0; 16]), Err(Error::NoPower));
            lengths.insert(flash.bytes().iter().take_while(|&&byte| byte == 0).count());
        }
    }
    // The first byte, all but the last byte, and the boundaries between.
    assert_eq!(lengths, BTreeSet::from([1, 4, 8, 12, 15]));
}

#[test]
fn a_torn_erase_can_erase_or_program_starts_of_other_sizes() {
    let (mut erased, mut programmed) = (BTreeSet::new(), BTreeSet::new());
    for seed in 0..40 {
        for variant in 5..31 {
            let mut flash = Nor::new(1);
            flash.set_seed(seed);
            flash.write(0, &[0x0F; 64]).unwrap();
            flash.inject(1, Fault::Torn, variant);
            assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
            let first = flash.bytes()[0];
            let length = flash
                .bytes()
                .iter()
                .take_while(|&&byte| byte == first)
                .count();
            assert!(flash.bytes()[length..].iter().all(|&byte| byte == 0x0F));
            match first {
                0xFF => erased.insert(length),
                0x00 => programmed.insert(length),
                other => panic!("the first byte is {other:#04x}"),
            };
        }
    }
    // From 2 parts of 4 bytes to all parts but 2.
    let lengths: BTreeSet<usize> = (2..=14).map(|parts| parts * 4).collect();
    assert_eq!(erased, lengths);
    assert_eq!(programmed, lengths);
}

/// Cuts an erase of zeros with unstable bits and counts the bits that do not
/// always read as erased.
fn unstable_bits_of_an_erase(variant: u32) -> u32 {
    let mut flash = Nor::new(1);
    flash.write(0, &[0; 64]).unwrap();
    flash.inject(1, Fault::Unstable, variant);
    assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
    flash.power_cycle();
    assert_eq!(flash.bytes(), [0xFF; 64]);
    let mut seen = [0_u8; 64];
    for _ in 0..64 {
        let mut bytes = [0; 64];
        flash.read(0, &mut bytes).unwrap();
        for (seen, byte) in seen.iter_mut().zip(bytes) {
            *seen |= !byte;
        }
    }
    differing_bits(&seen, &[0; 64])
}

#[test]
fn an_interrupted_erase_can_leave_one_some_or_all_bits_unstable() {
    assert_eq!(unstable_bits_of_an_erase(0), 1);
    let some = unstable_bits_of_an_erase(1);
    assert!(some > 1 && some < 128, "{some}");
    assert_eq!(unstable_bits_of_an_erase(2), 512);
}

#[test]
fn a_worn_write_wears_the_block() {
    let mut flash = Nor::new(2);
    flash.inject(1, Fault::Worn, 0);
    assert_eq!(flash.write(0, &[0; 16]), Err(Error::Worn));
    assert!(flash.is_powered());
    assert_eq!(flash.erase(0, 64), Err(Error::Worn));
    assert_eq!(flash.erase(64, 128), Ok(()));
}

#[test]
fn a_bit_flip_at_an_erase_changes_one_bit_and_does_not_erase() {
    let mut flash = Nor::new(1);
    flash.write(0, &[0x5A; 16]).unwrap();
    let before = flash.bytes().to_vec();
    flash.inject(1, Fault::BitFlip, 0);
    assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
    assert_eq!(differing_bits(&before, flash.bytes()), 1);
}

#[test]
fn a_partial_erase_keeps_marginal_only_the_bits_that_it_did_not_change() {
    let mut flash = Nor::new(1);
    flash.inject(1, Fault::Unstable, 2);
    assert!(flash.write(0, &[0; 8]).is_err());
    flash.power_cycle();
    // This erases the first 4 bytes only.
    flash.inject(1, Fault::Torn, 0);
    assert!(flash.erase(0, 64).is_err());
    flash.power_cycle();
    let mut changed = false;
    for _ in 0..64 {
        let mut bytes = [0; 8];
        flash.read(0, &mut bytes).unwrap();
        assert_eq!(bytes[..4], [0xFF; 4]);
        changed |= bytes[4..] != [0; 4];
    }
    assert!(changed, "the other bits are not marginal any more");
}

#[test]
fn a_restart_starts_the_count_of_calls_again() {
    let mut flash = Nor::new(1);
    flash.set_operation_limit(2);
    let mut byte = [0];
    for _ in 0..3 {
        flash.power_cycle();
        assert_eq!(flash.read(0, &mut byte), Ok(()));
        assert_eq!(flash.read(0, &mut byte), Ok(()));
    }
    assert_eq!(flash.read(0, &mut byte), Err(Error::Runaway));
}
