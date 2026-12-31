//! The simulated flash on its own, without the runner.

use brownout::{Error, Fault, Flash, Operation};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

type Nor = Flash<1, 4, 64>;

fn read(flash: &mut Nor, offset: u32, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    flash.read(offset, &mut bytes).unwrap();
    bytes
}

/// Bytes that have 0 bits and 1 bits, so that each fault model has bits to change.
const PATTERN: [u8; 16] = [0x5A; 16];

#[test]
fn a_new_flash_reads_ones() {
    let mut flash = Nor::new(2);
    assert_eq!(flash.capacity(), 128);
    assert_eq!(read(&mut flash, 0, 128), vec![0xFF; 128]);
}

#[test]
fn a_write_only_clears_bits_and_an_erase_sets_them() {
    let mut flash = Nor::new(2);
    flash.write(0, &[0x0F; 4]).unwrap();
    flash.write(0, &[0x35; 4]).unwrap();
    assert_eq!(read(&mut flash, 0, 4), [0x05; 4]);
    flash.write(64, &[0; 4]).unwrap();
    flash.erase(0, 64).unwrap();
    assert_eq!(read(&mut flash, 0, 4), [0xFF; 4]);
    assert_eq!(read(&mut flash, 64, 4), [0; 4]);
}

#[test]
fn arguments_outside_the_geometry_are_refused() {
    let mut flash = Flash::<2, 4, 64>::new(2);
    let mut bytes = [0; 4];
    assert_eq!(flash.read(1, &mut bytes), Err(Error::NotAligned));
    assert_eq!(flash.read(0, &mut bytes[..3]), Err(Error::NotAligned));
    assert_eq!(flash.read(126, &mut bytes), Err(Error::OutOfBounds));
    assert_eq!(
        flash.read(u32::MAX - 1, &mut bytes),
        Err(Error::OutOfBounds)
    );
    assert_eq!(flash.write(2, &[0; 4]), Err(Error::NotAligned));
    assert_eq!(flash.write(0, &[0; 2]), Err(Error::NotAligned));
    assert_eq!(flash.write(128, &[0; 4]), Err(Error::OutOfBounds));
    assert_eq!(flash.erase(0, 32), Err(Error::NotAligned));
    assert_eq!(flash.erase(64, 0), Err(Error::OutOfBounds));
    assert_eq!(flash.erase(0, 192), Err(Error::OutOfBounds));
    assert_eq!(flash.operation_count(), 0);
}

#[test]
fn an_empty_write_or_erase_is_not_an_operation() {
    let mut flash = Nor::new(2);
    flash.write(128, &[]).unwrap();
    flash.erase(64, 64).unwrap();
    assert_eq!(flash.operation_count(), 0);
}

#[test]
fn each_erase_block_is_one_operation() {
    let mut flash = Nor::new(3);
    flash.write(0, &[0; 4]).unwrap();
    flash.erase(0, 192).unwrap();
    assert_eq!(flash.operation_count(), 4);
}

#[test]
fn a_write_once_flash_refuses_a_second_write() {
    let mut flash = Nor::new(1).write_once();
    flash.write(0, &[0xFF; 4]).unwrap();
    assert_eq!(flash.write(0, &[0; 4]), Err(Error::WrittenTwice));
    flash.write(4, &[0; 4]).unwrap();
    flash.erase(0, 64).unwrap();
    flash.write(0, &[0; 4]).unwrap();
}

#[test]
fn after_a_cut_nothing_changes_the_flash() {
    let mut flash = Nor::new(2);
    flash.inject(2, Fault::Cut, 0);
    flash.write(0, &[0; 4]).unwrap();
    assert_eq!(flash.write(4, &[0; 4]), Err(Error::NoPower));
    assert!(!flash.is_powered());
    let before = flash.bytes().to_vec();
    assert_eq!(flash.write(8, &[0; 4]), Err(Error::NoPower));
    assert_eq!(flash.erase(0, 64), Err(Error::NoPower));
    assert_eq!(flash.read(0, &mut [0; 4]), Err(Error::NoPower));
    assert_eq!(flash.bytes(), before);

    flash.power_cycle();
    assert!(flash.is_powered());
    assert_eq!(flash.fault(), Some(Fault::Cut));
    assert_eq!(read(&mut flash, 0, 8), [0, 0, 0, 0, 255, 255, 255, 255]);
}

/// Cuts a write of `PATTERN` at 0 and returns what the flash holds.
fn cut_write(fault: Fault, variant: u32, seed: u64) -> Vec<u8> {
    let mut flash = Nor::new(1);
    flash.set_seed(seed);
    flash.inject(1, fault, variant);
    assert!(flash.write(0, &PATTERN).is_err());
    flash.power_cycle();
    read(&mut flash, 0, 16)
}

#[test]
fn a_torn_write_is_a_prefix() {
    for variant in 0..6 {
        let bytes = cut_write(Fault::Torn, variant, 7);
        let done = bytes.iter().take_while(|&&byte| byte == 0x5A).count();
        assert!(done > 0 && done < 16, "variant {variant}: {bytes:02x?}");
        assert!(
            bytes[done..].iter().all(|&byte| byte == 0xFF),
            "{bytes:02x?}"
        );
    }
    assert_eq!(
        cut_write(Fault::Torn, 0, 7)
            .iter()
            .filter(|&&b| b == 0xFF)
            .count(),
        1
    );
    assert_eq!(
        cut_write(Fault::Torn, 1, 7)
            .iter()
            .filter(|&&b| b == 0xFF)
            .count(),
        15
    );
}

#[test]
fn a_write_with_partial_bits_clears_some_of_the_bits() {
    for variant in 0..6 {
        let bytes = cut_write(Fault::Bits, variant, 7);
        assert!(
            bytes.iter().all(|&byte| byte | 0x5A == byte),
            "{bytes:02x?}"
        );
        assert_ne!(bytes, PATTERN, "variant {variant} is complete");
        assert_ne!(bytes, [0xFF; 16], "variant {variant} did nothing");
    }
}

#[test]
fn the_same_seed_gives_the_same_flash() {
    assert_eq!(cut_write(Fault::Bits, 0, 1), cut_write(Fault::Bits, 0, 1));
    assert_ne!(cut_write(Fault::Bits, 0, 1), cut_write(Fault::Bits, 0, 2));
}

/// Writes zeros to a block, then cuts its erase.
fn cut_erase(fault: Fault, variant: u32) -> Vec<u8> {
    let mut flash = Nor::new(1);
    flash.write(0, &[0; 64]).unwrap();
    flash.inject(1, fault, variant);
    assert!(flash.erase(0, 64).is_err());
    flash.power_cycle();
    read(&mut flash, 0, 64)
}

#[test]
fn a_torn_erase_erases_one_contiguous_part() {
    let head_only = cut_erase(Fault::Torn, 0);
    assert_eq!(&head_only[..4], [0xFF; 4]);
    assert!(head_only[4..].iter().all(|&byte| byte == 0));
    let header_survives = cut_erase(Fault::Torn, 1);
    assert_eq!(&header_survives[..4], [0; 4]);
    assert!(header_survives[4..].iter().all(|&byte| byte == 0xFF));
    let start_programmed = cut_erase(Fault::Torn, 2);
    assert_eq!(start_programmed, [0; 64]);
    let tail_survives = cut_erase(Fault::Torn, 4);
    assert!(tail_survives[..60].iter().all(|&byte| byte == 0xFF));
    assert_eq!(&tail_survives[60..], [0; 4]);
}

#[test]
fn a_partial_erase_leaves_bytes_that_are_neither_old_nor_erased() {
    let bytes = cut_erase(Fault::Bits, 4);
    assert!(bytes.iter().any(|&byte| byte != 0 && byte != 0xFF));
}

#[test]
fn an_interrupted_erase_can_also_clear_bits() {
    // An erase first programs the block. A cut in that step leaves more zeros than before.
    let mut flash = Nor::new(1);
    flash.inject(1, Fault::Bits, 1);
    assert!(flash.erase(0, 64).is_err());
    flash.power_cycle();
    assert_ne!(read(&mut flash, 0, 64), [0xFF; 64]);
}

#[test]
fn unstable_bits_read_differently_until_the_block_is_erased() {
    let mut flash = Nor::new(1);
    flash.inject(1, Fault::Unstable, 2);
    assert!(flash.write(0, &PATTERN).is_err());
    flash.power_cycle();
    let first = read(&mut flash, 0, 16);
    assert!((0..20).any(|_| read(&mut flash, 0, 16) != first));
    assert!(
        first.iter().all(|&byte| byte | 0x5A == byte),
        "{first:02x?}"
    );

    flash.erase(0, 64).unwrap();
    for _ in 0..20 {
        assert_eq!(read(&mut flash, 0, 16), [0xFF; 16]);
    }
}

#[test]
fn a_write_of_zero_makes_an_unstable_bit_stable() {
    let mut flash = Nor::new(1);
    flash.inject(1, Fault::Unstable, 2);
    assert!(flash.write(0, &PATTERN).is_err());
    flash.power_cycle();
    flash.write(0, &[0; 16]).unwrap();
    for _ in 0..20 {
        assert_eq!(read(&mut flash, 0, 16), [0; 16]);
    }
}

#[test]
fn a_worn_block_fails_and_the_power_stays_on() {
    let mut flash = Nor::new(2);
    flash.write(0, &[0; 64]).unwrap();
    flash.inject(1, Fault::Worn, 4);
    assert_eq!(flash.erase(0, 64), Err(Error::Worn));
    assert!(flash.is_powered());
    let partial = read(&mut flash, 0, 64);
    assert!(partial != [0; 64] && partial != [0xFF; 64]);
    assert_eq!(flash.erase(0, 64), Err(Error::Worn));
    assert_eq!(read(&mut flash, 0, 64), partial);
    // Programming still works, so a store that ignores the erase error reads
    // its data mixed with the old content.
    flash.write(0, &[0; 4]).unwrap();
    assert_eq!(read(&mut flash, 0, 4), [0; 4]);
    flash.erase(64, 128).unwrap();
    flash.power_cycle();
    assert_eq!(flash.erase(0, 64), Err(Error::Worn));
}

#[test]
fn a_bit_flip_changes_one_programmed_bit() {
    let mut flash = Nor::new(1);
    flash.write(0, &PATTERN).unwrap();
    let before = flash.bytes().to_vec();
    flash.inject(1, Fault::BitFlip, 0);
    assert!(flash.write(16, &PATTERN).is_err());
    let flipped: u32 = before
        .iter()
        .zip(flash.bytes())
        .map(|(a, b)| (a ^ b).count_ones())
        .sum();
    assert_eq!(flipped, 1);
    assert_eq!(flash.bytes()[16..], before[16..]);
}

#[test]
fn a_cut_write_counts_as_written_on_a_write_once_flash() {
    let mut flash = Nor::new(1).write_once();
    flash.inject(1, Fault::Bits, 2);
    assert!(flash.write(0, &[0; 4]).is_err());
    flash.power_cycle();
    assert_eq!(flash.write(0, &[0; 4]), Err(Error::WrittenTwice));
}

#[test]
fn the_flash_records_the_operations() {
    let mut flash = Nor::new(2);
    flash.write(8, &[0xF0; 4]).unwrap();
    flash.erase(64, 128).unwrap();
    assert_eq!(
        flash.operations(),
        [
            Operation::Write {
                offset: 8,
                length: 4
            },
            Operation::Erase {
                offset: 64,
                length: 64
            }
        ]
    );
    assert_eq!(
        flash.operations()[0].to_string(),
        "write of 4 bytes at 0x0008"
    );
    assert_eq!(
        flash.operations()[1].to_string(),
        "erase of 64 bytes at 0x0040"
    );
}

#[test]
fn a_loop_that_does_not_end_is_stopped() {
    let mut flash = Nor::new(1);
    flash.set_operation_limit(100);
    let mut byte = [0];
    for _ in 0..100 {
        flash.read(0, &mut byte).unwrap();
    }
    assert_eq!(flash.read(0, &mut byte), Err(Error::Runaway));
    let endless = std::panic::catch_unwind(move || {
        loop {
            let _ = flash.read(0, &mut byte);
        }
    });
    assert!(endless.is_err());
}
