//! The wall-clock bounds of one run (a script, `-c`, or one REPL line).
//!
//! Monty's feed timer pauses whenever the run is suspended on the host, and
//! only `MontyRun::run` charges `max_total_sleep`; the cell drives runs with
//! `start`/`resume`, so a loop of `time.sleep` or host calls would otherwise
//! never end and would hold one of the four live `/bin/python` slots. Both
//! bounds are checked before every OS call is answered.

use std::time::Duration;

use monty_types::{ExcType, MontyException};

pub struct Budget {
    deadline_ns: Option<u64>,
    sleep_left: Option<Duration>,
}

impl Budget {
    /// No bound: before the first run starts (reading the script).
    pub const fn unlimited() -> Self {
        Self {
            deadline_ns: None,
            sleep_left: None,
        }
    }

    /// A run starting at `now_ns`; `None` leaves that bound off.
    pub fn start(now_ns: u64, timeout: Option<Duration>, sleep: Option<Duration>) -> Self {
        Self {
            deadline_ns: timeout.map(|limit| now_ns.saturating_add(nanos(limit))),
            sleep_left: sleep,
        }
    }

    /// The uncatchable end of the run for a call at `now_ns`, if it is due:
    /// past the deadline, or a sleep with the sleep budget spent.
    pub fn refuse(&self, now_ns: u64, sleeping: bool) -> Option<MontyException> {
        let late = self.deadline_ns.is_some_and(|deadline| now_ns >= deadline);
        let slept_out = sleeping && self.sleep_left == Some(Duration::ZERO);
        let why = match (late, slept_out) {
            (true, _) => "time limit exceeded (host calls and sleep count; see python --timeout)",
            (false, true) => "sleep limit exceeded: a run may sleep 60 s in total",
            (false, false) => return None,
        };
        Some(MontyException::new(
            ExcType::TimeoutError,
            Some(why.to_owned()),
        ))
    }

    /// The part of `delay` the run may still sleep at `now_ns`; charged.
    pub fn grant(&mut self, now_ns: u64, delay: Duration) -> Duration {
        let mut granted = delay;
        if let Some(deadline) = self.deadline_ns {
            granted = granted.min(Duration::from_nanos(deadline.saturating_sub(now_ns)));
        }
        if let Some(left) = self.sleep_left.as_mut() {
            granted = granted.min(*left);
            *left -= granted;
        }
        granted
    }
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    #[test]
    fn the_deadline_ends_a_run_whatever_it_calls() {
        let budget = Budget::start(10 * S, Some(Duration::from_secs(2)), None);
        assert!(budget.refuse(11 * S, false).is_none());
        assert!(budget.refuse(12 * S, false).is_some());
        assert!(Budget::start(0, None, None)
            .refuse(u64::MAX, true)
            .is_none());
    }

    #[test]
    fn sleep_is_cut_to_both_budgets_then_refused() {
        let mut budget = Budget::start(
            0,
            Some(Duration::from_secs(100)),
            Some(Duration::from_secs(15)),
        );
        assert_eq!(
            budget.grant(0, Duration::from_secs(10)),
            Duration::from_secs(10)
        );
        assert_eq!(
            budget.grant(10 * S, Duration::from_secs(10)),
            Duration::from_secs(5)
        );
        assert!(budget.refuse(15 * S, true).is_some());
        assert!(
            budget.refuse(15 * S, false).is_none(),
            "only a sleep is refused"
        );
        let mut near = Budget::start(
            0,
            Some(Duration::from_secs(3)),
            Some(Duration::from_secs(60)),
        );
        assert_eq!(
            near.grant(2 * S, Duration::from_secs(10)),
            Duration::from_secs(1)
        );
    }
}
