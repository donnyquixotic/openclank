//! Panic restoration waits for current terminal work and prevents later work from restarting raw mode.

use std::cell::Cell;

use parking_lot::{ReentrantMutex, ReentrantMutexGuard};

static ACTIVITY: Activity = Activity::new();

struct Activity(ReentrantMutex<Cell<bool>>);

impl Activity {
    const fn new() -> Self {
        Self(ReentrantMutex::new(Cell::new(false)))
    }

    fn run<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let stopped = self.0.lock();
        let done = if stopped.get() { None } else { Some(work()) };
        // The interface loop locks again at once, so a waiting restoration
        // would starve under an unfair release.
        ReentrantMutexGuard::unlock_fair(stopped);
        done
    }

    fn stop(&self, restore: impl FnOnce()) {
        // The panic hook can run inside terminal work on this same thread.
        let stopped = self.0.lock();
        stopped.set(true);
        restore();
    }
}

pub(super) fn run<T>(work: impl FnOnce() -> T) -> Option<T> {
    ACTIVITY.run(work)
}

pub(super) fn stop(restore: impl FnOnce()) {
    ACTIVITY.stop(restore);
}

#[cfg(test)]
mod tests {
    use super::Activity;
    use std::cell::Cell;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn restoration_can_reenter_current_work_and_prevents_later_work() {
        let activity = Activity::new();
        let restored = Cell::new(false);
        assert_eq!(
            activity.run(|| activity.stop(|| restored.set(true))),
            Some(())
        );
        assert!(restored.get());
        assert_eq!(
            activity.run(|| panic!("work after restoration")),
            None::<()>
        );
    }

    #[test]
    fn another_thread_observes_restoration_before_attempting_work() {
        let activity = Arc::new(Activity::new());
        activity.stop(|| {});
        let other = Arc::clone(&activity);
        assert_eq!(thread::spawn(move || other.run(|| 7)).join().unwrap(), None);
    }
}
