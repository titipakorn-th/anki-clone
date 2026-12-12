//! FSRS scheduling of Reviews (default parameters).

use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
pub use fsrs::MemoryState;
use fsrs::FSRS;

/// The longest interval FSRS may schedule, so a very low target retention cannot overflow a date.
const MAX_INTERVAL_DAYS: f64 = 36_500.0;

static SCHEDULER: LazyLock<FSRS> = LazyLock::new(FSRS::default);

/// How well the learner recalled a Word in a Review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Again,
    Hard,
    Good,
    Easy,
}

/// A Word's memory after its last Review.
#[derive(Debug, Clone, Copy)]
pub struct Memory {
    pub state: MemoryState,
    pub reviewed_at: DateTime<Utc>,
}

/// The outcome of a Review: the new memory and when the Word is next due.
#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    pub memory: Memory,
    pub due_at: DateTime<Utc>,
}

/// Schedules the next Review of a Word reviewed at `now`, so that it comes up when its
/// probability of recall falls to `target_retention`. `previous` is `None` for a New word.
pub fn schedule(
    previous: Option<Memory>,
    grade: Grade,
    target_retention: f32,
    now: DateTime<Utc>,
) -> Schedule {
    let elapsed = previous.map_or(0.0, |m| days_between(m.reviewed_at, now));
    let next = SCHEDULER
        .next_states_with_elapsed_days(previous.map(|m| m.state), target_retention, elapsed)
        .expect("default FSRS parameters accept any memory state the scheduler produced");
    let item = match grade {
        Grade::Again => next.again,
        Grade::Hard => next.hard,
        Grade::Good => next.good,
        Grade::Easy => next.easy,
    };
    Schedule {
        memory: Memory {
            state: item.memory,
            reviewed_at: now,
        },
        due_at: now
            + Duration::milliseconds(
                (f64::from(item.interval).min(MAX_INTERVAL_DAYS) * 86_400_000.0) as i64,
            ),
    }
}

/// The probability that the learner still recalls a reviewed Word at `now`.
pub fn retrievability(memory: Memory, now: DateTime<Utc>) -> f32 {
    SCHEDULER.current_retrievability(memory.state, days_between(memory.reviewed_at, now))
}

fn days_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f32 {
    ((to - from).num_milliseconds() as f64 / 86_400_000.0) as f32
}
