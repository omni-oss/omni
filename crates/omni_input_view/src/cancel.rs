use std::{
    future::poll_fn,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    task::{Poll, Waker},
};

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    waiters: Mutex<Vec<Waker>>,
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
        for waker in waiters {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves once the handle is cancelled. Each pending waiter is woken by
    /// `cancel` and no waiter polls in a loop.
    pub async fn cancelled(&self) {
        poll_fn(|cx| {
            let mut waiters = lock(&self.0.waiters);
            if self.is_cancelled() {
                return Poll::Ready(());
            }
            if !waiters.iter().any(|waker| waker.will_wake(cx.waker())) {
                waiters.push(cx.waker().clone());
            }
            Poll::Pending
        })
        .await
    }
}

fn lock(mutex: &Mutex<Vec<Waker>>) -> MutexGuard<'_, Vec<Waker>> {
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
    fn every_clone_shares_the_flag() {
        let cancel = Cancellation::new();
        let clone = cancel.clone();
        clone.cancel();
        assert!(cancel.is_cancelled());
    }
}
