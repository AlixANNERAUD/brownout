//! Measures the example workloads: cases, cases per second and peak memory.
//!
//! Run all workloads with one command, from the root of the repository:
//!
//! ```sh
//! cargo run --release --manifest-path tools/measure/Cargo.toml
//! ```
//!
//! Each workload runs in its own process, so that the peak memory belongs to
//! it. The name of a workload as argument runs that one only. The environment
//! variable `THREADS` sets the number of threads. The default is one for each
//! processor. The peak memory and the load average come from `/proc`, which
//! only Linux has. Other work on the computer changes the cases per second.

use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use brownout::{Report, Runner};

#[allow(dead_code, reason = "the example has its own `main`")]
#[path = "../../../crates/brownout/examples/faulty_store.rs"]
mod faulty_store;

/// The largest number of cases of one run.
const LIMIT: usize = 10_000;

/// A short workload runs again until this time passed.
const MINIMUM_TIME: Duration = Duration::from_secs(1);

struct Workload {
    name: &'static str,
    flash: fn() -> faulty_store::Nor,
    second_cut: bool,
    passes: bool,
    run: fn(&Runner<1, 4, 256>) -> Report,
}

fn store_flash() -> faulty_store::Nor {
    faulty_store::Nor::new(1)
}

fn corrected_store(runner: &Runner<1, 4, 256>) -> Report {
    faulty_store::test(runner.clone(), faulty_store::set)
}

fn faulty(runner: &Runner<1, 4, 256>) -> Report {
    faulty_store::test(runner.clone(), faulty_store::set_faulty)
}

const WORKLOADS: [Workload; 5] = [
    Workload {
        name: "store-corrected",
        flash: store_flash,
        second_cut: false,
        passes: true,
        run: corrected_store,
    },
    Workload {
        name: "store-corrected-second-cut",
        flash: store_flash,
        second_cut: true,
        passes: true,
        run: corrected_store,
    },
    Workload {
        name: "store-faulty",
        flash: store_flash,
        second_cut: false,
        passes: false,
        run: faulty,
    },
    Workload {
        name: "queue",
        flash: brownout_sequential_storage::flash,
        second_cut: false,
        passes: true,
        run: brownout_sequential_storage::queue,
    },
    Workload {
        name: "queue-second-cut",
        flash: brownout_sequential_storage::flash,
        second_cut: true,
        passes: true,
        run: brownout_sequential_storage::queue,
    },
];

/// The largest resident memory of this process until now.
fn peak_memory() -> String {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .map_or_else(|| "unknown".to_owned(), |value| value.trim().to_owned())
}

fn measure(workload: &Workload, threads: usize) {
    let mut runner = Runner::new((workload.flash)())
        .name(workload.name)
        .threads(threads)
        .limit(LIMIT);
    if workload.second_cut {
        runner = runner.second_cut();
    }

    let memory_before = peak_memory();
    let start = Instant::now();
    let mut runs = 0_u32;
    let mut cases = 0;
    let report = loop {
        let report = (workload.run)(&runner);
        runs += 1;
        cases += report.cases();
        if start.elapsed() >= MINIMUM_TIME {
            break report;
        }
    };
    let seconds = start.elapsed().as_secs_f64();
    assert_eq!(
        report.is_ok(),
        workload.passes,
        "unexpected result: {report}"
    );

    println!("\n== {} ==", workload.name);
    println!("{report}");
    println!(
        "  threads: {threads}, case limit: {LIMIT}, second cut: {}",
        if workload.second_cut { "yes" } else { "no" }
    );
    println!(
        "  cases in one run: {}, runs: {runs}, total time: {seconds:.2} s",
        report.cases()
    );
    println!("  cases per second: {:.0}", cases as f64 / seconds);
    println!(
        "  peak memory: {} (before the first run: {memory_before})",
        peak_memory()
    );
}

/// The mean number of tasks that wanted a processor in the last 1, 5 and 15
/// minutes.
fn load_average() -> String {
    let text = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let fields: Vec<&str> = text.split_whitespace().take(3).collect();
    fields.join(" ")
}

/// The first line that a command prints in the directory of this package.
fn output(program: &str, arguments: &[&str]) -> String {
    Command::new(program)
        .args(arguments)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| text.lines().next().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

fn main() {
    let processors = thread::available_parallelism().map_or(1, usize::from);
    let threads = match env::var("THREADS") {
        Ok(text) => text
            .parse()
            .ok()
            .filter(|&threads| threads > 0)
            .expect("THREADS is a number above 0"),
        Err(_) => processors,
    };

    if let Some(name) = env::args().nth(1) {
        let workload = WORKLOADS
            .iter()
            .find(|workload| workload.name == name)
            .expect("the name of a workload");
        measure(workload, threads);
        return;
    }

    println!(
        "system: {} {}, {processors} processors",
        env::consts::OS,
        env::consts::ARCH
    );
    println!("compiler in PATH: {}", output("rustc", &["--version"]));
    println!(
        "build: {}",
        if cfg!(debug_assertions) {
            "debug (use --release for numbers that mean something)"
        } else {
            "release"
        }
    );
    println!(
        "commit: {}",
        output("git", &["describe", "--always", "--dirty"])
    );
    println!(
        "Peak memory is VmHWM, the largest resident memory of the whole process: the program,\n\
         the library, the thread stacks, the memory allocator and all runs of the workload.\n\
         Cases per second is the cases of all runs divided by the total time."
    );

    println!("load average before: {}", load_average());

    let program = env::current_exe().expect("the path of this program");
    for workload in &WORKLOADS {
        let status = Command::new(&program)
            .arg(workload.name)
            // It would make a run replay one case only.
            .env_remove("BROWNOUT_CASE")
            .status()
            .expect("this program starts again");
        assert!(status.success(), "{} failed", workload.name);
    }
    println!("\nload average after: {}", load_average());
}
