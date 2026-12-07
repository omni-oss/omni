use std::{
    future::poll_fn,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Poll, Waker},
};

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    next_id: AtomicU64,
    waiters: Mutex<Vec<(u64, Waker)>>,
}

/// Cooperative cancellation shared between clones. [`Cancellation::cancelled`]
/// resolves once the handle is cancelled, waking every waiter.
#[derive(Debug, Clone, Default)]
pub struct Cancellation(Arc<Inner>);

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let waiters = {
            let mut waiters = lock(&self.0.waiters);
            self.0.cancelled.store(true, Ordering::SeqCst);
            std::mem::take(&mut *waiters)
        };
        for (_, waker) in waiters {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves once the handle is cancelled. Each pending waiter is woken by
    /// `cancel` and no waiter polls in a loop.
    pub async fn cancelled(&self) {
        let mut registration = Registration {
            inner: &self.0,
            id: None,
        };
        poll_fn(|cx| {
            let mut waiters = lock(&self.0.waiters);
            if self.is_cancelled() {
                return Poll::Ready(());
            }
            match registration.id {
                Some(id) => {
                    if let Some(entry) =
                        waiters.iter_mut().find(|(entry_id, _)| *entry_id == id)
                        && !entry.1.will_wake(cx.waker())
                    {
                        entry.1 = cx.waker().clone();
                    }
                }
                None => {
                    let id = self.0.next_id.fetch_add(1, Ordering::SeqCst);
                    waiters.push((id, cx.waker().clone()));
                    registration.id = Some(id);
                }
            }
            Poll::Pending
        })
        .await
    }
}

struct Registration<'a> {
    inner: &'a Inner,
    id: Option<u64>,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            lock(&self.inner.waiters).retain(|(entry_id, _)| *entry_id != id);
        }
    }
}

fn lock(mutex: &Mutex<Vec<(u64, Waker)>>) -> MutexGuard<'_, Vec<(u64, Waker)>> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::pin,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll, Wake, Waker},
    };

    use super::Cancellation;

    struct Count(AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn cancelled_is_pending_until_cancel_then_wakes_once() {
        let cancel = Cancellation::new();
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&count));
        let mut cx = Context::from_waker(&waker);
        let mut future = pin!(cancel.cancelled());
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending));
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(count.0.load(Ordering::SeqCst), 0);

        cancel.cancel();
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Ready(())));
    }

    #[test]
    fn a_handle_cancelled_before_polling_is_ready_immediately() {
        let cancel = Cancellation::new();
        cancel.cancel();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut future = pin!(cancel.cancelled());
        assert!(matches!(future.as_mut().poll(&mut cx), Poll::Ready(())));
    }

    #[test]
    fn dropping_a_pending_wait_removes_its_waker() {
        let cancel = Cancellation::new();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        {
            let mut future = pin!(cancel.cancelled());
            assert!(matches!(future.as_mut().poll(&mut cx), Poll::Pending));
            assert_eq!(cancel.0.waiters.lock().unwrap().len(), 1);
        }
        assert!(cancel.0.waiters.lock().unwrap().is_empty());
    }

    #[test]
    fn every_clone_shares_the_flag() {
        let cancel = Cancellation::new();
        let clone = cancel.clone();
        clone.cancel();
        assert!(cancel.is_cancelled());
    }
}
