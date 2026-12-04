//! Fixed-window budgets over the process's static tracing callsites.
use crate::logging::Logger;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tracing::{Level, Metadata, callsite::Identifier};

pub(super) const WINDOW: Duration = Duration::from_secs(1);
pub(super) const LINES_PER_WINDOW: u32 = 20;

struct Budget {
    metadata: &'static Metadata<'static>,
    started: Instant,
    sent: u32,
    suppressed: u64,
}

pub(super) struct RateLimiter {
    pub(super) logger: Logger,
    window: Duration,
    budgets: Mutex<HashMap<Identifier, Budget>>,
    wake: Notify,
}
impl RateLimiter {
    pub(super) fn new(logger: Logger, window: Duration) -> Self {
        Self {
            logger,
            window,
            budgets: Mutex::default(),
            wake: Notify::new(),
        }
    }
    pub(super) fn has_suppressed(&self) -> bool {
        self.budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|budget| budget.suppressed != 0)
    }
    pub(super) async fn wait_for_suppression(&self) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.has_suppressed() {
                return;
            }
            notified.await;
        }
    }
    pub(super) fn permit(&self, metadata: &'static Metadata<'static>, now: Instant) -> bool {
        let (allowed, summary, notify_flush) = {
            let mut budgets = self
                .budgets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Keys and metadata belong to static callsites, not message strings.
            // Only a callsite's first event allocates; suppressed events do not
            // record/format their fields or allocate anything.
            let budget = budgets
                .entry(metadata.callsite())
                .or_insert_with(|| Budget {
                    metadata,
                    started: now,
                    sent: 0,
                    suppressed: 0,
                });
            let summary = if now.duration_since(budget.started) >= self.window {
                budget.started = now;
                budget.sent = 0;
                std::mem::take(&mut budget.suppressed)
            } else {
                0
            };
            let allowed = budget.sent < LINES_PER_WINDOW;
            let mut notify_flush = false;
            if allowed {
                budget.sent += 1;
            } else {
                budget.suppressed = budget.suppressed.saturating_add(1);
                notify_flush = budget.suppressed == 1;
            }
            (allowed, summary, notify_flush)
        };
        if notify_flush {
            self.wake.notify_one();
        }
        self.report(metadata, summary);
        allowed
    }
    pub(super) fn flush(
        &self,
        now: Instant,
        summaries: &mut Vec<(&'static Metadata<'static>, u64)>,
    ) {
        {
            let mut budgets = self
                .budgets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for budget in budgets.values_mut() {
                if now.duration_since(budget.started) >= self.window {
                    let count = std::mem::take(&mut budget.suppressed);
                    if count != 0 {
                        summaries.push((budget.metadata, count));
                    }
                    budget.started = now;
                    budget.sent = 0;
                }
            }
        }
        // Never format messages or call the Logger while holding the budget lock.
        for (metadata, count) in summaries.drain(..) {
            self.report(metadata, count);
        }
    }
    fn report(&self, metadata: &'static Metadata<'static>, count: u64) {
        if count == 0 {
            return;
        }
        let message = format!(
            "suppressed {count} similar messages from {} ({}:{})",
            metadata.target(),
            metadata.file().unwrap_or("unknown"),
            metadata.line().unwrap_or_default()
        );
        match *metadata.level() {
            Level::ERROR => self.logger.error(message),
            Level::WARN => self.logger.warn(message),
            _ => self.logger.info(message),
        }
    }
}
