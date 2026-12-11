use std::time::{Duration, Instant};

use crate::search::semantic::IndexResult;

const EMBEDDING_BACKFILL_IDLE_QUIET_MS: u64 = 750;
/// Storage gives each Asset a few attempts. This many failed steps with no
/// step embedding an Asset in between means the helper or storage is broken,
/// so the scheduler stops before it spends every Asset's attempts.
const MAX_CONSECUTIVE_BACKFILL_FAILURES: u8 = 3;

// Embedding backfill is idle-only background work. Demand embeddings for an
// import/search action run through the service immediately; this scheduler
// waits for app work and search work to drain before filling missing Library
// embeddings so interactive frames stay storage-light.
#[derive(Default)]
pub(super) struct EmbeddingBackfillScheduler {
    quiet_since: Option<Instant>,
    in_flight: bool,
    /// No step is worth asking for until `retry_at`, or until other work such
    /// as an import or a Board switch clears it.
    exhausted: bool,
    /// When the earliest stored retry comes due.
    retry_at: Option<Instant>,
    /// Failed steps since the last step that embedded an Asset. Imports do not
    /// reset it: a re-import of an indexed Asset succeeds without the helper.
    consecutive_failures: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct EmbeddingBackfillIdleState {
    pub(crate) app_idle: bool,
}

impl EmbeddingBackfillScheduler {
    pub(super) fn can_start(
        &mut self,
        now: Instant,
        idle: EmbeddingBackfillIdleState,
        service_available: bool,
        search_work_in_flight: bool,
    ) -> bool {
        if self.retry_at.is_some_and(|retry_at| now >= retry_at) {
            self.retry_at = None;
            self.exhausted = false;
        }
        if self.exhausted
            || self.in_flight
            || !service_available
            || !idle.app_idle
            || search_work_in_flight
        {
            self.quiet_since = None;
            return false;
        }

        let quiet_since = *self.quiet_since.get_or_insert(now);
        now.duration_since(quiet_since) >= Duration::from_millis(EMBEDDING_BACKFILL_IDLE_QUIET_MS)
    }

    pub(super) fn mark_dispatched(&mut self) {
        self.in_flight = true;
        self.quiet_since = None;
    }

    /// Applies an index result to the scheduler. Every finished step releases
    /// `in_flight`. A failed step does not stop the backfill: storage took the
    /// Asset out of fresh work, so the next step moves on, and stored retries
    /// follow once fresh work is done.
    pub(super) fn note_index_result(&mut self, result: &IndexResult, now: Instant) {
        match result {
            IndexResult::BackfillIndexed => self.consecutive_failures = 0,
            IndexResult::BackfillIdle { retry_in } => {
                self.exhausted = true;
                self.retry_at = retry_in.map(|retry_in| now + retry_in);
            }
            IndexResult::BackfillFailed { .. } => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                if self.consecutive_failures >= MAX_CONSECUTIVE_BACKFILL_FAILURES {
                    self.exhausted = true;
                    self.retry_at = None;
                }
            }
            _ => return,
        }
        self.in_flight = false;
    }

    /// How long until the scheduler wants another frame. `None` while a step
    /// is in flight or there is nothing left to wait for.
    pub(super) fn repaint_after(&self, now: Instant, service_available: bool) -> Option<Duration> {
        if !service_available || self.in_flight {
            None
        } else if self.exhausted {
            self.retry_at
                .map(|retry_at| retry_at.saturating_duration_since(now))
        } else {
            Some(Duration::from_millis(EMBEDDING_BACKFILL_IDLE_QUIET_MS))
        }
    }

    pub(super) fn mark_work_available(&mut self) {
        self.exhausted = false;
    }

    pub(super) fn is_idle(&self) -> bool {
        !self.in_flight && self.exhausted
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn note_demand_drained_at(&mut self, now: Instant) {
        self.quiet_since = now
            .checked_sub(Duration::from_millis(EMBEDDING_BACKFILL_IDLE_QUIET_MS))
            .or(Some(now));
    }

    #[cfg(test)]
    pub(super) fn set_exhausted_for_test(&mut self, exhausted: bool) {
        self.exhausted = exhausted;
    }

    #[cfg(test)]
    pub(super) fn is_exhausted_for_test(&self) -> bool {
        self.exhausted
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{EmbeddingBackfillIdleState, EmbeddingBackfillScheduler};
    use crate::search::semantic::IndexResult;

    fn backfill_starts_after_quiet(
        scheduler: &mut EmbeddingBackfillScheduler,
        now: Instant,
    ) -> bool {
        let idle = EmbeddingBackfillIdleState { app_idle: true };
        scheduler.can_start(now, idle, true, false);
        scheduler.can_start(now + Duration::from_millis(750), idle, true, false)
    }

    fn backfill_failed() -> IndexResult {
        IndexResult::BackfillFailed {
            error: "decode failed".to_owned(),
        }
    }

    fn finish_backfill_step(
        scheduler: &mut EmbeddingBackfillScheduler,
        result: IndexResult,
        now: Instant,
    ) -> Instant {
        let idle = EmbeddingBackfillIdleState { app_idle: true };
        let finished_at = now + Duration::from_millis(750);
        scheduler.can_start(now, idle, true, false);
        assert!(scheduler.can_start(finished_at, idle, true, false));
        scheduler.mark_dispatched();
        scheduler.note_index_result(&result, finished_at);
        finished_at
    }

    #[test]
    fn embedding_backfill_waits_for_quiet_window_and_resets_when_search_is_busy() {
        let mut scheduler = EmbeddingBackfillScheduler::default();
        let now = Instant::now();
        let idle = EmbeddingBackfillIdleState { app_idle: true };

        assert!(!scheduler.can_start(now, idle, true, false));
        assert!(!scheduler.can_start(now + Duration::from_millis(749), idle, true, false));
        assert!(scheduler.can_start(now + Duration::from_millis(750), idle, true, false));

        // Active search work clears the quiet window so backfill waits a full
        // 750 ms after search becomes quiet again.
        assert!(!scheduler.can_start(now + Duration::from_millis(800), idle, true, true));
        assert!(!scheduler.can_start(now + Duration::from_millis(880), idle, true, false));
        assert!(!scheduler.can_start(now + Duration::from_millis(1629), idle, true, false));
        assert!(scheduler.can_start(now + Duration::from_millis(1630), idle, true, false));
    }

    #[test]
    fn embedding_backfill_can_check_immediately_after_demand_embeddings_drain() {
        let mut scheduler = EmbeddingBackfillScheduler::default();
        let now = Instant::now();

        scheduler.note_demand_drained_at(now);

        assert!(scheduler.can_start(
            now,
            EmbeddingBackfillIdleState { app_idle: true },
            true,
            false
        ));
    }

    #[test]
    fn embedding_backfill_moves_past_a_failure_and_wakes_for_the_stored_retry() {
        let mut scheduler = EmbeddingBackfillScheduler::default();
        let idle = EmbeddingBackfillIdleState { app_idle: true };

        // First failure: other Assets and the immediate retry still run.
        let failed_at = finish_backfill_step(&mut scheduler, backfill_failed(), Instant::now());
        assert!(backfill_starts_after_quiet(&mut scheduler, failed_at));

        // Second failure of that Asset: storage holds its retry for five minutes.
        let retry_in = Duration::from_secs(300);
        let idle_at = finish_backfill_step(
            &mut scheduler,
            IndexResult::BackfillIdle {
                retry_in: Some(retry_in),
            },
            failed_at + Duration::from_secs(10),
        );
        assert_eq!(scheduler.repaint_after(idle_at, true), Some(retry_in));
        assert!(!scheduler.can_start(idle_at + Duration::from_secs(299), idle, true, false));
        assert!(backfill_starts_after_quiet(
            &mut scheduler,
            idle_at + retry_in
        ));

        // Third failure is terminal in storage, so nothing is left to wait for.
        let done_at = finish_backfill_step(
            &mut scheduler,
            IndexResult::BackfillIdle { retry_in: None },
            idle_at + retry_in + Duration::from_secs(10),
        );
        assert_eq!(scheduler.repaint_after(done_at, true), None);
        assert!(!backfill_starts_after_quiet(
            &mut scheduler,
            done_at + Duration::from_secs(3600)
        ));
    }

    #[test]
    fn embedding_backfill_stops_after_three_failures_in_a_row() {
        let mut scheduler = EmbeddingBackfillScheduler::default();
        let now = Instant::now();

        // A step that embeds an Asset between failures shows the helper works.
        for _ in 0..2 {
            finish_backfill_step(&mut scheduler, backfill_failed(), now);
        }
        finish_backfill_step(&mut scheduler, IndexResult::BackfillIndexed, now);
        for _ in 0..2 {
            finish_backfill_step(&mut scheduler, backfill_failed(), now);
        }
        assert!(backfill_starts_after_quiet(&mut scheduler, now));

        finish_backfill_step(&mut scheduler, backfill_failed(), now);
        assert!(!backfill_starts_after_quiet(&mut scheduler, now));
        assert!(scheduler.is_idle());
    }
}
