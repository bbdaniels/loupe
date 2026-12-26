//! The one change callback the services share, in place of SwiftUI's
//! observation: a view that reads an `ObservableObject` redraws on each
//! assignment to a `@Published` property. A service holds a [`Listeners`],
//! calls [`Listeners::notify`] after each write of what Swift publishes, and
//! views add a listener that posts their redraw to the main thread.
//!
//! Listeners run on the thread that wrote, after the write's lock is
//! released, so a listener may read the service it hears.

use std::sync::{Arc, Mutex};

/// One listener: run after each write, on the writing thread.
pub type Listener = Arc<dyn Fn() + Send + Sync>;

/// The listeners of one service, kept for the service's life.
#[derive(Clone, Default)]
pub struct Listeners {
    all: Arc<Mutex<Vec<Listener>>>,
}

impl Listeners {
    pub fn new() -> Self {
        Self::default()
    }

    /// `listener` runs after each later write.
    pub fn add(&self, listener: Listener) {
        self.all.lock().unwrap_or_else(|e| e.into_inner()).push(listener);
    }

    /// Each listener, in the order added. The list is copied first, so a
    /// listener that adds another does not deadlock.
    pub fn notify(&self) {
        let all = self.all.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for listener in all {
            listener();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn each_notify_runs_every_listener_in_the_order_added() {
        let l = Listeners::new();
        let log = Arc::new(Mutex::new(vec![]));
        for i in 0..3 {
            let log = log.clone();
            l.add(Arc::new(move || log.lock().unwrap().push(i)));
        }
        l.notify();
        l.notify();
        assert_eq!(*log.lock().unwrap(), vec![0, 1, 2, 0, 1, 2]);
    }

    #[test]
    fn a_listener_may_add_another_without_deadlock() {
        let l = Listeners::new();
        let n = Arc::new(AtomicUsize::new(0));
        let (l2, n2) = (l.clone(), n.clone());
        l.add(Arc::new(move || {
            let n3 = n2.clone();
            l2.add(Arc::new(move || {
                n3.fetch_add(1, Ordering::SeqCst);
            }));
        }));
        l.notify();
        l.notify();
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_clone_shares_the_listeners() {
        let l = Listeners::new();
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        l.clone().add(Arc::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        }));
        l.notify();
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }
}
