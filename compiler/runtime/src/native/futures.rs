use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};

#[repr(C)]
pub struct FutureOutcome {
    pub flag: i64,
    pub value: u64,
    pub error: i64,
}

type PollFn = unsafe extern "C" fn(*mut u8, *const (), *mut FutureOutcome);
type DropFn = unsafe extern "C" fn(*mut u8);

struct FutureEntry {
    future: *mut u8,
    poll_fn: PollFn,
    drop_fn: DropFn,
    poll_task: i64,
    done_task: i64,
    live: Arc<AtomicBool>,
    waker: Waker,
    poll_lock: Mutex<()>,
    dropped: AtomicBool,
}

// The per-entry lock serializes poll_fn against drop_fn; a shard lock is
// only held long enough to insert, clone, or remove the entry Arc.
unsafe impl Send for FutureEntry {}
unsafe impl Sync for FutureEntry {}

struct TaskWaker {
    id: i64,
    poll_task: i64,
    live: Arc<AtomicBool>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.live.load(Ordering::SeqCst) {
            return;
        }
        super::scheduler::signal_int(self.poll_task, self.id, 0);
    }
}

const FUTURE_SHARDS: usize = 16;

fn reg_shard(key: u64) -> usize {
    ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 60) as usize
}

static FUTURES: std::sync::LazyLock<Vec<Mutex<BTreeMap<i64, Arc<FutureEntry>>>>> =
    std::sync::LazyLock::new(|| {
        (0..FUTURE_SHARDS)
            .map(|_| Mutex::new(BTreeMap::new()))
            .collect()
    });
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

fn future_shard(id: i64) -> &'static Mutex<BTreeMap<i64, Arc<FutureEntry>>> {
    &FUTURES[reg_shard(id as u64)]
}

fn table(id: i64) -> std::sync::MutexGuard<'static, BTreeMap<i64, Arc<FutureEntry>>> {
    future_shard(id).lock().unwrap_or_else(|e| e.into_inner())
}

// FUTURES entries store no outcome word: FutureOutcome is a stack local in
// poll_entry until it is signalled to the done scheduler task, and
// FutureEntry.future is an opaque Rust future pointer, not a tracked heap
// word. The snapshot is therefore always empty; signalled outcomes are
// covered by heap_root_words_scheduler, and values still inside the opaque
// future or on a native stack are not enumerable from here. This set alone
// is never sufficient to free from.
pub(crate) fn heap_root_words_futures() -> Vec<usize> {
    Vec::new()
}

fn next_id() -> i64 {
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if id > 0 {
            return id;
        }
    }
}

fn claim_drop(entry: &FutureEntry) -> bool {
    !entry.dropped.swap(true, Ordering::SeqCst)
}

fn poll_entry(entry: &Arc<FutureEntry>, id: i64) -> i64 {
    let _guard = entry.poll_lock.lock().unwrap_or_else(|e| e.into_inner());
    if entry.dropped.load(Ordering::SeqCst) {
        return -1;
    }
    let ctx = Context::from_waker(&entry.waker);
    let mut out = FutureOutcome { flag: 0, value: 0, error: 0 };
    unsafe {
        (entry.poll_fn)(entry.future, &ctx as *const Context<'_> as *const (), &mut out);
    }
    if out.flag == 0 {
        return 0;
    }
    if out.flag != 1 && out.flag != 2 {
        return -1;
    }
    entry.live.store(false, Ordering::SeqCst);
    if claim_drop(entry) {
        unsafe { (entry.drop_fn)(entry.future) };
    }
    let done_task = entry.done_task;
    let poll_task = entry.poll_task;
    drop(_guard);
    table(id).remove(&id);
    let err = if out.flag == 2 { 1 } else { 0 };
    unsafe {
        super::scheduler::__rnx_sched_cancel(poll_task);
        if out.flag == 2 {
            super::scheduler::__rnx_sched_signal_error(done_task, out.value, err, out.error);
        } else {
            super::scheduler::__rnx_sched_signal(done_task, out.value, err);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_start(
    poll_task: i64,
    done_task: i64,
    ptr: i64,
    poll_fn: i64,
    drop_fn: i64,
) -> i64 {
    if poll_task <= 0 || done_task <= 0 || ptr <= 0 || poll_fn <= 0 || drop_fn <= 0 {
        return -1;
    }
    let poll_fn: PollFn = unsafe { std::mem::transmute(poll_fn as u64) };
    let drop_fn: DropFn = unsafe { std::mem::transmute(drop_fn as u64) };
    let id = next_id();
    let live = Arc::new(AtomicBool::new(true));
    let waker = Waker::from(Arc::new(TaskWaker {
        id,
        poll_task,
        live: Arc::clone(&live),
    }));
    let entry = Arc::new(FutureEntry {
        future: ptr as *mut u8,
        poll_fn,
        drop_fn,
        poll_task,
        done_task,
        live,
        waker,
        poll_lock: Mutex::new(()),
        dropped: AtomicBool::new(false),
    });
    table(id).insert(id, Arc::clone(&entry));
    let _ = poll_entry(&entry, id);
    id
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_poll(id: i64) -> i64 {
    let Some(entry) = table(id).get(&id).cloned() else {
        return -1;
    };
    poll_entry(&entry, id)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_cancel(id: i64) -> i64 {
    let Some(entry) = table(id).remove(&id) else {
        return -1;
    };
    entry.live.store(false, Ordering::SeqCst);
    {
        let _guard = entry.poll_lock.lock().unwrap_or_else(|e| e.into_inner());
        if claim_drop(&entry) {
            unsafe { (entry.drop_fn)(entry.future) };
        }
    }
    unsafe {
        super::scheduler::__rnx_sched_cancel(entry.poll_task);
        super::scheduler::__rnx_sched_cancel(entry.done_task);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::Poll;
    use std::time::Duration;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct TestFuture {
        polls: Arc<AtomicI64>,
        drops: Arc<AtomicI64>,
        saved: Arc<Mutex<Option<Waker>>>,
        wake_first: i64,
        ready_at: i64,
    }

    impl Future for TestFuture {
        type Output = i64;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i64> {
            let this = self.get_mut();
            let n = this.polls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                *this.saved.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
                for _ in 0..this.wake_first {
                    cx.waker().wake_by_ref();
                }
            }
            if n >= this.ready_at {
                Poll::Ready(42)
            } else {
                Poll::Pending
            }
        }
    }

    impl Drop for TestFuture {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    unsafe extern "C" fn test_poll(ptr: *mut u8, ctx: *const (), out: *mut FutureOutcome) {
        unsafe {
            let fut = &mut *(ptr as *mut Pin<Box<TestFuture>>);
            let ctx = &mut *(ctx as *mut Context<'_>);
            match fut.as_mut().poll(ctx) {
                Poll::Ready(v) => {
                    (*out).flag = 1;
                    (*out).value = v as u64;
                    (*out).error = 0;
                }
                Poll::Pending => {
                    (*out).flag = 0;
                    (*out).value = 0;
                    (*out).error = 0;
                }
            }
        }
    }

    unsafe extern "C" fn test_drop(ptr: *mut u8) {
        unsafe {
            drop(Box::from_raw(ptr as *mut Pin<Box<TestFuture>>));
        }
    }

    struct ThreadWokenFuture {
        polls: Arc<AtomicI64>,
        drops: Arc<AtomicI64>,
        woke: std::sync::mpsc::Sender<()>,
    }

    impl Future for ThreadWokenFuture {
        type Output = i64;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i64> {
            let n = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
            if n > 1 {
                return Poll::Ready(42);
            }
            let waker = cx.waker().clone();
            let woke = self.woke.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                waker.wake();
                let _ = woke.send(());
            });
            Poll::Pending
        }
    }

    impl Drop for ThreadWokenFuture {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    unsafe extern "C" fn thread_poll(ptr: *mut u8, ctx: *const (), out: *mut FutureOutcome) {
        unsafe {
            let fut = &mut *(ptr as *mut Pin<Box<ThreadWokenFuture>>);
            let ctx = &mut *(ctx as *mut Context<'_>);
            match fut.as_mut().poll(ctx) {
                Poll::Ready(v) => {
                    (*out).flag = 1;
                    (*out).value = v as u64;
                    (*out).error = 0;
                }
                Poll::Pending => {
                    (*out).flag = 0;
                    (*out).value = 0;
                    (*out).error = 0;
                }
            }
        }
    }

    unsafe extern "C" fn thread_drop(ptr: *mut u8) {
        unsafe {
            drop(Box::from_raw(ptr as *mut Pin<Box<ThreadWokenFuture>>));
        }
    }

    extern "C" fn poll_cb(value: u64, _err: u64) -> u64 {
        assert_eq!(unsafe { super::super::rnx_any_tag(value) }, super::super::TAG_INT as u64);
        let id = unsafe { super::super::rnx_any_unbox(value) } as i64;
        unsafe { __rnx_future_poll(id) };
        0
    }

    fn make_future(wake_first: i64, ready_at: i64) -> (i64, Arc<AtomicI64>, Arc<AtomicI64>, Arc<Mutex<Option<Waker>>>) {
        let polls = Arc::new(AtomicI64::new(0));
        let drops = Arc::new(AtomicI64::new(0));
        let saved = Arc::new(Mutex::new(None));
        let fut = TestFuture {
            polls: Arc::clone(&polls),
            drops: Arc::clone(&drops),
            saved: Arc::clone(&saved),
            wake_first,
            ready_at,
        };
        let pinned: Pin<Box<TestFuture>> = Box::pin(fut);
        let ptr = Box::into_raw(Box::new(pinned)) as i64;
        (ptr, polls, drops, saved)
    }

    fn add_poll_task(fid: u64) -> i64 {
        super::super::rnx_closure_register(fid, poll_cb as *const () as usize);
        let box_ptr = unsafe { super::super::rnx_closure_new(fid, 0) };
        assert!(!box_ptr.is_null());
        unsafe { super::super::scheduler::__rnx_sched_register(box_ptr as u64) }
    }

    #[test]
    fn start_polls_once_and_ready_drops_future() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (ptr, polls, drops, _saved) = make_future(0, 1);
        let id = unsafe { __rnx_future_start(10, 11, ptr, test_poll as *const () as i64, test_drop as *const () as i64) };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { __rnx_future_poll(id) }, -1);
    }

    #[test]
    fn wake_from_poll_schedules_another_poll() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task = add_poll_task(7000);
        let (ptr, polls, drops, _saved) = make_future(1, 2);
        let id = unsafe { __rnx_future_start(task, 11, ptr, test_poll as *const () as i64, test_drop as *const () as i64) };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!(unsafe { super::super::scheduler::__rnx_sched_drain(4) }, 1);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn first_wake_wins() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task = add_poll_task(7001);
        let (ptr, polls, drops, _saved) = make_future(2, 3);
        let id = unsafe { __rnx_future_start(task, 11, ptr, test_poll as *const () as i64, test_drop as *const () as i64) };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { super::super::scheduler::__rnx_sched_drain(4) }, 1);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(unsafe { __rnx_future_cancel(id) }, 0);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn helper_thread_wake_resumes_suspended_future() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task = add_poll_task(7003);
        let polls = Arc::new(AtomicI64::new(0));
        let drops = Arc::new(AtomicI64::new(0));
        let (woke, recv_woke) = std::sync::mpsc::channel();
        let fut = ThreadWokenFuture {
            polls: Arc::clone(&polls),
            drops: Arc::clone(&drops),
            woke,
        };
        let pinned: Pin<Box<ThreadWokenFuture>> = Box::pin(fut);
        let ptr = Box::into_raw(Box::new(pinned)) as i64;
        let id = unsafe {
            __rnx_future_start(task, 11, ptr, thread_poll as *const () as i64, thread_drop as *const () as i64)
        };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        recv_woke.recv_timeout(Duration::from_secs(2)).expect("helper thread did not wake");
        assert_eq!(unsafe { super::super::scheduler::__rnx_sched_drain(4) }, 1);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancel_drops_future_and_blocks_later_wakes() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task = add_poll_task(7002);
        let (ptr, polls, drops, saved) = make_future(0, 2);
        let id = unsafe { __rnx_future_start(task, 11, ptr, test_poll as *const () as i64, test_drop as *const () as i64) };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { __rnx_future_cancel(id) }, 0);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { __rnx_future_poll(id) }, -1);
        let waker = saved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("future saved a waker");
        waker.wake();
        assert_eq!(unsafe { super::super::scheduler::__rnx_sched_drain(4) }, 0);
    }

    #[test]
    fn sharded_futures_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || unsafe {
                    for i in 0..ITERS {
                        let base = 9_000_000i64 + (t as i64) * 100_000 + (i as i64) * 2;
                        let (ptr, polls, drops, saved) = make_future(0, i64::MAX / 2);
                        let id = __rnx_future_start(base, base + 1, ptr, test_poll as *const () as i64, test_drop as *const () as i64);
                        assert!(id > 0);
                        assert_eq!(polls.load(Ordering::SeqCst), 1);
                        assert!(std::ptr::eq(future_shard(id), &FUTURES[reg_shard(id as u64)]));
                        let first = table(id).get(&id).cloned().expect("future missing after start");
                        let second = table(id).get(&id).cloned().expect("future missing on lookup");
                        assert!(Arc::ptr_eq(&first, &second));
                        assert_eq!(__rnx_future_poll(id), 0);
                        assert_eq!(polls.load(Ordering::SeqCst), 2);
                        assert!(Arc::ptr_eq(&table(id).get(&id).cloned().expect("future missing after poll"), &first));
                        let waker = saved.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("future saved a waker");
                        waker.wake();
                        assert_eq!(__rnx_future_cancel(id), 0);
                        assert_eq!(drops.load(Ordering::SeqCst), 1);
                        assert_eq!(__rnx_future_poll(id), -1);
                        assert_eq!(__rnx_future_cancel(id), -1);
                        assert!(table(id).get(&id).is_none());
                    }
                });
            }
        });
    }

    #[test]
    fn root_words_snapshot_is_empty_for_pending_and_cancelled_futures() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (ptr, polls, drops, _saved) = make_future(0, i64::MAX / 2);
        let id = unsafe { __rnx_future_start(10, 11, ptr, test_poll as *const () as i64, test_drop as *const () as i64) };
        assert!(id > 0);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        let roots = heap_root_words_futures();
        assert!(roots.is_empty(), "pending future produced roots: {roots:x?}");
        assert!(!roots.contains(&(ptr as usize)), "opaque future ptr kept as root");
        assert_eq!(unsafe { __rnx_future_cancel(id) }, 0);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(heap_root_words_futures().is_empty());
    }

    #[test]
    fn root_words_snapshot_during_concurrent_start_cancel() {
        std::thread::scope(|s| {
            for t in 0..8i64 {
                s.spawn(move || unsafe {
                    for i in 0..100 {
                        let base = 9_500_000i64 + t * 100_000 + i * 2;
                        let (ptr, _polls, _drops, _saved) = make_future(0, i64::MAX / 2);
                        let id = __rnx_future_start(base, base + 1, ptr, test_poll as *const () as i64, test_drop as *const () as i64);
                        assert!(id > 0);
                        assert_eq!(__rnx_future_cancel(id), 0);
                    }
                });
            }
            for _ in 0..200 {
                assert!(heap_root_words_futures().is_empty());
            }
        });
    }
}
