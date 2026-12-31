//! The result of a run.

use core::fmt;

use crate::case::{Case, Replay};
use crate::fault::{Fault, Operation};

/// The part of a run in which a case failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Phase {
    /// The workload, with the power on.
    Workload,
    /// The interrupted recovery, when it failed with the power on. Only a
    /// replay string whose second fault keeps the power on leads here.
    Recovery,
    /// The check at the first start after the fault.
    Check,
    /// The check at the start after that one.
    SecondCheck,
    /// The runner could not run the case.
    Setup,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Workload => "the workload, with the power on",
            Phase::Recovery => "the interrupted recovery",
            Phase::Check => "the check, at the first start",
            Phase::SecondCheck => "the check, at the second start",
            Phase::Setup => "the runner",
        }
    }
}

/// The simplest case that failed.
#[derive(Clone, Debug)]
pub struct Failure {
    pub(crate) phase: Phase,
    pub(crate) message: String,
    pub(crate) case: Option<Case>,
    pub(crate) operation: Option<Operation>,
    pub(crate) recovery_operation: Option<Operation>,
    pub(crate) replay: Option<Replay>,
    /// The name of the test, when the run is in a test.
    pub(crate) test: Option<String>,
}

impl Failure {
    /// The case. There is none when the test fails without a fault.
    #[must_use]
    pub fn case(&self) -> Option<Case> {
        self.case
    }

    /// The write or erase of the workload that the fault hit.
    #[must_use]
    pub fn operation(&self) -> Option<Operation> {
        self.operation
    }

    /// The write or erase of the recovery that the second fault hit.
    #[must_use]
    pub fn recovery_operation(&self) -> Option<Operation> {
        self.recovery_operation
    }

    /// Where the case failed.
    #[must_use]
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The panic message or the error.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The value of `BROWNOUT_CASE` that runs this case again.
    #[must_use]
    pub fn replay(&self) -> Option<String> {
        self.replay.as_ref().map(ToString::to_string)
    }

    /// The shell command that runs this case again.
    #[must_use]
    pub fn command(&self) -> Option<String> {
        let value = quote(&self.replay()?);
        Some(match &self.test {
            Some(test) => format!(
                "BROWNOUT_CASE={value} cargo test -- --exact {} --nocapture",
                quote_if_needed(test)
            ),
            None => format!("BROWNOUT_CASE={value}, then run the same program again"),
        })
    }
}

/// A word for a POSIX shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn quote_if_needed(text: &str) -> String {
    let plain = text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == '-');
    if plain { text.to_owned() } else { quote(text) }
}

/// How many cases there were and how many ran.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Coverage {
    pub(crate) run: u64,
    pub(crate) possible: u64,
}

/// What a run did and what it did not do.
///
/// The `Display` form is the text to show. It never says that the store is
/// correct: the states of a partial operation are samples.
#[derive(Clone, Debug)]
#[must_use = "a report does not fail the test until `assert_ok`"]
pub struct Report {
    pub(crate) operations: usize,
    pub(crate) single: Coverage,
    /// `None` when second cuts did not run.
    pub(crate) double: Option<Coverage>,
    pub(crate) second_cut: bool,
    pub(crate) cut_operations: usize,
    pub(crate) failed: u64,
    pub(crate) failure: Option<Failure>,
    pub(crate) replayed: bool,
    /// A replay string named another run: that name and the name of this run.
    pub(crate) other_replay: Option<(String, String)>,
    /// The first cuts whose recoveries the second cuts come from.
    pub(crate) first_cuts: usize,
    /// Cases that did not run can be simpler than the failed one.
    pub(crate) maybe_not_simplest: bool,
    pub(crate) write_once: bool,
    pub(crate) faults: Vec<Fault>,
    pub(crate) variants: u32,
    pub(crate) limit: usize,
    pub(crate) seed: u64,
}

impl Report {
    /// Reports whether no case that ran failed.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.failure.is_none()
    }

    /// The simplest failed case.
    #[must_use]
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// The number of cases that failed.
    #[must_use]
    pub fn failed_cases(&self) -> u64 {
        self.failed
    }

    /// The number of writes and erases of the workload.
    #[must_use]
    pub fn operations(&self) -> usize {
        self.operations
    }

    /// The number of writes and erases of the workload that no case cut.
    #[must_use]
    pub fn uncut_operations(&self) -> usize {
        self.operations - self.cut_operations
    }

    /// The number of cases that ran.
    #[must_use]
    pub fn cases(&self) -> u64 {
        self.single.run + self.double.map_or(0, |double| double.run)
    }

    /// The number of cases that the faults and variants give. Second cuts
    /// count only when they ran.
    #[must_use]
    pub fn possible_cases(&self) -> u64 {
        self.single.possible + self.double.map_or(0, |double| double.possible)
    }

    /// Reports whether the limit left cases out.
    #[must_use]
    pub fn is_sampled(&self) -> bool {
        self.cases() < self.possible_cases()
    }

    /// Fails the test if a case failed. Shows the report in both results.
    ///
    /// # Panics
    ///
    /// If [`is_ok`](Self::is_ok) is false.
    #[track_caller]
    pub fn assert_ok(&self) {
        assert!(self.is_ok(), "{self}");
        eprintln!("{self}");
    }

    fn write_failure(&self, f: &mut fmt::Formatter<'_>, failure: &Failure) -> fmt::Result {
        match failure.case {
            Some(case) => {
                writeln!(
                    f,
                    "  simplest failed case{}: {} at operation {} of {}{}",
                    if self.maybe_not_simplest {
                        " that ran"
                    } else {
                        ""
                    },
                    case.cut.fault.name(),
                    case.cut.operation,
                    self.operations,
                    describe(failure.operation),
                )?;
                if let Some(then) = case.then {
                    writeln!(
                        f,
                        "  then, in the recovery: {} at operation {}{}",
                        then.fault.name(),
                        then.operation,
                        describe(failure.recovery_operation),
                    )?;
                }
            }
            None if failure.phase == Phase::Setup => {}
            None => writeln!(f, "  it fails without a power cut")?,
        }
        writeln!(f, "  failed in {}:", failure.phase.name())?;
        for line in failure.message.lines() {
            writeln!(f, "    {line}")?;
        }
        if let Some(command) = failure.command() {
            writeln!(f, "  run this case again:\n    {command}")?;
        }
        Ok(())
    }
}

fn describe(operation: Option<Operation>) -> String {
    operation.map_or_else(String::new, |operation| format!(", {operation}"))
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ran = self.cases();
        match (&self.failure, self.replayed) {
            (Some(_), true) => writeln!(f, "brownout: the replayed case FAILED")?,
            (None, true) => writeln!(f, "brownout: the replayed case passed. No other case ran.")?,
            (Some(_), false) if self.failed == 0 => writeln!(f, "brownout: FAILED")?,
            (Some(_), false) => writeln!(f, "brownout: FAILED, {} of {ran} cases", self.failed)?,
            (None, false) => writeln!(f, "brownout: {ran} cases passed")?,
        }
        if let Some(failure) = &self.failure {
            self.write_failure(f, failure)?;
        }
        if let Some((other, name)) = &self.other_replay {
            writeln!(
                f,
                "  the replay string names `{other}`, and this run is `{name}`: each case of this run ran"
            )?;
        }
        if self.replayed || self.operations == 0 || self.single.possible == 0 {
            return Ok(());
        }

        writeln!(f, "  workload: {} writes and erases", self.operations)?;
        let faults: Vec<&str> = self.faults.iter().map(|fault| fault.name()).collect();
        writeln!(
            f,
            "  faults: {}, at most {} variants each, seed {}",
            faults.join(", "),
            self.variants,
            self.seed
        )?;
        write_coverage(f, "single cuts", self.single, self.limit)?;
        if self.uncut_operations() > 0 {
            writeln!(
                f,
                "  NOT CUT: {} of {} operations",
                self.uncut_operations(),
                self.operations
            )?;
        }
        match self.double {
            Some(double) => {
                write_coverage(f, "second cuts", double, self.limit)?;
                writeln!(
                    f,
                    "  second cuts come from the recoveries of {} first cuts",
                    self.first_cuts
                )?;
            }
            None if self.second_cut => {
                writeln!(f, "  second cuts: not run, a single cut already fails")?;
            }
            None => writeln!(f, "  second cuts: off")?,
        }
        let absent: Vec<&str> = Fault::ALL
            .iter()
            .filter(|fault| !self.faults.contains(fault))
            .map(|fault| fault.name())
            .collect();
        write!(f, "  not covered: other partial states than these variants")?;
        if !absent.is_empty() {
            write!(f, ", the faults {}", absent.join(", "))?;
        }
        if !self.write_once {
            write!(f, ", a refused second write (see Flash::write_once)")?;
        }
        Ok(())
    }
}

fn write_coverage(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    coverage: Coverage,
    limit: usize,
) -> fmt::Result {
    let Coverage { run, possible } = coverage;
    if run < possible {
        writeln!(
            f,
            "  {name}: SAMPLED, {run} of {possible} cases (limit {limit})"
        )
    } else {
        writeln!(f, "  {name}: {run} of {possible} cases")
    }
}
