# brownout

brownout cuts the power at every write and erase of a simulated NOR flash, then runs your check.
Your storage library dies a few thousand times on your computer, before a customer does it once.

A brownout is a drop of the supply voltage. The lights dim, and the flash writes half a word and
calls it a day.

- **Flash**: a NOR flash in memory with the blocking and asynchronous `embedded-storage` traits,
  and `read`, `write` and `erase` callbacks for C code.
- **Faults**: a cut before an operation, a partial write, a partial erase, partial bits, unstable
  bits, worn blocks and bit flips.
- **Runner**: cuts each operation in turn, can cut the recovery too, runs the cases in parallel and
  reports the simplest failed case with a command that runs it again.

It is a test library for the computer. It uses `std`, and it needs no hardware.

## Install

The crate is not on crates.io. Add it as a development dependency from the repository:

```toml
[dev-dependencies]
brownout = { git = "https://github.com/AlixANNERAUD/brownout" }
# The traits of the flash, which the example imports.
embedded-storage = "0.3"
```

| Feature | Effect |
| --- | --- |
| `async` | The flash also has the `embedded-storage-async` traits. |
| `c` | `Flash::c_flash` gives the flash to C code. |

The minimum Rust version is 1.85.

## Example

This store appends records to one erase block. Each record holds a value and its complement, so a
half written record does not match. The test is the `Runner::new` part.

```rust
use brownout::{Changes, Error, Flash, Runner};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

/// Reads of 1 byte, writes of 4 bytes, erase blocks of 256 bytes.
type Nor = Flash<1, 4, 256>;

/// The last value of the store and the offset of the first blank record.
fn scan(flash: &mut Nor) -> Result<(Option<u32>, u32), Error> {
    let (mut last, mut blank) = (None, 0);
    for offset in (0..256).step_by(8) {
        let mut record = [0; 8];
        flash.read(offset, &mut record)?;
        if record != [0xFF; 8] {
            blank = offset + 8;
            let [value, complement] =
                [0, 4].map(|at| u32::from_le_bytes(record[at..at + 4].try_into().unwrap()));
            // A cut write leaves bits at 1. The two words then do not match.
            if value == !complement {
                last = Some(value);
            }
        }
    }
    Ok((last, blank))
}

fn store(flash: &mut Nor, value: u32) -> Result<(), Error> {
    let (_, blank) = scan(flash)?;
    let mut record = [0; 8];
    record[..4].copy_from_slice(&value.to_le_bytes());
    record[4..].copy_from_slice(&(!value).to_le_bytes());
    flash.write(blank, &record)
}

fn main() {
    Runner::new(Nor::new(1))
        .second_cut()
        .run(
            // The workload. The model of the content is the last value.
            |flash, changes: &mut Changes<Option<u32>>| {
                for value in 1..=10 {
                    changes.change(|last| *last = Some(value), || store(flash, value))?;
                }
                Ok::<(), Error>(())
            },
            // The check, after each power cut.
            |flash, changes| {
                changes.verify(scan(flash)?.0);
                // The store must accept a new value after the recovery.
                changes.change(|last| *last = Some(99), || store(flash, 99))
            },
        )
        .assert_ok();
}
```

## How a run works

The runner first runs the workload without a fault and records each write and erase. It then runs
one case for each operation, fault and variant. A case does these steps:

1. Run the workload on a copy of the flash, with the fault at one operation. After the fault, each
   flash call returns `Error::NoPower`.
2. Restore the power and run the check.
3. Restart and run the check again. A recovery that works only once fails here.

With `second_cut`, the runner also cuts the power during the first check, then restores it and
checks twice.

### The check

`Changes<S>` is the model of what the store must hold. `change` records one change and runs it.
`verify` accepts two states: all completed changes, with or without the interrupted change. You
choose `S`: an `Option` for one value, a `BTreeMap` for a key and value store, a `Vec` for a log.

The check must call `verify` before its first `change`: until then, the store can hold an
interrupted change or not. Record each write of the check with `change`, because the check runs
twice. A run fails when the workload records changes and the check never looks at them. The
workload follows the same rule after a change that failed: stop there, or call `verify`.

A panic with the power on fails the case, so `unwrap` and `assert` work. A panic after the cut does
not count: a real device does not run that code.

The workload and the check must do the same flash operations, with the same data, each time they
run on the same flash. Remove random numbers, times and the iteration order of a `HashMap` from
them and from the code that they test. They cannot call `Flash::power_cycle` or `Flash::inject`.
To simulate a restart, drop the store and open it again.

A run that has no case fails: for example, a workload that does not write.

### When a case fails

The report gives the simplest failed case: one cut before two cuts, an early operation before a
late one, a simple fault before a complex one. It shows the operation, the address and a command:

```text
BROWNOUT_CASE='my_test@0:7.bits.1' cargo test -- --exact my_test --nocapture
```

With `BROWNOUT_CASE`, the runner runs that case only. The default name in the string is the name of
the test. The second runner of a test gets `#2` after the name. A runner that the string does not
name runs all its cases, and its report says so. In a program that is not a test, set
`Runner::name`.

## Faults

| Fault | Default | What it leaves |
| --- | --- | --- |
| `Cut` | on | Nothing of the operation. |
| `Torn` | on | A write programs its first bytes only. An erase erases, or programs to 0, one contiguous part only. |
| `Bits` | on | A subset of the bits of the operation. An erase can leave all cells at 0, a few changed bits, or a random part of its bits. |
| `Unstable` | off | The complete operation, with bits that read at random. |
| `Worn` | off | An operation that fails after a part of it, then a block that no longer erases. The power stays on. |
| `BitFlip` | off | A cut, and one bit that changes. |

The models follow public descriptions of interrupted operations:

- An erase of NOR flash programs its cells to 0, erases them, then repairs cells that went too far.
  A cut in the first step leaves more zeros than before the erase (Renesas application note
  [AN500A, NOR Flash Memory Erase Operation](https://www.renesas.com/en/document/apn/nor-flash-memory-erase-operation),
  section 6.2).
- Interrupted operations fail in ways that are not intuitive. Cells can read correctly after the
  interruption and give errors later (Tseng, Grupp and Swanson,
  [Understanding the Impact of Power Loss on Flash Memory](https://cseweb.ucsd.edu/~swanson/papers/DAC2011PowerCut.pdf),
  2011). The paper measures NAND flash, not NOR flash.

Each fault has at most 5 variants for each operation by default. `Runner::variants` permits 64.

`Unstable` is off because a correct store can fail it: no store can trust a bit that changes after
the store read it.

With `Worn`, a call can return `Error::Worn` while the power is on. After such a call, each error
that the workload returns is accepted, because brownout cannot read the error type of your store.
The same is true for the check after `verify`. Use a panic for what must not happen.

An erase that stops after its first step matters. A record that checks itself with a complement can
accept a half erased block: the words that the erase reached read as ones, the others as zeros.

## Limits

- A partial operation has a very large number of possible states. brownout tries a few of them for
  each operation. A run that passes does not prove that the code is correct.
- Above the case limit (10 000 by default), the runner takes a sample. The report says how many
  cases it ran and how many there are. After a failure in a sample, it can run as many again.
- The default flash permits a second write to a write unit. The `NorFlash` trait does not permit
  it. Test with `Flash::write_once` if your code must write each unit once.
- A write of several units can have bits of a later unit without the bits of an earlier one.
- The models do not cover over-erased cells that disturb other blocks, data that fades with time,
  error correction codes, bus faults or the volatile cache of a device.
- A write clears bits and an erase sets them. NAND flash, files and disks are not modelled.
- A workload that loops without a flash call never ends. After the operation limit (1 000 000
  calls between two starts), each call fails. Rust code that ignores the errors panics at twice the
  limit. C code that ignores them does not stop: brownout prints one message.
- The workload and the check must not use threads of their own.
- A `Drop` implementation that panics while another panic unwinds stops the process. brownout
  prints the case first, but there is no report.

## Asynchronous code

With the `async` feature, the flash has the `embedded-storage-async` traits. Run the futures with
`brownout::block_on`, or with another executor. Each operation completes at once.

## C code

With the `c` feature, `Flash::c_flash` gives a structure with `read`, `write` and `erase`
callbacks. [`brownout.h`](crates/brownout/include/brownout.h) declares it. The test is written in
Rust and calls the C library. See [`crates/brownout-c-tests`](crates/brownout-c-tests) for a small
C store in a correct and a faulty form.

Set `Runner::threads` to 1 when the C code has global variables.

## Examples

- [`faulty_store`](crates/brownout/examples/faulty_store.rs): a store with a fault that a cut and a
  torn write do not show, and that partial bits find. Run it with
  `cargo run --release -p brownout --example faulty_store`.
- [`sequential-storage`](examples/sequential-storage): the queue of the `sequential-storage` crate
  under brownout. It needs Rust 1.87.
- [`brownout-c-tests`](crates/brownout-c-tests): a C library. Run it with
  `cargo test -p brownout-c-tests`.
- [`littlefs`](tools/littlefs): the littlefs file system, version 2.11.3, under a workload that
  writes, renames and removes files. Fetch the source first:
  `git clone --depth 1 --branch v2.11.3 https://github.com/littlefs-project/littlefs.git tools/littlefs/littlefs`,
  then `cargo test --release --manifest-path tools/littlefs/Cargo.toml`.

## Speed and memory

Measured on 2027-01-01 with rustc 1.101.0 on Linux, aarch64, 8 processors, release profile
(optimisation level 3), one thread, commit `9f783c4`. Other programs ran on the computer at the
same time (load average about 6). Two runs differed by 10 % or less.

| Workload | Flash | Cases in one run | Cases per second | Peak memory |
| --- | --- | --- | --- | --- |
| Corrected store of `faulty_store` | 256 B | 160 | 490 000 to 500 000 | 2.3 MB |
| The same with second cuts | 256 B | 2 720 | 580 000 to 590 000 | 3.2 MB |
| Faulty store of `faulty_store` | 256 B | 90 | 340 000 | 2.4 MB |
| `sequential-storage` queue | 1 KiB | 1 487 | 35 000 to 38 000 | 2.7 MB |
| The same with second cuts | 1 KiB | 10 000, sampled | 35 000 | 5.0 MB |

Peak memory is the largest resident memory of the whole process. About 1.9 MB of it is in use
before the first run. This command prints the numbers:

```sh
THREADS=1 cargo run --release --manifest-path tools/measure/Cargo.toml
```

## Design

[DESIGN.md](DESIGN.md) says why this crate exists, what it leaves out and why.

## License

MIT. See [LICENSE](LICENSE).
