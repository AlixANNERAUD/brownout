//! The name of one case and the replay string.

use core::fmt;
use core::str::FromStr;

use crate::fault::Fault;

/// One fault at one operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Step {
    /// Number of the write or erase, from 1.
    pub operation: usize,
    /// The fault.
    pub fault: Fault,
    /// Which of the states of the fault.
    pub variant: u32,
}

/// One case of a run: a fault in the workload, and optionally a second one in
/// the recovery that follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Case {
    /// The fault in the workload.
    pub cut: Step,
    /// The fault in the first recovery.
    pub then: Option<Step>,
}

impl Case {
    /// Smaller keys are simpler to examine.
    pub(crate) fn key(&self) -> (bool, Step, Option<Step>) {
        (self.then.is_some(), self.cut, self.then)
    }
}

/// The value of the `BROWNOUT_CASE` environment variable:
/// `<test name>@<seed>:<step>` or `<test name>@<seed>:<step>+<step>`, where a
/// step is `<operation>.<fault>.<variant>`.
///
/// ```
/// let replay: brownout::Replay = "tests::store@0:12.bits.1+3.cut.0".parse()?;
/// assert_eq!(replay.case.cut.operation, 12);
/// assert_eq!(replay.to_string(), "tests::store@0:12.bits.1+3.cut.0");
/// # Ok::<(), brownout::ParseReplayError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    /// Name of the runner that has this case.
    pub name: String,
    /// Seed of the run.
    pub seed: u64,
    /// The case.
    pub case: Case,
}

/// A replay string that does not have the form `<name>@<seed>:<steps>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseReplayError;

impl fmt::Display for ParseReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "expected <name>@<seed>:<operation>.<fault>.<variant>[+<operation>.<fault>.<variant>]",
        )
    }
}

impl std::error::Error for ParseReplayError {}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.operation, self.fault, self.variant)
    }
}

impl fmt::Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.cut)?;
        match self.then {
            Some(then) => write!(f, "+{then}"),
            None => Ok(()),
        }
    }
}

impl fmt::Display for Replay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}:{}", self.name, self.seed, self.case)
    }
}

/// Digits only: `str::parse` also accepts a sign.
fn number<T: FromStr>(text: &str) -> Result<T, ParseReplayError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ParseReplayError);
    }
    text.parse().map_err(|_| ParseReplayError)
}

impl FromStr for Step {
    type Err = ParseReplayError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.split('.');
        let (Some(operation), Some(fault), Some(variant), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ParseReplayError);
        };
        let operation = number(operation)?;
        if operation == 0 {
            return Err(ParseReplayError);
        }
        let fault = Fault::ALL
            .into_iter()
            .find(|one| one.name() == fault)
            .ok_or(ParseReplayError)?;
        Ok(Step {
            operation,
            fault,
            variant: number(variant)?,
        })
    }
}

impl FromStr for Replay {
    type Err = ParseReplayError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (name, rest) = text.rsplit_once('@').ok_or(ParseReplayError)?;
        let (seed, steps) = rest.split_once(':').ok_or(ParseReplayError)?;
        let (cut, then) = match steps.split_once('+') {
            Some((cut, then)) => (cut, Some(then.parse()?)),
            None => (steps, None),
        };
        Ok(Replay {
            name: name.to_owned(),
            seed: number(seed)?,
            case: Case {
                cut: cut.parse()?,
                then,
            },
        })
    }
}
