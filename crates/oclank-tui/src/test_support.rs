//! Dev-only checkpoints observe actual terminal input and completed loop iterations without replacing the event source.

use oclank_core::frontend::ShellPromptId;
use std::cell::RefCell;

/// A checkpoint in the real terminal loop.
#[derive(Clone, Copy)]
pub enum Point {
    /// The active shell menu, when it owns keys, at receipt of an Enter.
    Enter(Option<ShellPromptId>),
    /// Scrollback fitting is complete, before the viewport is painted.
    BeforePaint(Option<ShellPromptId>),
    /// Input handling and any resulting engine send have completed.
    Tick,
}

type Observer = Box<dyn FnMut(Point)>;
thread_local! { static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) }; }

/// Installs a checkpoint observer on the thread that runs the real terminal interface.
///
/// # Panics
/// Panics if called by the current observer.
pub fn observe(observer: impl FnMut(Point) + 'static) {
    OBSERVER.with_borrow_mut(|slot| *slot = Some(Box::new(observer)));
}

/// Removes the observer and releases its captured fixture resources.
///
/// # Panics
/// Panics if called by the current observer.
pub fn clear() {
    OBSERVER.with_borrow_mut(|observer| *observer = None);
}

/// Delivers one checkpoint to this thread's fixture observer.
pub(crate) fn at(point: Point) {
    OBSERVER.with_borrow_mut(|observer| {
        if let Some(observer) = observer {
            observer(point);
        }
    });
}
