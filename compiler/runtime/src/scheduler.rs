use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Instant;
#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
use std::time::Duration;

struct Pending {
    box_ptr: u64,
    arity3: bool,
}

struct Ready {
    id: i64,
    box_ptr: u64,
    value: u64,
    raw_int: bool,
    err: i64,
    error: i64,
    with_error: bool,
}

struct Timer {
    task_id: i64,
    seq: u64,
    value: u64,
    err: i64,
}

struct State {
    tasks: BTreeMap<i64, Pending>,
    timers: BTreeMap<i64, Timer>,
    heap: BinaryHeap<Reverse<(Instant, u64, i64)>>,
    ready: VecDeque<Ready>,
}

static STATE: Mutex<State> = Mutex::new(State {
    tasks: BTreeMap::new(),
    timers: BTreeMap::new(),
    heap: BinaryHeap::new(),
    ready: VecDeque::new(),
});
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
static TASK_OWNERS: LazyLock<Mutex<BTreeMap<i64, u64>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

pub fn set_task_owner(task: i64, owner: u64) {
    TASK_OWNERS.lock().unwrap_or_else(|e| e.into_inner()).insert(task, owner);
}

#[derive(Clone, Copy)]
pub struct ReadyCall {
    pub box_ptr: u64,
    pub value: u64,
    pub raw_int: bool,
    pub err: i64,
    pub error: i64,
    pub with_error: bool,
}

fn retain_value(value: u64) {
    if value < super::MIN_HEAP_ADDR || value >= 0x4000_0000_0000_0000 {
        return;
    }
    if super::any_box_addr(value).is_some() {
        unsafe { super::rnx_any_retain(value) };
    } else {
        unsafe { super::rnx_retain(value as *mut u8) };
    }
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn next_id() -> i64 {
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if id > 0 {
            return id;
        }
    }
}

fn next_seq() -> u64 {
    loop {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        if seq > 0 {
            return seq;
        }
    }
}

fn promote_due(st: &mut State) {
    if st.heap.is_empty() {
        return;
    }
    let now = Instant::now();
    while st.heap.peek().is_some_and(|Reverse((deadline, _, _))| *deadline <= now) {
        let Some(Reverse((_, seq, id))) = st.heap.pop() else {
            break;
        };
        let Some(timer) = st.timers.remove(&id) else {
            continue;
        };
        if timer.seq != seq {
            unsafe { super::rnx_any_release(timer.value) };
            continue;
        }
        let Some(pending) = st.tasks.remove(&timer.task_id) else {
            unsafe { super::rnx_any_release(timer.value) };
            continue;
        };
        st.ready.push_back(Ready {
            id: timer.task_id,
            box_ptr: pending.box_ptr,
            value: timer.value,
            raw_int: false,
            err: timer.err,
            error: 0,
            with_error: false,
        });
    }
}

pub fn take_native_calls(max: i64) -> Vec<ReadyCall> {
    if max <= 0 {
        return Vec::new();
    }
    let mut st = state();
    promote_due(&mut st);
    let mut owners = TASK_OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    while (out.len() as i64) < max {
        let Some(call) = st.ready.pop_front() else {
            break;
        };
        owners.remove(&call.id);
        out.push(ReadyCall {
            box_ptr: call.box_ptr,
            value: call.value,
            raw_int: call.raw_int,
            err: call.err,
            error: call.error,
            with_error: call.with_error,
        });
    }
    out
}

pub fn take_native_calls_for(max: i64, owner: u64) -> Vec<ReadyCall> {
    if max <= 0 {
        return Vec::new();
    }
    let mut st = state();
    promote_due(&mut st);
    let mut owners = TASK_OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    let mut rest = VecDeque::new();
    for call in std::mem::take(&mut st.ready) {
        if (out.len() as i64) < max && owners.get(&call.id).copied().unwrap_or(0) == owner {
            owners.remove(&call.id);
            out.push(ReadyCall {
                box_ptr: call.box_ptr,
                value: call.value,
                raw_int: call.raw_int,
                err: call.err,
                error: call.error,
                with_error: call.with_error,
            });
        } else {
            rest.push_back(call);
        }
    }
    st.ready = rest;
    out
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
unsafe fn register_task(closure: u64, arity3: bool) -> i64 {
    if closure == 0 {
        return -1;
    }
    unsafe { super::rnx_retain(closure as *mut u8) };
    let id = next_id();
    state().tasks.insert(id, Pending { box_ptr: closure, arity3 });
    id
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register(closure: u64) -> i64 {
    unsafe { register_task(closure, false) }
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register3(closure: u64) -> i64 {
    unsafe { register_task(closure, true) }
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal(task: i64, value: u64, err: i64) -> i64 {
    let mut st = state();
    let Some(pending) = st.tasks.remove(&task) else {
        return -1;
    };
    retain_value(value);
    st.ready.push_back(Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value,
        raw_int: false,
        err,
        error: 0,
        with_error: pending.arity3,
    });
    0
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
pub(crate) fn signal_int(task: i64, result: i64, err: i64) -> i64 {
    let mut st = state();
    let Some(pending) = st.tasks.remove(&task) else {
        return -1;
    };
    st.ready.push_back(Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value: result as u64,
        raw_int: true,
        err,
        error: 0,
        with_error: pending.arity3,
    });
    0
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal_error(
    task: i64,
    value: u64,
    err: i64,
    error: i64,
) -> i64 {
    let Some(pending) = state().tasks.remove(&task) else {
        return -1;
    };
    retain_value(value);
    state().ready.push_back(Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value,
        raw_int: false,
        err,
        error,
        with_error: pending.arity3,
    });
    0
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_after(task: i64, ms: i64, value: u64, err: i64) -> i64 {
    let mut st = state();
    if !st.tasks.contains_key(&task) {
        return -1;
    }
    let id = next_id();
    let seq = next_seq();
    let deadline = Instant::now() + Duration::from_millis(ms.max(0) as u64);
    retain_value(value);
    st.timers.insert(
        id,
        Timer {
            task_id: task,
            seq,
            value,
            err,
        },
    );
    st.heap.push(Reverse((deadline, seq, id)));
    id
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_drain(max: i64) -> i64 {
    let mut count = 0i64;
    while count < max {
        let batch = take_native_calls(max - count);
        if batch.is_empty() {
            break;
        }
        for call in batch {
            unsafe {
                let delivered = if call.raw_int {
                    super::rnx_any_box(super::TAG_INT, call.value)
                } else {
                    call.value
                };
                let argv = if call.with_error {
                    [delivered, call.err as u64, call.error as u64]
                } else {
                    [delivered, call.err as u64, 0]
                };
                let argc = if call.with_error { 3 } else { 2 };
                super::rnx_closure_invoke_many(call.box_ptr as *mut u8, argv.as_ptr(), argc);
                super::rnx_closure_release(call.box_ptr as *mut u8);
                super::rnx_any_release(delivered);
            }
            count += 1;
        }
    }
    count
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_cancel(id: i64) -> i64 {
    let mut st = state();
    TASK_OWNERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    let mut found = false;
    if let Some(timer) = st.timers.remove(&id) {
        found = true;
        unsafe { super::rnx_any_release(timer.value) };
    }
    if let Some(pending) = st.tasks.remove(&id) {
        found = true;
        unsafe { super::rnx_closure_release(pending.box_ptr as *mut u8) };
    }
    if let Some(pos) = st.ready.iter().position(|r| r.id == id) {
        if let Some(call) = st.ready.remove(pos) {
            found = true;
            unsafe {
                super::rnx_closure_release(call.box_ptr as *mut u8);
                if !call.raw_int {
                    super::rnx_any_release(call.value);
                }
            }
        }
    }
    if found {
        0
    } else {
        -1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOG: Mutex<Vec<(u64, i64)>> = Mutex::new(Vec::new());
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    extern "C" fn log_cb(value: u64, err: u64) -> u64 {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).push((value, err as i64));
        0
    }

    extern "C" fn error_cb(value: u64, err: u64, error: u64) -> u64 {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).push((value, err as i64));
        LOG.lock().unwrap_or_else(|e| e.into_inner()).push((error, 0));
        0
    }

    extern "C" fn reentrant_cb(value: u64, err: u64) -> u64 {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).push((value, err as i64));
        if value == 1 {
            let box_ptr = unsafe { crate::native::rnx_closure_new(5003, 0) };
            let id = unsafe { __rnx_sched_register(box_ptr as u64) };
            unsafe { __rnx_sched_signal(id, 2, 0) };
        }
        0
    }

    fn add_box(fid: u64, addr: usize) -> u64 {
        crate::native::rnx_closure_register(fid, addr);
        let box_ptr = unsafe { crate::native::rnx_closure_new(fid, 0) };
        assert!(!box_ptr.is_null());
        box_ptr as u64
    }

    fn reset() {
        let mut st = state();
        st.tasks.clear();
        st.timers.clear();
        st.heap.clear();
        st.ready.clear();
        TASK_OWNERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        LOG.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn logged() -> Vec<(u64, i64)> {
        LOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[test]
    fn ready_queue_is_fifo_by_signal_order() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5000, log_cb as *const () as usize);
        let b = add_box(5001, log_cb as *const () as usize);
        let ta = unsafe { __rnx_sched_register(a) };
        let tb = unsafe { __rnx_sched_register(b) };
        assert!(ta > 0 && tb > ta);
        unsafe {
            assert_eq!(__rnx_sched_signal(tb, 20, 0), 0);
            assert_eq!(__rnx_sched_signal(ta, 10, 7), 0);
            assert_eq!(__rnx_sched_drain(10), 2);
        }
        assert_eq!(logged(), vec![(20, 0), (10, 7)]);
    }

    #[test]
    fn error_signal_delivers_handle_as_third_argument() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5011, error_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register3(a) };
        unsafe {
            assert_eq!(__rnx_sched_signal_error(t, 7, 1, 42), 0);
            assert_eq!(__rnx_sched_drain(10), 1);
        }
        assert_eq!(logged(), vec![(7, 1), (42, 0)]);
    }

    #[test]
    fn first_signal_wins() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5010, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            assert_eq!(__rnx_sched_signal(t, 1, 0), 0);
            assert_eq!(__rnx_sched_signal(t, 2, 0), -1);
            assert_eq!(__rnx_sched_drain(10), 1);
        }
        assert_eq!(logged(), vec![(1, 0)]);
    }

    #[test]
    fn drain_is_reentrant() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        crate::native::rnx_closure_register(5003, reentrant_cb as *const () as usize);
        let a = add_box(5020, reentrant_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            assert_eq!(__rnx_sched_signal(t, 1, 0), 0);
            assert_eq!(__rnx_sched_drain(10), 2);
        }
        assert_eq!(logged(), vec![(1, 0), (2, 0)]);
    }

    #[test]
    fn timers_use_deadline_then_insertion_order() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5030, log_cb as *const () as usize);
        let b = add_box(5031, log_cb as *const () as usize);
        let ta = unsafe { __rnx_sched_register(a) };
        let tb = unsafe { __rnx_sched_register(b) };
        unsafe {
            assert!(__rnx_sched_after(ta, 0, 11, 0) > 0);
            assert!(__rnx_sched_after(tb, 0, 22, 0) > 0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(__rnx_sched_drain(10), 2);
        }
        assert_eq!(logged(), vec![(11, 0), (22, 0)]);
    }

    #[test]
    fn timer_for_signalled_task_is_skipped() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5040, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            assert!(__rnx_sched_after(t, 0, 11, 0) > 0);
            assert_eq!(__rnx_sched_signal(t, 33, 1), 0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(__rnx_sched_drain(10), 1);
        }
        assert_eq!(logged(), vec![(33, 1)]);
    }

    #[test]
    fn cancel_blocks_later_signals() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5050, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            assert_eq!(__rnx_sched_cancel(t), 0);
            assert_eq!(__rnx_sched_signal(t, 1, 0), -1);
            assert_eq!(__rnx_sched_drain(10), 0);
            assert_eq!(__rnx_sched_cancel(t), -1);
        }
        assert!(logged().is_empty());
    }

    #[test]
    fn cancel_removes_queued_call() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5060, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            assert_eq!(__rnx_sched_signal(t, 1, 0), 0);
            assert_eq!(__rnx_sched_cancel(t), 0);
            assert_eq!(__rnx_sched_drain(10), 0);
        }
        assert!(logged().is_empty());
    }
}
