use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use super::common::IntHashMap;
use std::sync::Mutex;
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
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
    seq: u64,
    owner: u64,
}

struct Timer {
    task_id: i64,
    seq: u64,
    value: u64,
    err: i64,
}

#[derive(Default)]
struct ReadyQueue {
    by_owner: IntHashMap<u64, VecDeque<Ready>>,
    by_id: IntHashMap<i64, u64>,
}

impl ReadyQueue {
    fn new() -> ReadyQueue {
        ReadyQueue {
            by_owner: IntHashMap::default(),
            by_id: IntHashMap::default(),
        }
    }

    fn is_empty(&self) -> bool {
        self.by_owner.is_empty()
    }

    fn clear(&mut self) {
        self.by_owner.clear();
        self.by_id.clear();
    }

    fn push(&mut self, owner: u64, mut call: Ready) {
        call.seq = next_seq();
        call.owner = owner;
        self.by_id.insert(call.id, owner);
        self.by_owner.entry(owner).or_default().push_back(call);
    }

    fn min_owner_by_seq(&self) -> Option<u64> {
        let mut best: Option<(u64, u64)> = None;
        for (&owner, queue) in self.by_owner.iter() {
            let Some(front) = queue.front() else {
                continue;
            };
            if best.is_none_or(|(seq, _)| front.seq < seq) {
                best = Some((front.seq, owner));
            }
        }
        best.map(|(_, owner)| owner)
    }

    fn valid_head_seq(&self) -> Option<u64> {
        let owner = self.min_owner_by_seq()?;
        self.by_owner.get(&owner).and_then(|queue| queue.front()).map(|call| call.seq)
    }

    fn pop_front_any(&mut self) -> Option<Ready> {
        let owner = self.min_owner_by_seq()?;
        let call = {
            let queue = self.by_owner.get_mut(&owner)?;
            let call = queue.pop_front()?;
            if queue.is_empty() {
                self.by_owner.remove(&owner);
            }
            call
        };
        self.by_id.remove(&call.id);
        Some(call)
    }

    fn take_for(&mut self, owner: u64, max: i64) -> Vec<Ready> {
        let mut out = Vec::new();
        while (out.len() as i64) < max {
            let call = {
                let Some(queue) = self.by_owner.get_mut(&owner) else {
                    break;
                };
                let Some(call) = queue.pop_front() else {
                    break;
                };
                if queue.is_empty() {
                    self.by_owner.remove(&owner);
                }
                call
            };
            self.by_id.remove(&call.id);
            out.push(call);
        }
        out
    }

    fn remove_from(&mut self, owner: u64, id: i64) -> Option<Ready> {
        let call = {
            let queue = self.by_owner.get_mut(&owner)?;
            let pos = queue.iter().position(|r| r.id == id)?;
            let call = queue.remove(pos)?;
            if queue.is_empty() {
                self.by_owner.remove(&owner);
            }
            call
        };
        self.by_id.remove(&id);
        Some(call)
    }

    fn remove_id(&mut self, id: i64) -> Option<Ready> {
        let owner = self.by_id.get(&id).copied()?;
        self.remove_from(owner, id)
    }

    fn move_owner(&mut self, id: i64, to: u64) {
        let Some(from) = self.by_id.get(&id).copied() else {
            return;
        };
        if from == to {
            return;
        }
        let Some(mut call) = self.remove_from(from, id) else {
            return;
        };
        call.owner = to;
        self.by_id.insert(id, to);
        let seq = call.seq;
        let queue = self.by_owner.entry(to).or_default();
        let pos = queue.iter().position(|r| r.seq > seq).unwrap_or(queue.len());
        queue.insert(pos, call);
    }
}

struct State {
    tasks: IntHashMap<i64, Pending>,
    timers: IntHashMap<i64, Timer>,
    heap: BinaryHeap<Reverse<(Instant, u64, i64)>>,
    ready: ReadyQueue,
    owners: IntHashMap<i64, u64>,
}

impl State {
    fn new() -> State {
        State {
            tasks: IntHashMap::default(),
            timers: IntHashMap::default(),
            heap: BinaryHeap::new(),
            ready: ReadyQueue::new(),
            owners: IntHashMap::default(),
        }
    }
}

const SHARD_COUNT: usize = 4;

// Single-task operations lock only shard(task). Global-order operations
// (pop_front_any merge, timer promotion, take batches) lock every shard in
// index order; no path acquires a shard while holding a later-indexed one.
static SHARDS: std::sync::LazyLock<[Mutex<State>; SHARD_COUNT]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|_| Mutex::new(State::new())));
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

const WAKE_SLOTS: usize = 64;
const ANY_SLOT: usize = WAKE_SLOTS;

struct WakeSlot {
    generation: Mutex<u64>,
    cv: Condvar,
}

static WAKE_TABLE: [WakeSlot; WAKE_SLOTS + 1] =
    [const { WakeSlot { generation: Mutex::new(0), cv: Condvar::new() } }; WAKE_SLOTS + 1];
static WAKE_PENDING: [AtomicBool; WAKE_SLOTS + 1] =
    [const { AtomicBool::new(false) }; WAKE_SLOTS + 1];
static ANY_WAITERS: AtomicUsize = AtomicUsize::new(0);

struct AnyWaiterGuard(bool);

impl AnyWaiterGuard {
    fn new(active: bool) -> Self {
        if active {
            ANY_WAITERS.fetch_add(1, Ordering::SeqCst);
        }
        Self(active)
    }
}

impl Drop for AnyWaiterGuard {
    fn drop(&mut self) {
        if self.0 {
            ANY_WAITERS.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

// A task runs only on the thread that registered it: drain takes just
// the calling thread's owner id, so two threads never execute two
// continuations of one task family (for example one server's accept
// loop and its connection tasks) at the same time.
#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
thread_local! {
    static SCHED_OWNER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
static NEXT_SCHED_OWNER: AtomicU64 = AtomicU64::new(1);

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
fn sched_owner() -> u64 {
    SCHED_OWNER.with(|owner| {
        let current = owner.get();
        if current != 0 {
            return current;
        }
        loop {
            let next = NEXT_SCHED_OWNER.fetch_add(1, Ordering::Relaxed);
            if next != 0 {
                owner.set(next);
                return next;
            }
        }
    })
}


static ACTIVE_WAITERS: AtomicI64 = AtomicI64::new(0);
static INLINE_WAITER_COUNT: AtomicUsize = AtomicUsize::new(0);

fn wake_slot(slot: usize) {
    if WAKE_PENDING[slot].load(Ordering::SeqCst) {
        return;
    }
    let mut generation = WAKE_TABLE[slot].generation.lock().unwrap_or_else(|e| e.into_inner());
    if WAKE_PENDING[slot].swap(true, Ordering::SeqCst) {
        return;
    }
    *generation = generation.wrapping_add(1);
    WAKE_TABLE[slot].cv.notify_all();
    drop(generation);
}

pub(crate) fn poke_owner(owner: u64) {
    #[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
    if owner != 0 && SCHED_OWNER.with(|o| o.get() == owner) {
        return;
    }
    let inline_waiting = INLINE_WAITER_COUNT.load(Ordering::SeqCst) > 0;
    if ACTIVE_WAITERS.load(Ordering::SeqCst) == 0 && !inline_waiting {
        return;
    }
    let slot = (owner as usize) & (WAKE_SLOTS - 1);
    wake_slot(slot);
    if ANY_WAITERS.load(Ordering::SeqCst) > 0 {
        wake_slot(ANY_SLOT);
    }
    if inline_waiting {
        super::reactor::notify_owner_poke(owner);
    }
}

pub(crate) fn poke_activity() {
    let inline_waiting = INLINE_WAITER_COUNT.load(Ordering::SeqCst) > 0;
    if ACTIVE_WAITERS.load(Ordering::SeqCst) == 0 && !inline_waiting {
        return;
    }
    for slot in 0..=WAKE_SLOTS {
        wake_slot(slot);
    }
    if inline_waiting {
        super::reactor::notify_all_inline_pokes();
    }
}


#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_poke() -> i64 {
    poke_activity();
    1
}

fn owner_has_pending(owner: u64) -> bool {
    let guards = all_shards();
    guards.iter().any(|st| {
        st.ready.by_owner.get(&owner).is_some_and(|queue| !queue.is_empty())
            || st.owners.values().any(|&o| o == owner)
    })
}

fn ready_work_pending_for(owner: u64, any_waiter: bool) -> bool {
    let guards = all_shards();
    guards.iter().any(|st| {
        st.ready.by_owner.get(&owner).is_some_and(|queue| !queue.is_empty())
            || (any_waiter && !st.ready.is_empty())
    })
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
fn next_timer_delay() -> Option<Duration> {
    let guards = all_shards();
    let now = Instant::now();
    let mut best: Option<Instant> = None;
    for st in guards.iter() {
        if let Some(Reverse((deadline, _, _))) = st.heap.peek() {
            if best.is_none_or(|b| *deadline < b) {
                best = Some(*deadline);
            }
        }
    }
    best.map(|d| d.saturating_duration_since(now))
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_wait_activity(timeout_ms: i64) -> i64 {
    let bound: Option<Instant> = if timeout_ms < 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(timeout_ms as u64))
    };
    let owner = sched_owner();
    super::reactor::bind_owner(owner);
    let any_waiter = !owner_has_pending(owner);
    let _any_guard = AnyWaiterGuard::new(any_waiter);
    let slot = if any_waiter { ANY_SLOT } else { (owner as usize) & (WAKE_SLOTS - 1) };
    let mut generation = WAKE_TABLE[slot].generation.lock().unwrap_or_else(|e| e.into_inner());
    WAKE_PENDING[slot].store(false, Ordering::SeqCst);
    let start = *generation;
    loop {
        if ready_work_pending_for(owner, any_waiter) {
            return 1;
        }
        if *generation != start {
            return 1;
        }
        let now = Instant::now();
        let wake_at = match (bound, next_timer_delay()) {
            (Some(b), Some(d)) => Some(b.min(now + d)),
            (Some(b), None) => Some(b),
            (None, Some(d)) => Some(now + d),
            (None, None) => None,
        };
        if let Some(at) = wake_at
            && at <= now
        {
            return if ready_work_pending_for(owner, any_waiter) { 1 } else { 0 };
        }
        if !super::reactor::reactor_thread_active() {
            let wait = Some(
                wake_at
                    .map(|at| at.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_millis(100)),
            );
            INLINE_WAITER_COUNT.fetch_add(1, Ordering::SeqCst);
            drop(generation);
            let polled = super::reactor::poll_inline(wait);
            INLINE_WAITER_COUNT.fetch_sub(1, Ordering::SeqCst);
            generation = WAKE_TABLE[slot].generation.lock().unwrap_or_else(|e| e.into_inner());
            if polled {
                if ready_work_pending_for(owner, any_waiter) || *generation != start {
                    return 1;
                }
                if let Some(at) = wake_at
                    && Instant::now() >= at
                {
                    return if ready_work_pending_for(owner, any_waiter) { 1 } else { 0 };
                }
                continue;
            }
            if ready_work_pending_for(owner, any_waiter) || *generation != start {
                return 1;
            }
        }
        let now = Instant::now();
        let wake_at = match (bound, next_timer_delay()) {
            (Some(b), Some(d)) => Some(b.min(now + d)),
            (Some(b), None) => Some(b),
            (None, Some(d)) => Some(now + d),
            (None, None) => None,
        };
        match wake_at {
            None => {
                ACTIVE_WAITERS.fetch_add(1, Ordering::SeqCst);
                if ready_work_pending_for(owner, any_waiter) || *generation != start {
                    ACTIVE_WAITERS.fetch_sub(1, Ordering::SeqCst);
                    return 1;
                }
                // Bounded wait: a lost poke must not park this thread
                // forever; the loop rechecks ready work every 100ms.
                let (guard, _) = WAKE_TABLE[slot]
                    .cv
                    .wait_timeout(generation, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner());
                generation = guard;
                ACTIVE_WAITERS.fetch_sub(1, Ordering::SeqCst);
                WAKE_PENDING[slot].store(false, Ordering::SeqCst);
            }
            Some(at) => {
                if at <= now {
                    return if ready_work_pending_for(owner, any_waiter) { 1 } else { 0 };
                }
                ACTIVE_WAITERS.fetch_add(1, Ordering::SeqCst);
                if ready_work_pending_for(owner, any_waiter) || *generation != start {
                    ACTIVE_WAITERS.fetch_sub(1, Ordering::SeqCst);
                    return 1;
                }
                let (guard, outcome) = WAKE_TABLE[slot]
                    .cv
                    .wait_timeout(generation, at - now)
                    .unwrap_or_else(|e| e.into_inner());
                ACTIVE_WAITERS.fetch_sub(1, Ordering::SeqCst);
                WAKE_PENDING[slot].store(false, Ordering::SeqCst);
                generation = guard;
                if outcome.timed_out() && *generation == start {
                    return if ready_work_pending_for(owner, any_waiter) { 1 } else { 0 };
                }
            }
        }
        if ready_work_pending_for(owner, any_waiter) {
            return 1;
        }
    }
}

fn shard_index(task: i64) -> usize {
    (((task as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60) as usize) & (SHARD_COUNT - 1)
}

fn shard_for(task: i64) -> &'static Mutex<State> {
    &SHARDS[shard_index(task)]
}

fn shard(task: i64) -> std::sync::MutexGuard<'static, State> {
    shard_for(task).lock().unwrap_or_else(|e| e.into_inner())
}

fn all_shards() -> [std::sync::MutexGuard<'static, State>; SHARD_COUNT] {
    std::array::from_fn(|index| SHARDS[index].lock().unwrap_or_else(|e| e.into_inner()))
}

// Partial root set from scheduler registries only: tasks[].box_ptr, ready[].box_ptr
// with ready[].value when raw_int is false, and timers[].value, copied verbatim
// under all shard locks in index order. Ready raw_int values are plain i64
// results, not heap words, and a task's box_ptr sits in tasks XOR ready at any
// instant. This set alone is never sufficient to free from.
pub(crate) fn heap_root_words_scheduler() -> Vec<usize> {
    let guards = all_shards();
    let mut out: Vec<usize> = Vec::new();
    for st in guards.iter() {
        for pending in st.tasks.values() {
            out.push(pending.box_ptr as usize);
        }
        for call in st.ready.by_owner.values().flat_map(|queue| queue.iter()) {
            out.push(call.box_ptr as usize);
            if !call.raw_int {
                out.push(call.value as usize);
            }
        }
        for timer in st.timers.values() {
            out.push(timer.value as usize);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn set_task_owner(task: i64, owner: u64) {
    let mut st = shard(task);
    st.owners.insert(task, owner);
    st.ready.move_owner(task, owner);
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

fn promote_due(states: &mut [std::sync::MutexGuard<'static, State>], stale: &mut Vec<u64>) {
    let now = Instant::now();
    let any_due = states.iter().any(|st| {
        st.heap
            .peek()
            .is_some_and(|Reverse((deadline, _, _))| *deadline <= now)
    });
    if !any_due {
        return;
    }
    let mut due: Vec<(Instant, u64, i64, usize)> = Vec::new();
    for (index, guard) in states.iter_mut().enumerate() {
        let st = &mut **guard;
        while st.heap.peek().is_some_and(|Reverse((deadline, _, _))| *deadline <= now) {
            let Some(Reverse((deadline, seq, id))) = st.heap.pop() else {
                break;
            };
            due.push((deadline, seq, id, index));
        }
    }
    due.sort();
    for (_, seq, id, index) in due {
        let st = &mut *states[index];
        let Some(timer) = st.timers.remove(&id) else {
            continue;
        };
        if timer.seq != seq {
            stale.push(timer.value);
            continue;
        }
        let Some(pending) = st.tasks.remove(&timer.task_id) else {
            stale.push(timer.value);
            continue;
        };
        let owner = st.owners.get(&timer.task_id).copied().unwrap_or(0);
        st.ready.push(owner, Ready {
            id: timer.task_id,
            box_ptr: pending.box_ptr,
            value: timer.value,
            raw_int: false,
            err: timer.err,
            error: 0,
            with_error: false,
            seq: 0,
            owner: 0,
        });
    }
}

pub fn take_native_calls(max: i64) -> Vec<ReadyCall> {
    if max <= 0 {
        return Vec::new();
    }
    let (out, stale) = {
        let mut guards = all_shards();
        let mut stale = Vec::new();
        promote_due(&mut guards, &mut stale);
        let mut out = Vec::new();
    while (out.len() as i64) < max {
        let mut best: Option<(u64, usize)> = None;
        for (index, st) in guards.iter_mut().enumerate() {
            if let Some(seq) = st.ready.valid_head_seq() {
                if best.is_none_or(|(best_seq, _)| seq < best_seq) {
                    best = Some((seq, index));
                }
            }
        }
        let Some((_, index)) = best else {
            break;
        };
        let Some(call) = guards[index].ready.pop_front_any() else {
            break;
        };
        guards[index].owners.remove(&call.id);
        if out.is_empty() {
            out.reserve((max.min(128) - 1) as usize);
        }
        out.push(ReadyCall {
            box_ptr: call.box_ptr,
            value: call.value,
            raw_int: call.raw_int,
            err: call.err,
            error: call.error,
            with_error: call.with_error,
        });
        }
        (out, stale)
    };
    for value in stale {
        unsafe { super::rnx_any_release(value) };
    }
    out
}

pub fn take_native_calls_for(max: i64, owner: u64) -> Vec<ReadyCall> {
    if max <= 0 {
        return Vec::new();
    }
    let (out, stale) = {
        let mut guards = all_shards();
        let mut stale = Vec::new();
        promote_due(&mut guards, &mut stale);
        let mut out = Vec::new();
    while (out.len() as i64) < max {
        let mut best: Option<(u64, usize)> = None;
        for (index, st) in guards.iter_mut().enumerate() {
            let head = st
                .ready
                .by_owner
                .get(&owner)
                .and_then(|queue| queue.front())
                .map(|call| call.seq);
            if let Some(seq) = head {
                if best.is_none_or(|(best_seq, _)| seq < best_seq) {
                    best = Some((seq, index));
                }
            }
        }
        let Some((_, index)) = best else {
            break;
        };
        let mut taken = guards[index].ready.take_for(owner, 1);
        let Some(call) = taken.pop() else {
            break;
        };
        guards[index].owners.remove(&call.id);
        if out.is_empty() {
            out.reserve((max.min(128) - 1) as usize);
        }
        out.push(ReadyCall {
            box_ptr: call.box_ptr,
            value: call.value,
            raw_int: call.raw_int,
            err: call.err,
            error: call.error,
            with_error: call.with_error,
        });
        }
        (out, stale)
    };
    for value in stale {
        unsafe { super::rnx_any_release(value) };
    }
    out
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
unsafe fn register_task(closure: u64, arity3: bool) -> i64 {
    if closure == 0 {
        return -1;
    }
    unsafe { super::rnx_retain(closure as *mut u8) };
    let id = next_id();
    let owner = sched_owner();
    let mut st = shard(id);
    st.tasks.insert(id, Pending { box_ptr: closure, arity3 });
    st.owners.insert(id, owner);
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
    let mut st = shard(task);
    let Some(pending) = st.tasks.remove(&task) else {
        return -1;
    };
    retain_value(value);
    let owner = st.owners.get(&task).copied().unwrap_or(0);
    st.ready.push(owner, Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value,
        raw_int: false,
        err,
        error: 0,
        with_error: pending.arity3,
        seq: 0,
        owner: 0,
    });
    drop(st);
    poke_owner(owner);
    0
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
pub(crate) fn signal_int(task: i64, result: i64, err: i64) -> i64 {
    let mut st = shard(task);
    let Some(pending) = st.tasks.remove(&task) else {
        return -1;
    };
    let owner = st.owners.get(&task).copied().unwrap_or(0);
    st.ready.push(owner, Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value: result as u64,
        raw_int: true,
        err,
        error: 0,
        with_error: pending.arity3,
        seq: 0,
        owner: 0,
    });
    drop(st);
    poke_owner(owner);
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
    let mut st = shard(task);
    let Some(pending) = st.tasks.remove(&task) else {
        return -1;
    };
    retain_value(value);
    let owner = st.owners.get(&task).copied().unwrap_or(0);
    st.ready.push(owner, Ready {
        id: task,
        box_ptr: pending.box_ptr,
        value,
        raw_int: false,
        err,
        error,
        with_error: pending.arity3,
        seq: 0,
        owner: 0,
    });
    drop(st);
    poke_owner(owner);
    0
}

#[cfg(not(any(target_arch = "wasm32", reactor_stub)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_after(task: i64, ms: i64, value: u64, err: i64) -> i64 {
    let mut st = shard(task);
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
    let owner = sched_owner();
    let mut count = 0i64;
    while count < max {
        let batch = take_native_calls_for(max - count, owner);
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
    let mut found = false;
    let mut timer_values: Vec<u64> = Vec::new();
    let mut pending_box: Option<u64> = None;
    let mut ready_box: Option<u64> = None;
    let mut ready_value: Option<u64> = None;
    {
        {
            let mut st = shard(id);
            st.owners.remove(&id);
        }
        for index in 0..SHARD_COUNT {
            let mut st = SHARDS[index].lock().unwrap_or_else(|e| e.into_inner());
            if let Some(timer) = st.timers.remove(&id) {
                found = true;
                timer_values.push(timer.value);
            }
        }
        let mut st = shard(id);
        if let Some(pending) = st.tasks.remove(&id) {
            found = true;
            pending_box = Some(pending.box_ptr);
        }
        if let Some(call) = st.ready.remove_id(id) {
            found = true;
            ready_box = Some(call.box_ptr);
            if !call.raw_int {
                ready_value = Some(call.value);
            }
        }
    }
    for value in timer_values {
        unsafe { super::rnx_any_release(value) };
    }
    if let Some(box_ptr) = pending_box {
        unsafe { super::rnx_closure_release(box_ptr as *mut u8) };
    }
    if let Some(box_ptr) = ready_box {
        unsafe {
            super::rnx_closure_release(box_ptr as *mut u8);
            if let Some(value) = ready_value {
                super::rnx_any_release(value);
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

    static REENTER_TARGET: AtomicI64 = AtomicI64::new(0);
    static REENTER_CALLS: AtomicU64 = AtomicU64::new(0);
    static REENTER_RESULT: AtomicI64 = AtomicI64::new(-99);

    unsafe extern "C" fn reentrant_obj_dtor(_ptr: *mut u8) {
        REENTER_CALLS.fetch_add(1, Ordering::SeqCst);
        let target = REENTER_TARGET.load(Ordering::SeqCst);
        let result = if target > 0 {
            unsafe { __rnx_sched_cancel(target) }
        } else {
            -2
        };
        REENTER_RESULT.store(result, Ordering::SeqCst);
    }

    fn reset_reenter() {
        REENTER_TARGET.store(0, Ordering::SeqCst);
        REENTER_CALLS.store(0, Ordering::SeqCst);
        REENTER_RESULT.store(-99, Ordering::SeqCst);
    }

    fn reentrant_obj() -> *mut u8 {
        unsafe {
            let size = 24usize;
            let p = crate::native::rnx_alloc(size, 8);
            assert!(!p.is_null());
            (p as *mut u32).write_unaligned(1);
            ((p as *mut u8).add(4) as *mut u32).write_unaligned(0);
            crate::native::rnx_heap_track(
                p,
                crate::native::HEAP_OBJ,
                reentrant_obj_dtor as *const () as usize as u64,
                size as u64,
            );
            p
        }
    }

    fn add_box_with_reentrant_capture(fid: u64, obj: *mut u8) -> u64 {
        crate::native::rnx_closure_register(fid, log_cb as *const () as usize);
        let box_ptr = unsafe { crate::native::rnx_closure_new(fid, 1) };
        assert!(!box_ptr.is_null());
        unsafe {
            crate::native::rnx_closure_set(
                box_ptr,
                0,
                crate::native::TAG_OBJ as u64,
                obj as u64,
                24,
                reentrant_obj_dtor as *const () as usize,
                0,
                0,
            );
        }
        box_ptr as u64
    }

    fn add_box(fid: u64, addr: usize) -> u64 {
        crate::native::rnx_closure_register(fid, addr);
        let box_ptr = unsafe { crate::native::rnx_closure_new(fid, 0) };
        assert!(!box_ptr.is_null());
        box_ptr as u64
    }

    fn reset() {
        for mut guard in all_shards() {
            guard.tasks.clear();
            guard.timers.clear();
            guard.heap.clear();
            guard.ready.clear();
            guard.owners.clear();
        }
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
    fn wait_activity_times_out_without_poke_and_wakes_on_poke() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let started = Instant::now();
        assert_eq!(unsafe { __rnx_sched_wait_activity(5) }, 0);
        assert!(started.elapsed() >= Duration::from_millis(4));
        let waiter = std::thread::spawn(move || unsafe { __rnx_sched_wait_activity(5000) });
        std::thread::sleep(Duration::from_millis(20));
        poke_activity();
        assert_eq!(waiter.join().unwrap(), 1);
    }

    #[test]
    fn wait_activity_sees_work_signalled_while_waiting_without_timeout() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..8 {
            reset();
            let a = add_box(6020, log_cb as *const () as usize);
            let t = unsafe { __rnx_sched_register(a) };
            assert!(t > 0);
            let waiter = std::thread::spawn(move || {
                let started = Instant::now();
                let r = unsafe { __rnx_sched_wait_activity(3000) };
                (r, started.elapsed())
            });
            std::thread::sleep(Duration::from_millis(2));
            let signaller = std::thread::spawn(move || unsafe { __rnx_sched_signal(t, 77, 0) });
            assert_eq!(signaller.join().unwrap(), 0);
            let (r, elapsed) = waiter.join().unwrap();
            assert_eq!(r, 1);
            assert!(elapsed < Duration::from_millis(1000), "waiter took {elapsed:?}");
            assert_eq!(unsafe { __rnx_sched_drain(10) }, 1);
            assert_eq!(logged(), vec![(77, 0)]);
        }
    }

    #[test]
    fn cancel_releasing_capture_destructor_that_reenters_scheduler_completes() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        reset_reenter();
        let dummy_box = add_box(6001, log_cb as *const () as usize);
        let dummy_task = unsafe { __rnx_sched_register(dummy_box) };
        assert!(dummy_task > 0);
        let obj = reentrant_obj();
        let outer_box = add_box_with_reentrant_capture(6002, obj);
        let outer_task = unsafe { __rnx_sched_register(outer_box) };
        assert!(outer_task > 0);
        unsafe { crate::native::rnx_closure_release(outer_box as *mut u8) };
        REENTER_TARGET.store(dummy_task, Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = unsafe { __rnx_sched_cancel(outer_task) };
            let _ = tx.send(r);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("cancel of task capturing a reentrant destructor deadlocked"));
        assert_eq!(result, 0);
        assert_eq!(REENTER_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(REENTER_RESULT.load(Ordering::SeqCst), 0);
        assert_eq!(unsafe { __rnx_sched_signal(dummy_task, 1, 0) }, -1);
    }

    #[test]
    fn stale_timer_release_destructor_that_reenters_scheduler_completes() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        reset_reenter();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let dummy_box = add_box(6011, log_cb as *const () as usize);
            let dummy_task = unsafe { __rnx_sched_register(dummy_box) };
            assert!(dummy_task > 0);
            let a = add_box(6010, log_cb as *const () as usize);
            let t = unsafe { __rnx_sched_register(a) };
            assert!(t > 0);
            let obj = reentrant_obj();
            let timer_id = unsafe { __rnx_sched_after(t, 0, obj as u64, 0) };
            assert!(timer_id > 0);
            unsafe { crate::native::rnx_any_release(obj as u64) };
            assert_eq!(unsafe { __rnx_sched_signal(t, 33, 0) }, 0);
            REENTER_TARGET.store(dummy_task, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            let r = unsafe { __rnx_sched_drain(10) };
            let _ = tx.send(r);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("stale timer release with a reentrant destructor deadlocked"));
        assert_eq!(result, 1);
        assert_eq!(REENTER_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(REENTER_RESULT.load(Ordering::SeqCst), 0);
        assert_eq!(logged(), vec![(33, 0)]);
    }

    fn queued(id: i64, value: u64) -> Ready {
        Ready {
            id,
            box_ptr: 0,
            value,
            raw_int: false,
            err: 0,
            error: 0,
            with_error: false,
            seq: 0,
            owner: 0,
        }
    }

    fn values(calls: &[Ready]) -> Vec<u64> {
        calls.iter().map(|c| c.value).collect()
    }

    #[test]
    fn per_owner_take_preserves_push_order_and_leaves_other_owners() {
        let mut q = ReadyQueue::new();
        q.push(7, queued(1, 10));
        q.push(9, queued(2, 20));
        q.push(7, queued(3, 30));
        q.push(9, queued(4, 40));
        q.push(7, queued(5, 50));
        assert_eq!(values(&q.take_for(7, 2)), vec![10, 30]);
        assert_eq!(q.pop_front_any().map(|c| c.value), Some(20));
        assert_eq!(values(&q.take_for(7, 10)), vec![50]);
        assert_eq!(q.pop_front_any().map(|c| c.value), Some(40));
        assert!(q.is_empty());
        assert!(q.take_for(9, 10).is_empty());
    }

    #[test]
    fn global_pop_is_push_order_across_owners() {
        let mut q = ReadyQueue::new();
        q.push(3, queued(1, 11));
        q.push(1, queued(2, 22));
        q.push(3, queued(3, 33));
        q.push(2, queued(4, 44));
        let mut got = Vec::new();
        while let Some(call) = q.pop_front_any() {
            got.push(call.value);
        }
        assert_eq!(got, vec![11, 22, 33, 44]);
    }

    #[test]
    fn move_owner_keeps_global_order_inside_destination() {
        let mut q = ReadyQueue::new();
        q.push(7, queued(1, 10));
        q.push(9, queued(2, 20));
        q.push(9, queued(3, 30));
        q.move_owner(1, 9);
        assert_eq!(values(&q.take_for(9, 10)), vec![10, 20, 30]);
        assert!(q.is_empty());
    }

    #[test]
    fn remove_id_leaves_other_owners_queued() {
        let mut q = ReadyQueue::new();
        q.push(7, queued(1, 10));
        q.push(9, queued(2, 20));
        q.push(7, queued(3, 30));
        assert_eq!(q.remove_id(2).map(|c| c.value), Some(20));
        assert_eq!(values(&q.take_for(7, 10)), vec![10, 30]);
        assert!(q.pop_front_any().is_none());
    }

    #[test]
    fn owner_filtered_take_only_delivers_that_owner() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5070, log_cb as *const () as usize);
        let b = add_box(5071, log_cb as *const () as usize);
        let ta = unsafe { __rnx_sched_register(a) };
        let tb = unsafe { __rnx_sched_register(b) };
        set_task_owner(ta, 77);
        set_task_owner(tb, 88);
        unsafe {
            assert_eq!(__rnx_sched_signal(tb, 20, 0), 0);
            assert_eq!(__rnx_sched_signal(ta, 10, 3), 0);
        }
        let mine = take_native_calls_for(10, 77);
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].value, 10);
        assert_eq!(mine[0].err, 3);
        assert_eq!(mine[0].box_ptr, a);
        let rest = take_native_calls_for(10, 88);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].value, 20);
        assert_eq!(rest[0].box_ptr, b);
        assert!(take_native_calls_for(10, 77).is_empty());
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

    #[test]
    fn global_take_is_signal_order_across_shards_and_owners() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let mut tasks = Vec::new();
        for i in 0..8 {
            let box_ptr = add_box(5080 + i, log_cb as *const () as usize);
            let task = unsafe { __rnx_sched_register(box_ptr) };
            set_task_owner(task, if i % 2 == 0 { 77 } else { 88 });
            tasks.push(task);
        }
        let signal_order = [3usize, 0, 7, 1, 5, 2, 6, 4];
        for &i in &signal_order {
            assert_eq!(unsafe { __rnx_sched_signal(tasks[i], 100 + i as u64, 0) }, 0);
        }
        let got: Vec<u64> = take_native_calls(10).iter().map(|c| c.value).collect();
        let expected: Vec<u64> = signal_order.iter().map(|&i| 100 + i as u64).collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn timer_promotion_keeps_deadline_then_insertion_order_across_shards() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let mut tasks = Vec::new();
        for i in 0..8 {
            let box_ptr = add_box(5090 + i, log_cb as *const () as usize);
            tasks.push(unsafe { __rnx_sched_register(box_ptr) });
        }
        for (i, &task) in tasks.iter().enumerate() {
            assert!(unsafe { __rnx_sched_after(task, 0, 200 + i as u64, 0) } > 0);
        }
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(unsafe { __rnx_sched_drain(10) }, 8);
        let expected: Vec<(u64, i64)> = (0..8).map(|i| (200 + i, 0)).collect();
        assert_eq!(logged(), expected);
    }

    #[test]
    fn owner_move_after_signal_moves_queued_call() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5100, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        set_task_owner(t, 77);
        assert_eq!(unsafe { __rnx_sched_signal(t, 42, 0) }, 0);
        set_task_owner(t, 88);
        assert!(take_native_calls_for(10, 77).is_empty());
        let mine = take_native_calls_for(10, 88);
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].value, 42);
    }

    #[test]
    fn drain_only_runs_registering_thread_tasks() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let other = std::thread::spawn(|| {
            let b = add_box(5401, log_cb as *const () as usize);
            let tb = unsafe { __rnx_sched_register(b) };
            assert_eq!(unsafe { __rnx_sched_signal(tb, 22, 0) }, 0);
            tb
        });
        let _tb = other.join().unwrap();
        let a = add_box(5400, log_cb as *const () as usize);
        let ta = unsafe { __rnx_sched_register(a) };
        assert_eq!(unsafe { __rnx_sched_drain(10) }, 0);
        assert!(logged().is_empty());
        assert_eq!(unsafe { __rnx_sched_signal(ta, 11, 0) }, 0);
        assert_eq!(unsafe { __rnx_sched_drain(10) }, 1);
        assert_eq!(logged(), vec![(11, 0)]);
        reset();
    }

    #[test]
    fn cancel_by_timer_id_blocks_promotion() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5101, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        unsafe {
            let timer_id = __rnx_sched_after(t, 0, 11, 0);
            assert!(timer_id > 0);
            assert_eq!(__rnx_sched_cancel(timer_id), 0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(__rnx_sched_drain(10), 0);
            assert_eq!(__rnx_sched_cancel(timer_id), -1);
        }
        assert!(logged().is_empty());
    }

    #[test]
    fn cancel_after_signal_suppresses_only_cancelled_call() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let mut tasks = Vec::new();
        for i in 0..4 {
            let box_ptr = add_box(5110 + i, log_cb as *const () as usize);
            tasks.push(unsafe { __rnx_sched_register(box_ptr) });
        }
        unsafe {
            assert_eq!(__rnx_sched_signal(tasks[2], 22, 0), 0);
            assert_eq!(__rnx_sched_signal(tasks[0], 20, 0), 0);
            assert_eq!(__rnx_sched_cancel(tasks[2]), 0);
            assert_eq!(__rnx_sched_signal(tasks[3], 23, 0), 0);
            assert_eq!(__rnx_sched_drain(10), 2);
        }
        assert_eq!(logged(), vec![(20, 0), (23, 0)]);
    }

    #[test]
    fn root_words_snapshot_tracks_task_ready_and_timer_words() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = add_box(5200, log_cb as *const () as usize);
        let b = add_box(5201, log_cb as *const () as usize);
        let c = add_box(5202, log_cb as *const () as usize);
        let ta = unsafe { __rnx_sched_register(a) };
        let tb = unsafe { __rnx_sched_register(b) };
        let tc = unsafe { __rnx_sched_register(c) };
        let roots = heap_root_words_scheduler();
        assert!(roots.contains(&(a as usize)), "task a box missing: {roots:x?}");
        assert!(roots.contains(&(b as usize)), "task b box missing: {roots:x?}");
        assert!(roots.windows(2).all(|w| w[0] < w[1]), "roots not sorted deduped: {roots:x?}");
        assert_eq!(unsafe { __rnx_sched_signal(ta, 33, 0) }, 0);
        let timer = unsafe { __rnx_sched_after(tb, 60_000, 44, 0) };
        assert!(timer > 0);
        assert_eq!(signal_int(tc, 55, 0), 0);
        let roots = heap_root_words_scheduler();
        assert!(roots.contains(&(a as usize)), "ready a box missing: {roots:x?}");
        assert!(roots.contains(&33usize), "ready value missing: {roots:x?}");
        assert!(roots.contains(&(b as usize)), "task b box missing after timer: {roots:x?}");
        assert!(roots.contains(&44usize), "timer value missing: {roots:x?}");
        assert!(roots.contains(&(c as usize)), "ready c box missing: {roots:x?}");
        assert!(!roots.contains(&55usize), "raw_int value kept: {roots:x?}");
        assert_eq!(unsafe { __rnx_sched_cancel(ta) }, 0);
        assert_eq!(unsafe { __rnx_sched_cancel(tb) }, 0);
        let roots = heap_root_words_scheduler();
        assert!(!roots.contains(&(a as usize)), "cancelled a box kept: {roots:x?}");
        assert!(!roots.contains(&33usize), "cancelled value kept: {roots:x?}");
        assert!(!roots.contains(&(b as usize)), "cancelled b box kept: {roots:x?}");
        assert!(roots.contains(&44usize), "orphan timer value lost: {roots:x?}");
        assert_eq!(unsafe { __rnx_sched_cancel(timer) }, 0);
        assert_eq!(unsafe { __rnx_sched_cancel(tc) }, 0);
        let roots = heap_root_words_scheduler();
        assert!(!roots.contains(&44usize), "cancelled timer value kept: {roots:x?}");
        assert!(!roots.contains(&(c as usize)), "cancelled c box kept: {roots:x?}");
    }

    #[test]
    fn root_words_snapshot_during_concurrent_insert_remove() {
        const BASE: usize = 0x7100_0000_0000;
        let inserted: std::sync::Arc<Mutex<std::collections::HashSet<usize>>> =
            std::sync::Arc::new(Mutex::new(std::collections::HashSet::new()));
        std::thread::scope(|s| {
            for t in 0..8usize {
                let inserted = std::sync::Arc::clone(&inserted);
                s.spawn(move || {
                    for i in 0..200usize {
                        let word = BASE + t * 0x10_0000 + i * 16;
                        let task = -800_000_000i64 - (t as i64) * 1_000_000 - i as i64;
                        inserted.lock().unwrap_or_else(|e| e.into_inner()).insert(word);
                        shard(task).tasks.insert(task, Pending { box_ptr: word as u64, arity3: false });
                        shard(task).tasks.remove(&task);
                    }
                });
            }
            for _ in 0..300 {
                let roots = heap_root_words_scheduler();
                let set = inserted.lock().unwrap_or_else(|e| e.into_inner());
                for &w in roots.iter().filter(|&&w| (BASE..BASE + 0x1000_0000).contains(&w)) {
                    assert!(set.contains(&w), "snapshot word {w:#x} was never inserted");
                }
            }
        });
    }

    #[test]
    fn empty_takes_stay_empty_and_huge_max_is_bounded() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        assert!(take_native_calls(10).is_empty());
        assert!(take_native_calls(i64::MAX).is_empty());
        assert!(take_native_calls_for(10, 77).is_empty());
        let a = add_box(5300, log_cb as *const () as usize);
        let t = unsafe { __rnx_sched_register(a) };
        assert_eq!(unsafe { __rnx_sched_signal(t, 5, 0) }, 0);
        let got = take_native_calls(i64::MAX);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].value, 5);
        assert!(take_native_calls(i64::MAX).is_empty());
        reset();
    }

}
