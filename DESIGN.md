# Design of brownout

brownout is a test library. It runs a workload on a simulated NOR flash, cuts the power at each
write and erase, starts again, and runs a check. It runs on a computer and uses `std`.

## Why a new library

- The `embedded-storage-inmemory` and `embedded-storage-file` crates simulate NOR flash without faults.
- The mock flash in `sequential-storage` cuts power only after a number of bytes. It is made for that crate.
- `flashflip` has test pages with power cuts, for its own two-page interface.
- [`outage`](https://docs.rs/outage) cuts power under code that uses **files**: it replaces `std::fs`
  or records a real file system, and it models lost and reordered writes. It does not model NOR
  flash or the `embedded-storage` traits. brownout models **flash**: erase blocks, bits that only
  go from 1 to 0, and half-done operations. It has no files and no volatile cache.

## Public interface

```rust
type Nor = Flash<1, 4, 256>; // read, write and erase sizes in bytes

Runner::new(Nor::new(4)) // 4 erase blocks
    .run(
        |flash, changes| {
            let mut store = Store::open(flash).unwrap();
            for value in 1..=20 {
                changes.change(|state| *state = Some(value), || store.set(value)).unwrap();
            }
        },
        |flash, changes| {
            let mut store = Store::open(flash).unwrap();
            changes.verify(store.get().unwrap());
        },
    )
    .assert_ok();
```

- `Flash<R, W, E>` implements the blocking `embedded-storage` traits, and the async traits with
  the `async` feature. Constant sizes are const generics, as the traits need constants.
- `Changes<S>` holds the state that the store must have. `change` records one change. `verify`
  accepts the state with all completed changes, with or without the interrupted change.
- `Runner` sets the faults, the number of variants, the second cut, the case limit, the seed and
  the number of threads. It returns a `Report`.
- The `c` feature gives C code the same flash as `read`, `write` and `erase` callbacks. The
  callback structure carries the sizes at run time.

## Decisions

- **A cut stops the program.** After a cut, each operation returns an error. Nothing that runs
  later counts, a panic included: a real device does not run that code. The flash does not change.
  A dropped future is the same case for the flash, so async code needs no separate model.
- **A case is a value**: operation number, fault and variant, with an optional second set for the
  recovery. It is a pure function of the seed, so `BROWNOUT_CASE` can run one case again.
- **The check runs twice**, with a restart between the two runs. This finds a recovery that
  works once, and bits that read differently. The runner controls the power and the faults: a
  workload or a check that tries to do so fails.
- **A run that tested nothing fails**, for example with faults that give no case.
- **Faults.** On by default: `Cut` (before the operation), `Torn` (a contiguous part is done) and
  `Bits` (a subset of bits is done). An erase first programs its cells to 0. Its `Bits` states
  include all cells at 0 and a few changed bits, not only random halves. Off by
  default: `Unstable` (bits that read differently), `Worn` (a block fails), `BitFlip`.
- **Limit and sample.** Above the limit, the runner takes an even, seeded sample. The report
  always says what it did not run. No report says that coverage is complete: partial states are
  samples of a very large set.
- **Smallest failure.** The runner prefers one cut to two, then an early operation, then a
  simple fault. After a failure with one cut in a sampled run, it also runs smaller cases that
  it left out, up to the limit. When smaller cases did not run, the report says so.

## Left out

- Files, disks, NAND pages and bad block tables: `outage` covers files; NAND needs another model.
- Over-erased bits that disturb other blocks, data that fades with time, ECC read errors and
  bus faults. These depend on the part.
- Cancellation of a future while the power stays on. It is a property of the program, not of a cut.
- Threads inside the workload. The runner needs the same operations in each run.
- A C runner. The test is written in Rust and calls the C library.
