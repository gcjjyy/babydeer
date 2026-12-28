//! Parallel work with results in submission order.
//!
//! Compressing many files at once is easy; writing them to the archive in a
//! deterministic order without buffering everything is what this module is for.

use std::{
    collections::BTreeMap,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
};

use crate::error::{Error, Result};

/// Worker threads that process jobs concurrently and return the results in the
/// order the jobs were submitted.
///
/// ```
/// # use babydeer_core::parallel::OrderedPool;
/// let mut pool = OrderedPool::new(4, |n: u32| Ok(n * n));
/// let mut squares = Vec::new();
/// for n in 0..100 {
///     // Bounded memory: take results out before putting more work in.
///     while pool.is_full() {
///         squares.push(pool.next().unwrap()?);
///     }
///     pool.submit(n);
/// }
/// while let Some(result) = pool.next() {
///     squares.push(result?);
/// }
/// assert!(squares.iter().copied().eq((0..100).map(|n| n * n)));
/// # Ok::<(), babydeer_core::Error>(())
/// ```
pub struct OrderedPool<J, R> {
    jobs: Option<Sender<(u64, J)>>,
    results: Receiver<(u64, Result<R>)>,
    /// Finished results waiting for an earlier one.
    early: BTreeMap<u64, Result<R>>,
    submitted: u64,
    delivered: u64,
    capacity: u64,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl<J, R> fmt::Debug for OrderedPool<J, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrderedPool")
            .field("workers", &self.workers.len())
            .field("in_flight", &(self.submitted - self.delivered))
            .finish_non_exhaustive()
    }
}

impl<J: Send + 'static, R: Send + 'static> OrderedPool<J, R> {
    pub fn new(threads: usize, work: impl Fn(J) -> Result<R> + Send + Sync + 'static) -> Self {
        let threads = threads.max(1);
        let (job_tx, job_rx) = channel::<(u64, J)>();
        let (result_tx, results) = channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let work = Arc::new(work);
        let stop = Arc::new(AtomicBool::new(false));
        let workers = (0..threads)
            .map_while(|_| {
                let (jobs, results, work, stop) = (
                    Arc::clone(&job_rx),
                    result_tx.clone(),
                    Arc::clone(&work),
                    Arc::clone(&stop),
                );
                let worker = std::thread::Builder::new().spawn(move || {
                    loop {
                        let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        let Ok((id, job)) = job else { break };
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        // A panic must not leave the consumer waiting forever.
                        let result = catch_unwind(AssertUnwindSafe(|| work(job)))
                            .unwrap_or_else(|_| Err(Error::internal("a worker thread panicked")));
                        if results.send((id, result)).is_err() {
                            break;
                        }
                    }
                });
                // If the system has no thread left, the others do its work.
                worker.ok()
            })
            .collect();
        OrderedPool {
            jobs: Some(job_tx),
            results,
            early: BTreeMap::new(),
            submitted: 0,
            delivered: 0,
            capacity: threads as u64 * 2,
            stop,
            workers,
        }
    }

    /// Enough work is queued; take a result with [`next`](Self::next) first.
    pub fn is_full(&self) -> bool {
        self.submitted - self.delivered >= self.capacity
    }

    pub fn is_idle(&self) -> bool {
        self.submitted == self.delivered
    }

    pub fn submit(&mut self, job: J) {
        let id = self.submitted;
        self.submitted += 1;
        if let Some(jobs) = &self.jobs {
            // Workers only stop once `jobs` is dropped.
            let _ = jobs.send((id, job));
        }
    }

    /// The next result in order, waiting for it if necessary. `None` when all
    /// submitted jobs have been delivered.
    #[expect(clippy::should_implement_trait, reason = "borrowing semantics differ")]
    pub fn next(&mut self) -> Option<Result<R>> {
        if self.is_idle() {
            return None;
        }
        loop {
            if let Some(result) = self.take_ready() {
                return Some(result);
            }
            match self.results.recv() {
                Ok((id, result)) => {
                    self.early.insert(id, result);
                }
                Err(_) => {
                    self.delivered = self.submitted;
                    return Some(Err(Error::internal("worker threads are gone")));
                }
            }
        }
    }

    /// The next result in order if it is available without waiting.
    pub fn try_next(&mut self) -> Option<Result<R>> {
        while let Ok((id, result)) = self.results.try_recv() {
            self.early.insert(id, result);
        }
        self.take_ready()
    }

    fn take_ready(&mut self) -> Option<Result<R>> {
        let result = self.early.remove(&self.delivered)?;
        self.delivered += 1;
        Some(result)
    }
}

impl<J, R> Drop for OrderedPool<J, R> {
    fn drop(&mut self) {
        // Something went wrong if there are still jobs in the queue. Nobody
        // waits for their results, so the workers only finish what they have
        // begun; closing the channel wakes up those that have nothing to do.
        self.stop.store(true, Ordering::Relaxed);
        self.jobs = None;
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{OnceLock, atomic::AtomicU32};

    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn order_is_kept_even_when_later_jobs_finish_first() {
        let mut pool = OrderedPool::new(4, |n: u64| {
            std::thread::sleep(std::time::Duration::from_millis(8 - n.min(8)));
            Ok(n)
        });
        let mut seen = Vec::new();
        for n in 0..32 {
            while pool.is_full() {
                seen.push(pool.next().unwrap().unwrap());
            }
            pool.submit(n);
            while let Some(r) = pool.try_next() {
                seen.push(r.unwrap());
            }
        }
        while let Some(r) = pool.next() {
            seen.push(r.unwrap());
        }
        assert!(seen.into_iter().eq(0..32));
    }

    #[test]
    fn dropping_the_pool_discards_queued_jobs() {
        let stop = Arc::new(OnceLock::<Arc<AtomicBool>>::new());
        let ran = Arc::new(AtomicU32::new(0));
        let mut pool = {
            let (stop, ran) = (Arc::clone(&stop), Arc::clone(&ran));
            OrderedPool::new(1, move |()| {
                ran.fetch_add(1, Ordering::Relaxed);
                // The first job takes until the pool is being dropped.
                while !stop.wait().load(Ordering::Relaxed) {
                    std::thread::yield_now();
                }
                Ok(())
            })
        };
        for _ in 0..5 {
            pool.submit(());
        }
        while ran.load(Ordering::Relaxed) == 0 {
            std::thread::yield_now();
        }
        stop.set(Arc::clone(&pool.stop)).unwrap();
        drop(pool);
        assert_eq!(ran.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_panicking_job_becomes_an_error() {
        let mut pool = OrderedPool::new(2, |n: u32| {
            assert_ne!(n, 1, "expected by the test");
            Ok(n)
        });
        for n in 0..3 {
            pool.submit(n);
        }
        assert_eq!(pool.next().unwrap().unwrap(), 0);
        assert_eq!(
            pool.next().unwrap().unwrap_err().code(),
            ErrorCode::Internal
        );
        assert_eq!(pool.next().unwrap().unwrap(), 2);
        assert!(pool.next().is_none());
    }
}
