//! Zero-dependency async wakeup bridge for background desktop services.
//!
//! Background worker threads (`TransferService`, `CatalogService`,
//! `DownloadService`) send events over `std::sync::mpsc` and trigger
//! [`SignalSender::notify`]. The UI shell awaits [`AsyncSignal::notified`] inside
//! a single spawned task per service, completely eliminating idle polling
//! timers when no work is in flight.

#![allow(dead_code)]

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
};

#[derive(Debug, Default)]
struct Inner {
    notified: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

/// Cloneable producer handle handed to worker threads.
#[derive(Clone, Debug)]
pub(crate) struct SignalSender {
    inner: Arc<Inner>,
}

impl SignalSender {
    /// Latches a wakeup notification and wakes the registered task if one is
    /// parked on [`AsyncSignal::notified`].
    pub(crate) fn notify(&self) {
        self.inner.notified.store(true, Ordering::Release);
        let waker = self
            .inner
            .waker
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Single-consumer async wakeup receiver polled by the UI task.
#[derive(Debug)]
pub(crate) struct AsyncSignal {
    inner: Arc<Inner>,
}

impl AsyncSignal {
    /// Creates a connected `(SignalSender, AsyncSignal)` pair.
    pub(crate) fn pair() -> (SignalSender, Self) {
        let inner = Arc::new(Inner::default());
        (
            SignalSender {
                inner: Arc::clone(&inner),
            },
            Self { inner },
        )
    }

    /// Returns a future that resolves once at least one [`SignalSender::notify`]
    /// call has occurred since the last wakeup was consumed.
    pub(crate) fn notified(&mut self) -> Notified<'_> {
        Notified { inner: &self.inner }
    }
}

/// Future returned by [`AsyncSignal::notified`].
#[derive(Debug)]
pub(crate) struct Notified<'a> {
    inner: &'a Arc<Inner>,
}

impl Future for Notified<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // Fast path: consume a notification latched before this poll.
        if self.inner.notified.swap(false, Ordering::AcqRel) {
            return Poll::Ready(());
        }

        // Register our waker before re-checking `notified` so a concurrent
        // `notify()` between the two swaps cannot be lost.
        {
            let mut guard = self
                .inner
                .waker
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            match guard.as_mut() {
                Some(existing) if existing.will_wake(cx.waker()) => {}
                _ => *guard = Some(cx.waker().clone()),
            }
        }

        // Lost-wakeup-free second check after waker registration.
        if self.inner.notified.swap(false, Ordering::AcqRel) {
            let _ = self
                .inner
                .waker
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take();
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

#[derive(Debug, Default)]
struct NotifierSlotInner {
    notifier: Mutex<Option<SignalSender>>,
    pending_before_attach: AtomicBool,
}

/// Shared wakeup slot allowing a service to attach a [`SignalSender`] after
/// construction without changing existing constructor signatures.
#[derive(Clone, Debug, Default)]
pub(crate) struct NotifierSlot {
    inner: Arc<NotifierSlotInner>,
}

impl NotifierSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_signal(signal: SignalSender) -> Self {
        Self {
            inner: Arc::new(NotifierSlotInner {
                notifier: Mutex::new(Some(signal)),
                pending_before_attach: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn set(&self, signal: SignalSender) {
        {
            let mut guard = self
                .inner
                .notifier
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            *guard = Some(signal.clone());
        }
        if self
            .inner
            .pending_before_attach
            .swap(false, Ordering::AcqRel)
        {
            signal.notify();
        }
    }

    pub(crate) fn notify(&self) {
        let signal = self
            .inner
            .notifier
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        if let Some(signal) = signal {
            signal.notify();
        } else {
            self.inner
                .pending_before_attach
                .store(true, Ordering::Release);
        }
    }
}

/// Wrapper around [`mpsc::Sender<T>`] that automatically triggers an attached
/// [`SignalSender`] whenever an event is sent to the UI receiver.
#[derive(Debug)]
pub(crate) struct NotifySender<T> {
    sender: mpsc::Sender<T>,
    slot: NotifierSlot,
}

impl<T> Clone for NotifySender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            slot: self.slot.clone(),
        }
    }
}

impl<T> NotifySender<T> {
    pub(crate) fn new(sender: mpsc::Sender<T>) -> Self {
        Self {
            sender,
            slot: NotifierSlot::new(),
        }
    }

    pub(crate) fn with_slot(sender: mpsc::Sender<T>, slot: NotifierSlot) -> Self {
        Self { sender, slot }
    }

    pub(crate) fn set_notifier(&self, signal: SignalSender) {
        self.slot.set(signal);
    }

    pub(crate) fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.sender.send(value)?;
        self.slot.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AsyncSignal, NotifySender};
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
        thread,
        time::Duration,
    };

    #[derive(Default)]
    struct CountingWake {
        wakes: AtomicUsize,
        parked: Mutex<bool>,
        cv: Condvar,
    }

    impl CountingWake {
        fn wake(&self) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
            let mut parked = self
                .parked
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            *parked = true;
            self.cv.notify_all();
        }

        fn wakes(&self) -> usize {
            self.wakes.load(Ordering::SeqCst)
        }

        fn wait_for_wake(&self, timeout: Duration) -> bool {
            let guard = self
                .parked
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let (mut guard, _) = self
                .cv
                .wait_timeout_while(guard, timeout, |woken| !*woken)
                .unwrap_or_else(|poison| poison.into_inner());
            let woken = *guard;
            *guard = false;
            woken
        }
    }

    fn counting_waker(state: &Arc<CountingWake>) -> Waker {
        unsafe fn clone_raw(data: *const ()) -> RawWaker {
            let arc = unsafe { Arc::from_raw(data.cast::<CountingWake>()) };
            let cloned = Arc::clone(&arc);
            let _ = Arc::into_raw(arc);
            RawWaker::new(Arc::into_raw(cloned).cast::<()>(), &VTABLE)
        }

        unsafe fn wake_raw(data: *const ()) {
            let arc = unsafe { Arc::from_raw(data.cast::<CountingWake>()) };
            arc.wake();
        }

        unsafe fn wake_by_ref_raw(data: *const ()) {
            let arc = unsafe { Arc::from_raw(data.cast::<CountingWake>()) };
            arc.wake();
            let _ = Arc::into_raw(arc);
        }

        unsafe fn drop_raw(data: *const ()) {
            let _ = unsafe { Arc::from_raw(data.cast::<CountingWake>()) };
        }

        static VTABLE: RawWakerVTable =
            RawWakerVTable::new(clone_raw, wake_raw, wake_by_ref_raw, drop_raw);

        let raw = RawWaker::new(Arc::into_raw(Arc::clone(state)).cast::<()>(), &VTABLE);
        unsafe { Waker::from_raw(raw) }
    }

    #[test]
    fn notify_before_await_wakes_immediately() {
        let (tx, mut rx) = AsyncSignal::pair();
        tx.notify();
        tx.notify();

        let state = Arc::new(CountingWake::default());
        let waker = counting_waker(&state);
        let mut cx = Context::from_waker(&waker);

        let mut fut = rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
        // No waker was registered before `notify()`, so it resolves via the
        // latched atomic flag without needing a waker invocation.
        assert_eq!(state.wakes(), 0);
    }

    #[test]
    fn second_poll_blocks_until_next_notify() {
        let (tx, mut rx) = AsyncSignal::pair();
        let state = Arc::new(CountingWake::default());
        let waker = counting_waker(&state);
        let mut cx = Context::from_waker(&waker);

        tx.notify();
        {
            let mut first = rx.notified();
            assert_eq!(Pin::new(&mut first).poll(&mut cx), Poll::Ready(()));
        }

        let mut second = rx.notified();
        assert_eq!(Pin::new(&mut second).poll(&mut cx), Poll::Pending);
        assert_eq!(Pin::new(&mut second).poll(&mut cx), Poll::Pending);
        assert_eq!(state.wakes(), 0);

        tx.notify();
        assert_eq!(state.wakes(), 1);
        assert_eq!(Pin::new(&mut second).poll(&mut cx), Poll::Ready(()));

        let mut third = rx.notified();
        assert_eq!(Pin::new(&mut third).poll(&mut cx), Poll::Pending);
    }

    #[test]
    fn concurrent_burst_does_not_lose_wakeup() {
        let (tx, mut rx) = AsyncSignal::pair();
        let state = Arc::new(CountingWake::default());
        let waker = counting_waker(&state);
        let mut cx = Context::from_waker(&waker);

        for round in 0..32 {
            let mut fut = rx.notified();
            if Pin::new(&mut fut).poll(&mut cx) == Poll::Pending {
                let worker_tx = tx.clone();
                let handle = thread::spawn(move || {
                    for _ in 0..8 {
                        worker_tx.notify();
                    }
                });
                assert!(
                    state.wait_for_wake(Duration::from_secs(2)),
                    "round {round} did not wake within timeout"
                );
                assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
                handle.join().expect("burst thread panicked");
            }
        }
    }

    #[test]
    fn notify_sender_wakes_signal_and_replays_pre_attach_event() {
        let (raw_tx, raw_rx) = mpsc::channel();
        let sender = NotifySender::new(raw_tx);

        // Event sent before a notifier is attached is latched in the slot.
        sender.send("early").expect("send early");

        let (sig_tx, mut sig_rx) = AsyncSignal::pair();
        sender.set_notifier(sig_tx);

        let state = Arc::new(CountingWake::default());
        let waker = counting_waker(&state);
        let mut cx = Context::from_waker(&waker);

        {
            let mut fut = sig_rx.notified();
            assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
        }
        assert_eq!(raw_rx.try_recv().ok(), Some("early"));

        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);

        sender.send("later").expect("send later");
        assert_eq!(state.wakes(), 1);
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
        assert_eq!(raw_rx.try_recv().ok(), Some("later"));
    }
}
