//! What cannot be done now and may be done later: an executor whose queue is full, a device without memory for a
//! moment (DECISIONS.md #251).

use pragma_rhi::RhiError;
use pragma_rhi::pragma_core::tasks::AsyncError;

use crate::RenderError;

/// The frames until the first new try; after each one that fails it is twice as many.
const FIRST: u32 = 60;
/// At most so many times twice as many: about a minute at 60 frames a second.
const DOUBLINGS: u32 = 6;

/// Whether the executor did not take a job as its queue is full: nothing is wrong with the job.
pub(crate) const fn is_overloaded(error: &RhiError) -> bool {
    matches!(error, RhiError::Task(AsyncError::Overloaded { .. }))
}

/// Whether nothing is wrong with what was to be made: only the moment was.
pub(crate) fn passes(error: &RenderError) -> bool {
    error.is_out_of_memory() || matches!(error, RenderError::Rhi(error) if is_overloaded(error))
}

/// When something that found no memory is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Later {
    tries: u32,
    left: u32,
}

impl Later {
    /// After one more failure: `before` is what the last one left.
    pub(crate) fn after(before: Option<Self>) -> Self {
        let tries = before.map_or(0, |before| before.tries.saturating_add(1));
        Self {
            tries,
            left: FIRST.saturating_mul(1u32.wrapping_shl(tries.min(DOUBLINGS))),
        }
    }

    /// A frame passed. Whether it is time.
    pub(crate) fn tick(&mut self) -> bool {
        self.left = self.left.saturating_sub(1);
        self.left == 0
    }

    pub(crate) const fn waits(&self) -> bool {
        self.left != 0
    }

    /// There may be room now.
    pub(crate) const fn hurry(&mut self) {
        self.left = 0;
    }
}

/// A job for an executor. One that did not get into its queue is given again.
#[cfg(feature = "hot-reload")]
pub(crate) struct Task<T: Send + 'static> {
    run: std::sync::Arc<dyn Fn() -> T + Send + Sync>,
    executor: pragma_rhi::pragma_core::tasks::Executor,
    handle: pragma_rhi::pragma_core::tasks::AsyncHandle<T>,
}

#[cfg(feature = "hot-reload")]
impl<T: Send + 'static> std::fmt::Debug for Task<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Task").finish_non_exhaustive()
    }
}

#[cfg(feature = "hot-reload")]
impl<T: Send + 'static> Task<T> {
    pub(crate) fn new(
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        run: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        let run: std::sync::Arc<dyn Fn() -> T + Send + Sync> = std::sync::Arc::new(run);
        let handle = executor.unblock({
            let run = std::sync::Arc::clone(&run);
            move || run()
        });
        Self {
            run,
            executor: executor.clone(),
            handle,
        }
    }

    pub(crate) const fn executor(&self) -> &pragma_rhi::pragma_core::tasks::Executor {
        &self.executor
    }

    /// The result, once.
    pub(crate) fn poll(&mut self) -> Option<Result<T, AsyncError>> {
        match self.handle.poll_ready()? {
            Err(AsyncError::Overloaded { .. }) => {
                let run = std::sync::Arc::clone(&self.run);
                self.handle = self.executor.unblock(move || run());
                None
            }
            result => Some(result),
        }
    }

    /// The result now: done on this thread if it is not there, as nobody waits for those of the program
    /// (DECISIONS.md #247).
    pub(crate) fn now(mut self) -> Result<T, AsyncError> {
        self.poll().unwrap_or_else(|| Ok((self.run)()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_waits_longer_than_the_one_before_and_no_longer_than_a_minute() {
        let mut later = Later::after(None);
        let frames = |later: &mut Later| {
            let mut frames = 1u32;
            while !later.tick() {
                frames = frames.saturating_add(1);
            }
            frames
        };
        assert_eq!(frames(&mut later), 60);
        let mut last = 60;
        for _ in 0..40 {
            later = Later::after(Some(later));
            let now = frames(&mut later);
            assert!(now >= last && now <= 60 * 64);
            last = now;
        }
        assert_eq!(last, 60 * 64);
        later = Later::after(Some(later));
        assert!(later.waits());
        later.hurry();
        assert!(!later.waits() && later.tick());
    }
}
