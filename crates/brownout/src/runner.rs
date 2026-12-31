//! Runs a workload once for each case and checks the result.

use core::fmt::Debug;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::case::{Case, Replay, Step};
use crate::changes::Changes;
use crate::fault::{Fault, Operation, Traced, Units, variants};
use crate::flash::{DEFAULT_OPERATION_LIMIT, Flash};
use crate::panic::{catch, set_case};
use crate::report::{Coverage, Failure, Phase, Report};
use crate::rng::spread;

/// The environment variable that selects one case.
const VARIABLE: &str = "BROWNOUT_CASE";

/// The largest number of variants of one fault at one operation.
const MOST_VARIANTS: u32 = 64;

thread_local! {
    /// The number of runs without a name in this thread.
    static UNNAMED: Cell<u32> = const { Cell::new(0) };
}

/// A name without the number of the run.
fn base(name: &str) -> &str {
    match name.rsplit_once('#') {
        Some((base, number)) if number.bytes().all(|byte| byte.is_ascii_digit()) => base,
        _ => name,
    }
}

/// What a workload or a check returns: `()`, or a `Result` when it uses `?`.
pub trait Outcome {
    /// The error, if there is one.
    fn into_error(self) -> Option<String>;
}

impl Outcome for () {
    fn into_error(self) -> Option<String> {
        None
    }
}

impl<E: Debug> Outcome for Result<(), E> {
    fn into_error(self) -> Option<String> {
        self.err().map(|error| format!("error: {error:?}"))
    }
}

/// Runs a workload with a fault at each write and erase, and checks what the
/// flash holds after each one.
///
/// ```
/// use brownout::{Changes, Flash, Runner};
/// use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
///
/// Runner::new(Flash::<1, 4, 64>::new(1))
///     .run(
///         |flash, changes: &mut Changes<bool>| {
///             changes.change(|written| *written = true, || flash.write(0, &[0; 4]))
///         },
///         |flash, changes| {
///             let mut word = [0; 4];
///             flash.read(0, &mut word)?;
///             // This check accepts a half written word as no word.
///             changes.verify(word == [0; 4]);
///             Ok::<(), brownout::Error>(())
///         },
///     )
///     .assert_ok();
/// ```
#[derive(Clone, Debug)]
#[must_use]
pub struct Runner<const READ: usize, const WRITE: usize, const ERASE: usize> {
    flash: Flash<READ, WRITE, ERASE>,
    faults: Vec<Fault>,
    variants: u32,
    second_cut: bool,
    limit: usize,
    seed: u64,
    threads: usize,
    operation_limit: u64,
    name: Option<String>,
    replay: Option<String>,
}

impl<const R: usize, const W: usize, const E: usize> Runner<R, W, E> {
    /// A runner that starts each case from a copy of `flash`.
    ///
    /// The faults are [`Fault::Cut`], [`Fault::Torn`] and [`Fault::Bits`], with
    /// at most 5 variants, no second cut, at most 10 000 cases, seed 0 and one
    /// thread for each processor.
    pub fn new(flash: Flash<R, W, E>) -> Self {
        Runner {
            flash,
            faults: vec![Fault::Cut, Fault::Torn, Fault::Bits],
            variants: 5,
            second_cut: false,
            limit: 10_000,
            seed: 0,
            threads: thread::available_parallelism().map_or(1, usize::from),
            operation_limit: DEFAULT_OPERATION_LIMIT,
            name: None,
            replay: None,
        }
    }

    /// The faults to inject.
    pub fn faults(mut self, faults: &[Fault]) -> Self {
        self.faults = faults.to_vec();
        self.faults.sort_unstable();
        self.faults.dedup();
        self
    }

    /// The largest number of states of one fault at one operation, from 1 to 64.
    pub fn variants(mut self, variants: u32) -> Self {
        self.variants = variants.clamp(1, MOST_VARIANTS);
        self
    }

    /// Cuts the power a second time, during the recovery of each first cut.
    pub fn second_cut(mut self) -> Self {
        self.second_cut = true;
        self
    }

    /// The largest number of cases of the sample. Above it, the runner takes a
    /// sample. With [`second_cut`](Self::second_cut), a quarter of it or more
    /// is for second cuts. After a failure in a sample, the runner also runs up
    /// to this number of simpler cases that the sample left out.
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit.max(1);
        self
    }

    /// The seed of the random states and of the sample.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// The number of cases that run at the same time. Use 1 for code with
    /// global state, as many C libraries have.
    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = threads.max(1);
        self
    }

    /// The number of flash calls between two starts after which the program
    /// does not end. The default is 1 000 000.
    pub fn operation_limit(mut self, limit: u64) -> Self {
        self.operation_limit = limit;
        self
    }

    /// The name of this runner in replay strings. The default is the name of
    /// the test, with `#2`, `#3` and so on for the next runs of the same
    /// thread.
    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.to_owned());
        self
    }

    /// Runs one case only, as the `BROWNOUT_CASE` environment variable does.
    pub fn replay(mut self, replay: &str) -> Self {
        self.replay = Some(replay.to_owned());
        self
    }

    /// Runs the workload once without a fault, then once for each case.
    ///
    /// `workload` changes the store and records each change in [`Changes`].
    /// `check` opens the store as after a start and verifies its content. It
    /// runs twice after each cut, so it must accept what it leaves: record its
    /// own writes with [`Changes::change`].
    ///
    /// Both can use `unwrap` and `assert`: a panic with the power on fails the
    /// case, and a panic after the cut does not count. Both must do the same
    /// flash operations, with the same data, each time they run on the same
    /// flash. Both cannot call [`Flash::power_cycle`] or [`Flash::inject`]. The
    /// check must call [`Changes::verify`] before its first change.
    ///
    /// A run fails when the workload records changes and the check never calls
    /// [`Changes::verify`], [`Changes::done`] or [`Changes::interrupted`].
    ///
    /// With [`Fault::Worn`], a call can give [`Error::Worn`] while the power is
    /// on. After such a call, the runner accepts each error that the workload
    /// returns, because it cannot read the error type of the store. It does the
    /// same for the check after [`Changes::verify`]. Use a panic for what must
    /// not happen.
    ///
    /// [`Error::Worn`]: crate::Error::Worn
    pub fn run<S, A, B, X, Y>(&self, workload: A, check: B) -> Report
    where
        S: Clone + PartialEq + Debug + Default,
        A: Fn(&mut Flash<R, W, E>, &mut Changes<S>) -> X + Sync,
        B: Fn(&mut Flash<R, W, E>, &mut Changes<S>) -> Y + Sync,
        X: Outcome,
        Y: Outcome,
    {
        let thread = thread::current();
        let test_name = thread.name().filter(|&name| name != "main");
        let name = self.name.clone().unwrap_or_else(|| {
            let run = UNNAMED.get().saturating_add(1);
            UNNAMED.set(run);
            let name = test_name.unwrap_or("main");
            if run == 1 {
                name.to_owned()
            } else {
                format!("{name}#{run}")
            }
        });
        let test = Test {
            runner: self,
            workload,
            check,
            name,
            test: test_name.map(str::to_owned),
            state: core::marker::PhantomData,
        };
        test.run()
    }
}

struct Test<'a, const R: usize, const W: usize, const E: usize, S, A, B> {
    runner: &'a Runner<R, W, E>,
    workload: A,
    check: B,
    /// The name of this run in replay strings.
    name: String,
    /// The name of the test, when the run is in a test.
    test: Option<String>,
    state: core::marker::PhantomData<fn() -> S>,
}

/// What one case gave.
struct Run {
    /// The writes and erases of the workload.
    workload: Vec<Traced>,
    /// The writes and erases of the first complete recovery.
    recovery: Vec<Traced>,
    /// The write or erase of the interrupted recovery that the fault hit.
    second_operation: Option<Operation>,
    failure: Option<(Phase, String)>,
}

/// The faults that one sequence of operations permits, in case order.
struct Steps {
    /// Operation number, fault and number of variants.
    groups: Vec<(usize, Fault, u32)>,
    /// Number of steps before each group.
    starts: Vec<u64>,
    total: u64,
}

impl Steps {
    fn new(trace: &[Traced], faults: &[Fault], units: Units, most: u32) -> Self {
        let mut steps = Steps {
            groups: Vec::new(),
            starts: Vec::new(),
            total: 0,
        };
        for (index, traced) in trace.iter().enumerate() {
            for &fault in faults {
                let count = variants(fault, traced, units, most);
                if count > 0 {
                    steps.groups.push((index + 1, fault, count));
                    steps.starts.push(steps.total);
                    steps.total += u64::from(count);
                }
            }
        }
        steps
    }

    fn get(&self, index: u64) -> Step {
        let group = self.starts.partition_point(|&start| start <= index) - 1;
        let (operation, fault, _) = self.groups[group];
        Step {
            operation,
            fault,
            variant: (index - self.starts[group]) as u32,
        }
    }

    /// Up to `limit` steps, in three levels: one step for each operation, then
    /// the first variant of each other fault, then the other variants.
    fn sample(&self, limit: u64, seed: u64) -> Vec<Step> {
        if self.total <= limit {
            return (0..self.total).map(|index| self.get(index)).collect();
        }
        // The groups of one operation are side by side. Each operation gives
        // another of its faults to the first level.
        let mut first = Vec::new();
        let mut other = Vec::new();
        let mut group = 0;
        for operation in self.groups.chunk_by(|a, b| a.0 == b.0) {
            let chosen = first.len() % operation.len();
            for index in 0..operation.len() {
                if index == chosen {
                    first.push(group + index);
                } else {
                    other.push(group + index);
                }
            }
            group += operation.len();
        }
        let mut steps = Vec::new();
        for level in [first, other] {
            let room = limit - steps.len() as u64;
            let count = level.len() as u64;
            for index in 0..count.min(room) {
                let index = if count > room {
                    spread(index, count, seed)
                } else {
                    index
                };
                let (operation, fault, _) = self.groups[level[index as usize]];
                steps.push(Step {
                    operation,
                    fault,
                    variant: 0,
                });
            }
        }
        // Variant `n + 1` of a group is number `n` of the others in the group.
        // A group with one variant has no others: it has the same start as the
        // next group, and the search below takes the last of equal starts.
        let others: Vec<u64> = self
            .starts
            .iter()
            .enumerate()
            .map(|(group, &start)| start - group as u64)
            .collect();
        let total = self.total - self.groups.len() as u64;
        for index in 0..(limit - steps.len() as u64).min(total) {
            let index = spread(index, total, seed);
            let group = others.partition_point(|&start| start <= index) - 1;
            let (operation, fault, _) = self.groups[group];
            steps.push(Step {
                operation,
                fault,
                variant: (index - others[group]) as u32 + 1,
            });
        }
        steps
    }
}

/// Calls `run` for each item on `threads` threads. The result has the order of
/// the items.
fn parallel<T: Sync, U: Send>(items: &[T], threads: usize, run: impl Fn(&T) -> U + Sync) -> Vec<U> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut results = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else {
                return results;
            };
            results.push((index, run(item)));
        }
    };
    let mut results: Vec<(usize, U)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..threads.min(items.len()))
            .map(|_| scope.spawn(work))
            .collect();
        handles
            .into_iter()
            // A worker catches the panics of the tested code. A panic here is a
            // fault of this library, so it goes on.
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
            .collect()
    });
    results.sort_unstable_by_key(|&(index, _)| index);
    results.into_iter().map(|(_, result)| result).collect()
}

/// Reports whether the first `count` operations are the same.
fn same_start(first: &[Traced], second: &[Traced], count: usize) -> bool {
    let operations = |trace: &[Traced]| {
        trace
            .iter()
            .take(count)
            .map(|one| (one.operation, one.data))
            .collect::<Vec<_>>()
    };
    first.len() >= count && operations(first) == operations(second)
}

/// The simplest failed case and the number of failed cases.
#[derive(Default)]
struct Failures {
    count: u64,
    simplest: Option<(Case, Run)>,
}

impl Failures {
    fn add(&mut self, case: Case, run: Run) {
        if run.failure.is_none() {
            return;
        }
        self.count += 1;
        if self
            .simplest
            .as_ref()
            .is_none_or(|(other, _)| case.key() < other.key())
        {
            self.simplest = Some((case, run));
        }
    }
}

impl<const R: usize, const W: usize, const E: usize, S, A, B, X, Y> Test<'_, R, W, E, S, A, B>
where
    S: Clone + PartialEq + Debug + Default,
    A: Fn(&mut Flash<R, W, E>, &mut Changes<S>) -> X + Sync,
    B: Fn(&mut Flash<R, W, E>, &mut Changes<S>) -> Y + Sync,
    X: Outcome,
    Y: Outcome,
{
    /// Runs one part of a case and gives its failure, if there is one.
    fn part(
        flash: &mut Flash<R, W, E>,
        run: impl FnOnce(&mut Flash<R, W, E>) -> Option<String>,
    ) -> Option<String> {
        let result = catch(|| run(&mut *flash));
        if !flash.nor.is_managed() {
            return Some(
                "the workload or check replaced the flash: it must use the one that it gets"
                    .to_owned(),
            );
        }
        // After a cut the program does not run on a real device.
        if !flash.is_powered() {
            return None;
        }
        if flash.nor.exceeded_limit() {
            return Some(
                "too many flash operations: the code does not end, or `operation_limit` is too low"
                    .to_owned(),
            );
        }
        match result {
            Ok(error) => error,
            Err(panic) => Some(format!("panic: {panic}")),
        }
    }

    /// Runs one case, or the run without a fault when `case` is `None`.
    fn case(&self, case: Option<Case>, seed: u64) -> Run {
        let mut flash = self.runner.flash.clone();
        flash.nor.restart();
        flash.nor.manage();
        flash.set_seed(seed);
        flash.set_operation_limit(self.runner.operation_limit);
        let mut changes: Changes<S> = Changes::new(flash.nor.power());
        let mut run = Run {
            workload: Vec::new(),
            recovery: Vec::new(),
            second_operation: None,
            failure: None,
        };

        if let Some(case) = case {
            flash
                .nor
                .inject(case.cut.operation, case.cut.fault, case.cut.variant);
        }
        set_case(case.map_or_else(
            || "without a fault".to_owned(),
            |case| format!("{}@{seed}:{case}", self.name),
        ));
        let failure = Self::part(&mut flash, |flash| {
            let error = (self.workload)(flash, &mut changes).into_error();
            // A store can report that a block is worn out.
            error.filter(|_| !flash.nor.met_worn())
        });
        run.workload = flash.nor.trace().to_vec();
        if case.is_some() && flash.nor.has_pending_fault() {
            let mut message = format!(
                "the workload did {} writes and erases, fewer than before: it must do the same operations in each run",
                run.workload.len()
            );
            if let Some(failure) = failure {
                message = format!("{message}\n{failure}");
            }
            run.failure = Some((Phase::Setup, message));
            return run;
        }
        if let Some(failure) = failure {
            run.failure = Some((Phase::Workload, failure));
            return run;
        }
        flash.nor.restart();

        let check = |flash: &mut Flash<R, W, E>, changes: &mut Changes<S>| {
            changes.begin_part();
            Self::part(flash, |flash| {
                let error = (self.check)(flash, changes).into_error();
                // Only after `verify`, or the content was never checked.
                error.filter(|_| !(flash.nor.met_worn() && changes.was_verified()))
            })
        };
        if let Some(then) = case.and_then(|case| case.then) {
            flash.nor.inject(then.operation, then.fault, then.variant);
            let failure = check(&mut flash, &mut changes);
            run.second_operation = flash
                .nor
                .trace()
                .get(then.operation - 1)
                .map(|one| one.operation);
            if flash.nor.has_pending_fault() {
                run.failure = Some((
                    Phase::Setup,
                    failure.unwrap_or_else(|| {
                        "the recovery did fewer operations than before: the check must do the same operations in each run".to_owned()
                    }),
                ));
                return run;
            }
            if let Some(failure) = failure {
                run.failure = Some((Phase::Recovery, failure));
                return run;
            }
            flash.nor.restart();
        }

        let failure = check(&mut flash, &mut changes);
        run.recovery = flash.nor.trace().to_vec();
        if let Some(failure) = failure {
            run.failure = Some((Phase::Check, failure));
            return run;
        }
        // A check that ignores the model would pass each case.
        if case.is_none() && changes.not_compared() {
            run.failure = Some((
                Phase::Check,
                "the workload recorded changes and the check did not compare them: call `Changes::verify`"
                    .to_owned(),
            ));
            return run;
        }
        flash.nor.restart();
        run.failure = check(&mut flash, &mut changes).map(|failure| (Phase::SecondCheck, failure));
        run
    }

    /// Runs one case and compares its operations with the run without a fault.
    fn compare(&self, case: Case, seed: u64, baseline: &[Traced]) -> Run {
        let mut run = self.case(Some(case), seed);
        let count = case.cut.operation;
        // A shorter workload left the fault pending, which is a failure already.
        if run.workload.len() >= count && !same_start(&run.workload, baseline, count) {
            run.failure = Some((
                Phase::Setup,
                "the workload did other writes and erases than before: it must do the same operations in each run".to_owned(),
            ));
        }
        run
    }

    fn units() -> Units {
        Units { write: W }
    }

    fn empty_report(&self, operations: usize) -> Report {
        let runner = self.runner;
        Report {
            operations,
            single: Coverage::default(),
            double: None,
            second_cut: runner.second_cut,
            cut_operations: 0,
            failed: 0,
            failure: None,
            replayed: false,
            other_replay: None,
            first_cuts: 0,
            maybe_not_simplest: false,
            write_once: runner.flash.nor.is_write_once(),
            faults: runner.faults.clone(),
            variants: runner.variants,
            limit: runner.limit,
            seed: runner.seed,
        }
    }

    fn run(&self) -> Report {
        let runner = self.runner;
        // The replay string can select another runner of the same program.
        let text = runner
            .replay
            .clone()
            .or_else(|| std::env::var(VARIABLE).ok());
        let replay = match text.map(|text| text.parse::<Replay>()) {
            Some(Err(error)) => {
                let mut report = self.empty_report(0);
                report.failure = Some(Failure {
                    phase: Phase::Setup,
                    message: format!("cannot read {VARIABLE}: {error}"),
                    case: None,
                    operation: None,
                    recovery_operation: None,
                    replay: None,
                    test: None,
                });
                return report;
            }
            Some(Ok(replay)) => Some(replay),
            None => None,
        };
        // A string given to this runner can come from another run of the same
        // test. The environment variable selects one run.
        let selected = |replay: &Replay| {
            if runner.replay.is_some() {
                base(&replay.name) == base(&self.name)
            } else {
                replay.name == self.name
            }
        };
        let (replay, other_replay) = match replay {
            Some(replay) if selected(&replay) => (Some(replay), None),
            Some(replay) => (None, Some((replay.name, self.name.clone()))),
            None => (None, None),
        };
        let seed = replay.as_ref().map_or(runner.seed, |replay| replay.seed);
        let name = replay
            .as_ref()
            .map_or_else(|| self.name.clone(), |replay| replay.name.clone());

        let baseline = self.case(None, seed);
        let trace = baseline.workload.clone();
        let failure_of =
            |case: Option<Case>, phase: Phase, message: String, recovery_operation| Failure {
                phase,
                message,
                case,
                operation: case
                    .and_then(|case| trace.get(case.cut.operation - 1))
                    .map(|one| one.operation),
                recovery_operation,
                replay: case.map(|case| Replay {
                    name: name.clone(),
                    seed,
                    case,
                }),
                test: self.test.clone(),
            };
        let setup = |message: String| failure_of(None, Phase::Setup, message, None);

        let mut report = self.empty_report(trace.len());
        report.seed = seed;
        report.other_replay = other_replay;
        if let Some((phase, message)) = baseline.failure {
            report.failure = Some(failure_of(None, phase, message, None));
            return report;
        }
        if trace.is_empty() {
            report.failure = Some(setup(
                "the workload did not write or erase the flash".to_owned(),
            ));
            return report;
        }

        if let Some(replay) = replay {
            let case = replay.case;
            if case.cut.operation > trace.len() {
                report.failure = Some(setup(format!(
                    "the case {case} does not exist: the workload has {} writes and erases",
                    trace.len()
                )));
                return report;
            }
            let run = self.compare(case, seed, &trace);
            report.replayed = true;
            let steps = Steps::new(&trace, &runner.faults, Self::units(), runner.variants);
            report.single = Coverage {
                run: 1,
                possible: steps.total.max(1),
            };
            report.cut_operations = 1;
            report.failed = u64::from(run.failure.is_some());
            report.failure = run.failure.map(|(phase, message)| {
                failure_of(Some(case), phase, message, run.second_operation)
            });
            return report;
        }

        let steps = Steps::new(&trace, &runner.faults, Self::units(), runner.variants);
        let limit = runner.limit as u64;
        let first_limit = if runner.second_cut {
            limit - limit / 4
        } else {
            limit
        };
        let cases: Vec<Case> = steps
            .sample(first_limit, seed)
            .into_iter()
            .map(|cut| Case { cut, then: None })
            .collect();
        if cases.is_empty() {
            report.failure = Some(setup(format!(
                "the run has no case: the faults give no state for the {} writes and erases of the workload",
                trace.len()
            )));
            return report;
        }
        report.single = Coverage {
            run: cases.len() as u64,
            possible: steps.total,
        };
        let mut cut_operations: BTreeSet<usize> =
            cases.iter().map(|case| case.cut.operation).collect();

        let mut failures = Failures::default();
        let results = parallel(&cases, runner.threads, |&case| {
            let mut run = self.compare(case, seed, &trace);
            // Only a second cut needs the recovery operations.
            if !runner.second_cut {
                run.recovery = Vec::new();
            }
            run.workload = Vec::new();
            run
        });
        let mut recoveries = Vec::new();
        for (&case, mut run) in cases.iter().zip(results) {
            if runner.second_cut && run.failure.is_none() {
                recoveries.push((case.cut, core::mem::take(&mut run.recovery)));
            }
            failures.add(case, run);
        }

        // A sample can leave out a simpler case that also fails.
        if let Some((worst, _)) = &failures.simplest {
            if report.single.run < report.single.possible {
                let worst = *worst;
                let sampled: BTreeSet<Step> = cases.iter().map(|case| case.cut).collect();
                let mut left_out = (0..steps.total)
                    .map(|index| steps.get(index))
                    .take_while(|&step| step < worst.cut)
                    .filter(|step| !sampled.contains(step));
                let simpler: Vec<Case> = left_out
                    .by_ref()
                    .take(runner.limit)
                    .map(|cut| Case { cut, then: None })
                    .collect();
                report.maybe_not_simplest = left_out.next().is_some();
                let results = parallel(&simpler, runner.threads, |&case| {
                    let mut run = self.compare(case, seed, &trace);
                    run.workload = Vec::new();
                    run.recovery = Vec::new();
                    run
                });
                for (&case, run) in simpler.iter().zip(results) {
                    report.single.run += 1;
                    cut_operations.insert(case.cut.operation);
                    failures.add(case, run);
                }
            }
        } else if runner.second_cut {
            let rest = limit.saturating_sub(report.single.run);
            report.first_cuts = recoveries.len();
            let double = self.second_cuts(&recoveries, rest, seed, &trace, &mut failures);
            // With two cuts, cases that did not run can be simpler.
            let sampled =
                double.run < double.possible || report.single.run < report.single.possible;
            report.maybe_not_simplest = sampled
                && failures
                    .simplest
                    .as_ref()
                    .is_some_and(|(case, _)| case.then.is_some());
            report.double = Some(double);
        }

        report.cut_operations = cut_operations.len();
        report.failed = failures.count;
        report.failure = failures.simplest.and_then(|(case, run)| {
            let (phase, message) = run.failure?;
            Some(failure_of(Some(case), phase, message, run.second_operation))
        });
        report
    }

    /// Cuts the recoveries of the first cuts.
    fn second_cuts(
        &self,
        recoveries: &[(Step, Vec<Traced>)],
        limit: u64,
        seed: u64,
        baseline: &[Traced],
        failures: &mut Failures,
    ) -> Coverage {
        let runner = self.runner;
        let faults: Vec<Fault> = runner
            .faults
            .iter()
            .copied()
            .filter(|fault| fault.can_cut_recovery())
            .collect();
        let steps = |trace: &[Traced]| Steps::new(trace, &faults, Self::units(), runner.variants);
        let mut starts = Vec::with_capacity(recoveries.len());
        let mut total = 0;
        for (_, trace) in recoveries {
            starts.push(total);
            total += steps(trace).total;
        }
        let count = total.min(limit);
        let cases: Vec<Case> = (0..count)
            .map(|index| {
                let index = if count < total {
                    spread(index, total, seed)
                } else {
                    index
                };
                let first = starts.partition_point(|&start| start <= index) - 1;
                let (cut, trace) = &recoveries[first];
                Case {
                    cut: *cut,
                    then: Some(steps(trace).get(index - starts[first])),
                }
            })
            .collect();
        let results = parallel(&cases, runner.threads, |&case| {
            let mut run = self.compare(case, seed, baseline);
            run.workload = Vec::new();
            run.recovery = Vec::new();
            run
        });
        for (&case, run) in cases.iter().zip(results) {
            failures.add(case, run);
        }
        Coverage {
            run: count,
            possible: total,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps() -> Steps {
        let traced = |changing| Traced {
            operation: Operation::Write {
                offset: 0,
                length: 16,
            },
            changing,
            data: 0,
        };
        // Operations with more and fewer faults and variants.
        let trace = [traced(64), traced(0), traced(1), traced(64), traced(2)];
        let faults = [Fault::Cut, Fault::Torn, Fault::Bits];
        Steps::new(&trace, &faults, Units { write: 4 }, 5)
    }

    #[test]
    fn each_step_of_a_sample_is_one_of_all_steps_and_is_there_once() {
        let steps = steps();
        let all: BTreeSet<Step> = (0..steps.total).map(|index| steps.get(index)).collect();
        assert_eq!(all.len() as u64, steps.total);
        for limit in 0..=steps.total + 1 {
            for seed in [0, 1, 99] {
                let sample = steps.sample(limit, seed);
                let set: BTreeSet<Step> = sample.iter().copied().collect();
                assert_eq!(set.len(), sample.len(), "limit {limit}");
                assert_eq!(set.len() as u64, limit.min(steps.total));
                assert!(set.is_subset(&all), "limit {limit}");
                let operations: BTreeSet<usize> = set.iter().map(|step| step.operation).collect();
                assert_eq!(operations.len() as u64, limit.min(5), "limit {limit}");
            }
        }
    }
}
