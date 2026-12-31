//! A failed case runs again: the variable, the seed and the shell command.

use std::env;
use std::process::Command;
use std::sync::Mutex;

use brownout::{Changes, Error, Fault, Flash, Report, Runner};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};

type Nor = Flash<1, 4, 64>;

/// Writes zeros. The check refuses a partial write and returns what it saw.
fn partial_states(runner: Runner<1, 4, 64>) -> (Report, Vec<[u8; 16]>) {
    let seen = Mutex::new(Vec::new());
    let report = runner.faults(&[Fault::Bits]).variants(1).threads(1).run(
        |flash, _: &mut Changes<()>| flash.write(0, &[0; 16]),
        |flash, _| {
            let mut bytes = [0; 16];
            flash.read(0, &mut bytes).map_err(|_| "no read")?;
            if bytes == [0; 16] {
                return Ok(());
            }
            seen.lock().unwrap().push(bytes);
            Err("partial")
        },
    );
    (report, seen.into_inner().unwrap())
}

/// The same partial write on a flash without a runner.
fn partial_write(seed: u64) -> [u8; 16] {
    let mut flash = Nor::new(1);
    flash.set_seed(seed);
    flash.inject(1, Fault::Bits, 0);
    assert_eq!(flash.write(0, &[0; 16]), Err(Error::NoPower));
    flash.bytes()[..16].try_into().unwrap()
}

#[test]
fn the_seed_of_the_runner_selects_the_states() {
    assert_ne!(partial_write(0), partial_write(7));
    let (report, seen) = partial_states(Runner::new(Nor::new(1)).seed(7).name("x"));
    assert_eq!(seen, [partial_write(7)], "{report}");
    assert_eq!(report.failure().unwrap().replay().unwrap(), "x@7:1.bits.0");
}

#[test]
fn the_seed_of_the_replay_string_selects_the_states() {
    let runner = Runner::new(Nor::new(1)).name("x").replay("x@7:1.bits.0");
    let (report, seen) = partial_states(runner);
    assert_eq!(seen, [partial_write(7)], "{report}");
    assert_eq!(report.failure().unwrap().replay().unwrap(), "x@7:1.bits.0");
}

#[test]
fn the_environment_variable_selects_one_case() {
    const NAME: &str = "the_environment_variable_selects_one_case";
    const CHILD: &str = "BROWNOUT_BEHAVIOUR_CHILD";
    if env::var_os(CHILD).is_some() {
        let report = Runner::new(Nor::new(1)).run(
            |flash, _: &mut Changes<()>| flash.write(0, &[0; 16]),
            |_, _| (),
        );
        assert_eq!(report.cases(), 1, "{report}");
        return;
    }
    // Other tests share this process, so only a child gets the variable.
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture"])
        .env(CHILD, "1")
        .env("BROWNOUT_CASE", format!("{NAME}@0:1.cut.0"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}\n{errors}"
    );
}

#[cfg(unix)]
#[test]
fn a_shell_reads_the_command_as_it_was_meant() {
    // The runner takes the test name from the thread.
    const TEST: &str = "a test's name; $HOME `echo no` \"*\"";
    let report = std::thread::Builder::new()
        .name(TEST.to_owned())
        .spawn(|| partial_states(Runner::new(Nor::new(1)).name("it's $(echo no) \\ *")).0)
        .unwrap()
        .join()
        .unwrap();
    let failure = report.failure().unwrap();
    // A shell function takes the place of cargo and prints what it got.
    let script = format!(
        "cargo() {{ printf '%s\\n' \"$BROWNOUT_CASE\" \"$@\"; }}\n{}",
        failure.command().unwrap()
    );
    let output = Command::new("sh").args(["-c", &script]).output().unwrap();
    assert!(output.status.success(), "{script}");
    let replay = failure.replay().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [&replay, "test", "--", "--exact", TEST, "--nocapture"],
    );
}

#[test]
fn the_report_says_that_the_variable_names_another_run() {
    const NAME: &str = "the_report_says_that_the_variable_names_another_run";
    const CHILD: &str = "BROWNOUT_BEHAVIOUR_CHILD";
    if env::var_os(CHILD).is_some() {
        let report = Runner::new(Nor::new(1)).run(
            |flash, _: &mut Changes<()>| flash.write(0, &[0; 16]),
            |_, _| (),
        );
        assert!(report.cases() > 1, "{report}");
        println!("{report}");
        return;
    }
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture"])
        .env(CHILD, "1")
        .env("BROWNOUT_CASE", "a_typo@0:1.cut.0")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("names `a_typo`") && text.contains(NAME),
        "{text}"
    );
}
