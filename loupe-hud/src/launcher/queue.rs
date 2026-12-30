//! A serial work queue in the place of the GCD queues the Swift Launcher
//! runs its background work on: AppIndex's `work` queue
//! (`DispatchQueue(label: "com.bbdaniels.loupe.launcher.index")`) and the
//! icon preload's `DispatchQueue.global(qos: .utility)`.
//!
//! Two things GCD gives Swift for free are kept here. A dispatch queue
//! always exists, so the work always runs: if the thread cannot be started,
//! each job runs on the caller instead (more slowly, on the main thread),
//! and the caller logs the error once. And GCD drains an autorelease pool
//! around each block: each job runs inside one call of the queue's
//! [`Pool`], which on macOS is `objc2::rc::autoreleasepool` (in
//! `super::appkit`), so the Foundation and AppKit objects a job leaves
//! autoreleased are freed when it ends, not kept for the life of a worker
//! that never exits.

use std::io;
use std::sync::mpsc;

/// One block of work.
pub type Job = Box<dyn FnOnce() + Send>;

/// The scope each job runs in: calls the job once, inside whatever the
/// platform must set up and tear down around a block of work.
pub type Pool = fn(&mut dyn FnMut());

/// No scope: the job is simply called.
pub fn no_pool(job: &mut dyn FnMut()) {
    job()
}

/// What the queue's thread does first: takes the priority Swift gives the
/// queue (`qos:`), which on macOS is `pthread_set_qos_class_self_np` (in
/// `super::appkit`).
pub type Prepare = fn();

/// Starts a named thread running `body`; the real one is [`spawn_thread`].
pub type Spawner = fn(String, Box<dyn FnOnce() + Send>) -> io::Result<()>;

/// `std::thread::Builder` with the label as the thread's name.
pub fn spawn_thread(label: String, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    std::thread::Builder::new().name(label).spawn(body).map(|_| ())
}

/// Jobs run one at a time, in the order given, each inside its own
/// [`Pool`]. Dropping every clone of the queue lets the thread end once
/// the jobs already given have run.
#[derive(Clone)]
pub struct SerialQueue {
    send: Option<mpsc::Sender<Job>>,
    pool: Pool,
}

fn in_pool(pool: Pool, job: Job) {
    let mut job = Some(job);
    pool(&mut || {
        if let Some(job) = job.take() {
            job()
        }
    });
}

impl SerialQueue {
    /// A queue on its own thread named `label`. The error is the thread's
    /// failure to start; the queue then runs each job on the caller.
    pub fn new(label: &str, prepare: Prepare, pool: Pool) -> (Self, Option<io::Error>) {
        Self::with_spawner(label, prepare, pool, spawn_thread)
    }

    pub fn with_spawner(label: &str, prepare: Prepare, pool: Pool, spawn: Spawner) -> (Self, Option<io::Error>) {
        let (send, receive) = mpsc::channel::<Job>();
        let body = Box::new(move || {
            prepare();
            for job in receive {
                in_pool(pool, job)
            }
        });
        match spawn(label.to_string(), body) {
            Ok(()) => (SerialQueue { send: Some(send), pool }, None),
            Err(e) => (SerialQueue { send: None, pool }, Some(e)),
        }
    }

    /// `async`: the job runs on the queue's thread after those given
    /// before it; on the caller, before this returns, when there is no
    /// thread (it did not start, or a job before this one panicked on it).
    pub fn run(&self, job: Job) {
        let job = match &self.send {
            Some(send) => match send.send(job) {
                Ok(()) => return,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        in_pool(self.pool, job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    thread_local! {
        static IN_POOL: Cell<bool> = const { Cell::new(false) };
        static PREPARED: Cell<bool> = const { Cell::new(false) };
    }
    static POOLS: AtomicUsize = AtomicUsize::new(0);

    /// A pool that counts its uses and marks the thread while a job runs.
    fn counting_pool(job: &mut dyn FnMut()) {
        POOLS.fetch_add(1, Ordering::SeqCst);
        IN_POOL.with(|p| p.set(true));
        job();
        IN_POOL.with(|p| p.set(false));
    }

    fn prepared() {
        IN_POOL.with(|p| assert!(!p.get(), "before any job"));
        PREPARED.with(|p| p.set(true));
    }

    fn refuse(_label: String, _body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        Err(io::Error::other("no threads left"))
    }

    #[test]
    fn jobs_run_in_order_on_a_thread_named_by_the_label_each_inside_its_own_pool() {
        let (queue, error) = SerialQueue::new("com.bbdaniels.loupe.launcher.index", prepared, counting_pool);
        assert!(error.is_none());
        let (send, receive) = mpsc::channel();
        let before = POOLS.load(Ordering::SeqCst);
        for i in 0..3 {
            let send = send.clone();
            queue.run(Box::new(move || {
                let name = std::thread::current().name().map(str::to_string);
                let pooled = IN_POOL.with(|p| p.get()) && PREPARED.with(|p| p.get());
                send.send((i, name, pooled)).unwrap();
            }));
        }
        drop(queue);
        drop(send);
        let seen: Vec<_> = receive.iter().collect();
        let name = Some("com.bbdaniels.loupe.launcher.index".to_string());
        assert_eq!(seen, [(0, name.clone(), true), (1, name.clone(), true), (2, name, true)]);
        // Other tests may use the pool at the same time, so at least one
        // pool per job, never fewer.
        assert!(POOLS.load(Ordering::SeqCst) - before >= 3);
    }

    #[test]
    fn a_queue_whose_thread_cannot_start_still_runs_every_job_on_the_caller() {
        let (queue, error) = SerialQueue::with_spawner("loupe-launcher icons", prepared, counting_pool, refuse);
        assert_eq!(error.map(|e| e.to_string()), Some("no threads left".to_string()));
        let caller = std::thread::current().id();
        let seen = Arc::new(Mutex::new(Vec::new()));
        for i in 0..2 {
            let seen = seen.clone();
            queue.run(Box::new(move || {
                let pooled = IN_POOL.with(|p| p.get());
                seen.lock().unwrap().push((i, std::thread::current().id() == caller, pooled));
            }));
        }
        // Run before `run` returned, on this thread, each inside the pool.
        assert_eq!(*seen.lock().unwrap(), [(0, true, true), (1, true, true)]);
        assert!(!IN_POOL.with(|p| p.get()));
        assert!(!PREPARED.with(|p| p.get()), "the caller keeps its own priority");
    }

    #[test]
    fn a_job_after_one_that_killed_the_thread_runs_on_the_caller() {
        let (queue, _) = SerialQueue::new("loupe-launcher test", || {}, no_pool);
        let (send, receive) = mpsc::channel::<()>();
        queue.run(Box::new(move || {
            let _keep = send;
            panic!("a job that panics ends the worker");
        }));
        // The sender inside the panicking job drops as it unwinds.
        assert!(receive.recv().is_err());
        // Wait until the worker has gone, so that `send` fails.
        while queue.send.as_ref().is_some_and(|s| s.send(Box::new(|| {})).is_ok()) {
            std::thread::yield_now();
        }
        let caller = std::thread::current().id();
        let ran_here = Arc::new(Mutex::new(None));
        let slot = ran_here.clone();
        queue.run(Box::new(move || *slot.lock().unwrap() = Some(std::thread::current().id() == caller)));
        assert_eq!(*ran_here.lock().unwrap(), Some(true));
    }
}
