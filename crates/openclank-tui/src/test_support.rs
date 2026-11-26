//! Dev-only checkpoints observe actual terminal input and completed loop iterations without replacing the event source.

use std::cell::RefCell;

/// A checkpoint in the real terminal loop.
#[derive(Clone, Copy)]
pub enum Point {
    /// An Enter was received.
    Enter,
    /// Input handling and any resulting engine send have completed.
    Tick,
    /// The operation whose prompt owns the keys once its display is shown
    /// and older input drained; `None` for other input.
    Displayed(Option<openclank_core::record::Op>),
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

/// Reports which prompt owns the keys, once the terminal lets keys answer it.
pub(crate) fn displayed(app: &crate::app::App) {
    if OBSERVER.with_borrow(Option::is_none) {
        return;
    }
    if app.answers_blocked() {
        return;
    }
    at(Point::Displayed(app.answer_context()));
}
