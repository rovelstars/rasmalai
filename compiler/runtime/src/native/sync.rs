use super::common::*;
use super::guard;
use super::string::*;
use super::collections::*;
use super::io::*;

std::thread_local! {
    static DEFER_STACK: std::cell::RefCell<Vec<u64>> = std::cell::RefCell::new(Vec::new());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_push(id: u64) {
    DEFER_STACK.with(|s| s.borrow_mut().push(id));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_pop() -> u64 {
    DEFER_STACK.with(|s| s.borrow_mut().pop().unwrap_or(u64::MAX))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_len() -> u64 {
    DEFER_STACK.with(|s| s.borrow().len() as u64)
}

pub(crate) struct RawEntry(usize);

unsafe impl Send for RawEntry {}

pub(crate) struct RawPack(usize);

unsafe impl Send for RawPack {}

unsafe extern "C" fn thread_main(arg: usize) -> usize {
    let entry_addr = unsafe { (*((arg as *mut u8) as *const RawEntry)).0 };
    let entry: unsafe extern "C" fn() -> usize = unsafe { std::mem::transmute(entry_addr) };
    let out = unsafe { entry() };
    let _ = unsafe { Box::from_raw(arg as *mut (RawEntry, usize)) };
    out
}

const SYNC_ATOMIC_SLAB: usize = 64;
const SYNC_ATOMIC_SHARDS: usize = 16;

pub(crate) struct SyncAtomicTable {
    by_id: IntHashMap<i64, usize>,
    slabs: Vec<&'static [std::sync::atomic::AtomicI64]>,
    free: Vec<usize>,
    next: usize,
}

impl SyncAtomicTable {
    fn new() -> Self {
        SyncAtomicTable {
            by_id: IntHashMap::default(),
            slabs: Vec::new(),
            free: Vec::new(),
            next: 0,
        }
    }

    fn cell_ref(&self, idx: usize) -> &'static std::sync::atomic::AtomicI64 {
        &self.slabs[idx / SYNC_ATOMIC_SLAB][idx % SYNC_ATOMIC_SLAB]
    }

    fn evict(&mut self, id: i64) {
        if let Some(idx) = self.by_id.remove(&id) {
            self.cell_ref(idx).store(0, std::sync::atomic::Ordering::Relaxed);
            self.free.push(idx);
        }
    }

    fn cell(&mut self, id: i64) -> &'static std::sync::atomic::AtomicI64 {
        if let Some(idx) = self.by_id.get(&id).copied() {
            return self.cell_ref(idx);
        }
        let idx = match self.free.pop() {
            Some(i) => i,
            None => {
                let idx = self.next;
                if idx % SYNC_ATOMIC_SLAB == 0 {
                    let cells: Vec<std::sync::atomic::AtomicI64> =
                        (0..SYNC_ATOMIC_SLAB).map(|_| std::sync::atomic::AtomicI64::new(0)).collect();
                    let leaked: &'static mut [std::sync::atomic::AtomicI64] =
                        Box::leak(cells.into_boxed_slice());
                    self.slabs.push(leaked);
                }
                self.next += 1;
                idx
            }
        };
        self.by_id.insert(id, idx);
        self.cell_ref(idx)
    }
}

pub(crate) fn sync_shard(id: i64) -> usize {
    ((id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60) as usize % SYNC_ATOMIC_SHARDS
}

pub(crate) static SYNC_ATOMICS: std::sync::LazyLock<
    Vec<std::sync::Mutex<SyncAtomicTable>>,
> = std::sync::LazyLock::new(|| {
    (0..SYNC_ATOMIC_SHARDS)
        .map(|_| std::sync::Mutex::new(SyncAtomicTable::new()))
        .collect()
});

pub(crate) struct ChannelQueue {
    pub(crate) queue: std::sync::Mutex<std::collections::VecDeque<ChanItem>>,
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) enum ChanItem {
    Raw(i64),
    Heap(HeapItem),
}

pub(crate) struct HeapItem {
    pub(crate) addr: usize,
    pub(crate) kind: HeapKind,
}

pub(crate) enum HeapKind {
    Str,
    Obj { size: usize, dtor: usize },
    Arr { elem_size: usize, elem_dtor: usize },
}

fn as_dtor(addr: usize) -> Option<unsafe extern "C" fn(*mut u8)> {
    if addr == 0 {
        None
    } else {
        unsafe { Some(std::mem::transmute::<usize, unsafe extern "C" fn(*mut u8)>(addr)) }
    }
}

impl HeapItem {
    fn release(&self) {
        let ptr = self.addr as *mut u8;
        unsafe {
            match self.kind {
                HeapKind::Str => rnx_release_str(ptr),
                HeapKind::Obj { size, dtor } => rnx_release(ptr, size, as_dtor(dtor)),
                HeapKind::Arr { elem_size, elem_dtor } => {
                    rnx_release_array(ptr, elem_size, as_dtor(elem_dtor))
                }
            }
        }
    }

    fn bits(&self) -> i64 {
        self.addr as i64
    }
}

pub(crate) static SYNC_CHANNELS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<ChannelQueue>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

std::thread_local! {
    static ATOMIC_LAST: std::cell::Cell<(i64, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub(crate) fn atomic_cell(id: i64) -> &'static std::sync::atomic::AtomicI64 {
    let last = ATOMIC_LAST.with(|c| c.get());
    if last.0 == id && last.1 != 0 {
        return unsafe { &*(last.1 as *const std::sync::atomic::AtomicI64) };
    }
    let cell = {
        let shard = sync_shard(id);
        let mut table = SYNC_ATOMICS[shard].lock().unwrap_or_else(|e| e.into_inner());
        table.cell(id)
    };
    ATOMIC_LAST.with(|c| c.set((id, cell as *const std::sync::atomic::AtomicI64 as usize)));
    cell
}

pub(crate) fn with_atomic<T>(id: i64, f: impl FnOnce(&std::sync::atomic::AtomicI64) -> T) -> T {
    f(atomic_cell(id))
}

std::thread_local! {
    static CHANNEL_CACHE: std::cell::RefCell<
        std::collections::BTreeMap<i64, std::sync::Arc<ChannelQueue>>,
    > = std::cell::RefCell::new(std::collections::BTreeMap::new());
}

pub(crate) fn sync_channel(id: i64) -> std::sync::Arc<ChannelQueue> {
    let hit = CHANNEL_CACHE.with(|c| c.borrow().get(&id).cloned());
    if let Some(ch) = hit {
        return ch;
    }
    let ch = {
        let mut table = SYNC_CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        table
            .entry(id)
            .or_insert_with(|| {
                std::sync::Arc::new(ChannelQueue {
                    queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
                    cv: std::sync::Condvar::new(),
                })
            })
            .clone()
    };
    CHANNEL_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id, ch.clone());
    });
    ch
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_get(id: i64) -> i64 {
    with_atomic(id, |a| a.load(std::sync::atomic::Ordering::SeqCst))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_set(id: i64, val: i64) {
    with_atomic(id, |a| a.store(val, std::sync::atomic::Ordering::SeqCst));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_fetch_add(id: i64, delta: i64) -> i64 {
    with_atomic(id, |a| a.fetch_add(delta, std::sync::atomic::Ordering::SeqCst))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_cas(id: i64, expected: i64, new_val: i64) -> bool {
    with_atomic(id, |a| {
        a.compare_exchange(expected, new_val, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
            .is_ok()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_load_i64(addr: i64) -> i64 {
    unsafe {
        std::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
            .load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_store_i64(addr: i64, val: i64) {
    unsafe {
        std::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
            .store(val, std::sync::atomic::Ordering::SeqCst);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_fetch_add_i64(addr: i64, delta: i64) -> i64 {
    unsafe {
        std::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
            .fetch_add(delta, std::sync::atomic::Ordering::SeqCst)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_cas_i64(addr: i64, expected: i64, new_val: i64) -> bool {
    unsafe {
        std::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
            .compare_exchange(
                expected,
                new_val,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_load_i8(addr: i64) -> i64 {
    unsafe {
        let v = std::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
            .load(std::sync::atomic::Ordering::SeqCst);
        (v as u8) as i64
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_store_i8(addr: i64, val: i64) {
    unsafe {
        std::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
            .store(val as i8, std::sync::atomic::Ordering::SeqCst);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_fetch_add_i8(addr: i64, delta: i64) -> i64 {
    unsafe {
        let prev = std::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
            .fetch_add(delta as i8, std::sync::atomic::Ordering::SeqCst);
        (prev as u8) as i64
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_cas_i8(addr: i64, expected: i64, new_val: i64) -> bool {
    unsafe {
        std::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
            .compare_exchange(
                expected as i8,
                new_val as i8,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send(id: i64, val: i64) {
    unsafe { rnx_any_retain(val as u64) };
    let ch = sync_channel(id);
    ch.queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(ChanItem::Raw(val));
    ch.cv.notify_one();
}

fn channel_push_heap(id: i64, item: HeapItem) {
    unsafe { rnx_retain(item.addr as *mut u8) };
    let ch = sync_channel(id);
    ch.queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(ChanItem::Heap(item));
    ch.cv.notify_one();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_str(id: i64, ptr: *mut u8) {
    channel_push_heap(id, HeapItem { addr: ptr as usize, kind: HeapKind::Str });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_obj(
    id: i64,
    ptr: *mut u8,
    size: usize,
    dtor: usize,
) {
    channel_push_heap(id, HeapItem { addr: ptr as usize, kind: HeapKind::Obj { size, dtor } });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_array(
    id: i64,
    ptr: *mut u8,
    elem_size: usize,
    elem_dtor: usize,
) {
    channel_push_heap(
        id,
        HeapItem { addr: ptr as usize, kind: HeapKind::Arr { elem_size, elem_dtor } },
    );
}

fn channel_pop(item: Option<ChanItem>) -> Option<i64> {
    match item {
        Some(ChanItem::Raw(v)) => Some(v),
        Some(ChanItem::Heap(h)) => Some(h.bits()),
        None => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_recv(id: i64) -> i64 {
    let ch = sync_channel(id);
    let mut q = ch.queue.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match q.pop_front() {
            Some(ChanItem::Heap(h)) if matches!(h.kind, HeapKind::Str) => {
                let boxed = unsafe { rnx_any_box(TAG_STR, h.bits() as u64) };
                return boxed as i64;
            }
            Some(item) => {
                if let Some(v) = channel_pop(Some(item)) {
                    return v;
                }
            }
            None => {}
        }
        q = ch.cv.wait(q).unwrap_or_else(|e| e.into_inner());
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_try_recv(id: i64) -> i64 {
    let ch = sync_channel(id);
    match channel_pop(
        ch.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front(),
    ) {
        Some(v) => {
            let out = unsafe { rnx_any_unbox(v as u64) } as i64;
            unsafe { rnx_any_release(v as u64) };
            out
        }
        None => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_drop(id: i64) {
    let ch = sync_channel(id);
    let mut q = ch.queue.lock().unwrap_or_else(|e| e.into_inner());
    while let Some(item) = q.pop_front() {
        match item {
            ChanItem::Heap(h) => h.release(),
            ChanItem::Raw(v) => unsafe { rnx_any_release(v as u64) },
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_len(id: i64) -> i64 {
    let ch = sync_channel(id);
    ch.queue.lock().unwrap_or_else(|e| e.into_inner()).len() as i64
}

pub(crate) struct MutexEntry {
    pub(crate) state: std::sync::Mutex<bool>,
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) struct RwState {
    pub(crate) readers: u32,
    pub(crate) writer: bool,
}

pub(crate) struct RwLockEntry {
    pub(crate) state: std::sync::Mutex<RwState>,
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) static SYNC_MUTEXES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<MutexEntry>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

pub(crate) static SYNC_RWLOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<RwLockEntry>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

pub(crate) static SYNC_MUTEX_USED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) static SYNC_CONDVAR_USED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sync_evict(id: i64) {
    let shard = sync_shard(id);
    if let Ok(mut table) = SYNC_ATOMICS[shard].lock() {
        table.evict(id);
    }
    if SYNC_MUTEX_USED.load(std::sync::atomic::Ordering::Relaxed)
        && let Ok(mut table) = SYNC_MUTEXES.lock()
    {
        table.remove(&id);
    }
    if SYNC_CONDVAR_USED.load(std::sync::atomic::Ordering::Relaxed)
        && let Ok(mut table) = SYNC_CONDVARS.try_lock()
    {
        table.remove(&id);
    }
}

fn rw_state(e: &std::sync::Arc<RwLockEntry>) -> std::sync::MutexGuard<'_, RwState> {
    e.state.lock().unwrap_or_else(|e| e.into_inner())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_lock(id: i64) {
    let e = sync_mutex(id);
    let mut held = lock_state(&e);
    while *held {
        held = e.cv.wait(held).unwrap_or_else(|e| e.into_inner());
    }
    *held = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_unlock(id: i64) {
    let e = sync_mutex(id);
    let mut held = lock_state(&e);
    if !*held {
        unsafe {
            let msg = format!("rnx_mutex_unlock of unheld mutex {id}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    *held = false;
    e.cv.notify_one();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_try_lock(id: i64) -> bool {
    let e = sync_mutex(id);
    let mut held = lock_state(&e);
    if *held {
        return false;
    }
    *held = true;
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_read_lock(id: i64) {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    while st.writer {
        st = e.cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    st.readers += 1;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_read_unlock(id: i64) {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    if st.readers == 0 {
        unsafe {
            let msg = format!("rnx_rwlock_read_unlock of unheld rwlock {id}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    st.readers -= 1;
    if st.readers == 0 {
        e.cv.notify_all();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_write_lock(id: i64) {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    while st.writer || st.readers > 0 {
        st = e.cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    st.writer = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_write_unlock(id: i64) {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    if !st.writer {
        unsafe {
            let msg = format!("rnx_rwlock_write_unlock of unheld rwlock {id}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    st.writer = false;
    e.cv.notify_all();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_try_read_lock(id: i64) -> bool {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    if st.writer {
        return false;
    }
    st.readers += 1;
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_try_write_lock(id: i64) -> bool {
    let e = sync_rwlock(id);
    let mut st = rw_state(&e);
    if st.writer || st.readers > 0 {
        return false;
    }
    st.writer = true;
    true
}

pub(crate) struct CondvarEntry {
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) struct BarrierState {
    pub(crate) count: usize,
    pub(crate) threshold: usize,
    pub(crate) generation: usize,
}

pub(crate) struct BarrierEntry {
    pub(crate) state: std::sync::Mutex<BarrierState>,
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) static SYNC_CONDVARS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<CondvarEntry>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

pub(crate) static SYNC_BARRIERS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<BarrierEntry>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

std::thread_local! {
    static CONDVAR_CACHE: std::cell::RefCell<
        std::collections::BTreeMap<i64, std::sync::Arc<CondvarEntry>>,
    > = std::cell::RefCell::new(std::collections::BTreeMap::new());
    static BARRIER_CACHE: std::cell::RefCell<
        std::collections::BTreeMap<i64, std::sync::Arc<BarrierEntry>>,
    > = std::cell::RefCell::new(std::collections::BTreeMap::new());
}

std::thread_local! {
    static CONDVAR_LAST: std::cell::RefCell<Option<(i64, std::sync::Arc<CondvarEntry>)>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn sync_condvar(id: i64) -> std::sync::Arc<CondvarEntry> {
    let last_hit = CONDVAR_LAST.with(|c| {
        let slot = c.borrow();
        match &*slot {
            Some((lid, entry)) if *lid == id => Some(entry.clone()),
            _ => None,
        }
    });
    if let Some(entry) = last_hit {
        return entry;
    }
    let hit = CONDVAR_CACHE.with(|c| c.borrow().get(&id).cloned());
    if let Some(entry) = hit {
        CONDVAR_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
        return entry;
    }
    let entry = {
        let mut table = SYNC_CONDVARS.lock().unwrap_or_else(|e| e.into_inner());
        SYNC_CONDVAR_USED.store(true, std::sync::atomic::Ordering::Relaxed);
        table
            .entry(id)
            .or_insert_with(|| {
                std::sync::Arc::new(CondvarEntry {
                    cv: std::sync::Condvar::new(),
                })
            })
            .clone()
    };
    CONDVAR_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id, entry.clone());
    });
    CONDVAR_LAST.with(|c| *c.borrow_mut() = Some((id, entry.clone())));
    entry
}

pub(crate) fn sync_barrier(id: i64) -> std::sync::Arc<BarrierEntry> {
    let hit = BARRIER_CACHE.with(|c| c.borrow().get(&id).cloned());
    if let Some(entry) = hit {
        return entry;
    }
    let entry = {
        let mut table = SYNC_BARRIERS.lock().unwrap_or_else(|e| e.into_inner());
        table
            .entry(id)
            .or_insert_with(|| {
                std::sync::Arc::new(BarrierEntry {
                    state: std::sync::Mutex::new(BarrierState {
                        count: 0,
                        threshold: 0,
                        generation: 0,
                    }),
                    cv: std::sync::Condvar::new(),
                })
            })
            .clone()
    };
    BARRIER_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(id, entry.clone());
    });
    entry
}

fn reacquire(e: &std::sync::Arc<MutexEntry>, mut held: std::sync::MutexGuard<'_, bool>) {
    while *held {
        held = e.cv.wait(held).unwrap_or_else(|e| e.into_inner());
    }
    *held = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_wait(cv_id: i64, mutex_id: i64) {
    let cv = sync_condvar(cv_id);
    let m = sync_mutex(mutex_id);
    let mut held = lock_state(&m);
    if !*held {
        unsafe {
            let msg = format!("rnx_condvar_wait on unheld mutex {mutex_id}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    *held = false;
    m.cv.notify_one();
    held = cv.cv.wait(held).unwrap_or_else(|e| e.into_inner());
    reacquire(&m, held);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_wait_timeout(cv_id: i64, mutex_id: i64, millis: i64) -> bool {
    let cv = sync_condvar(cv_id);
    let m = sync_mutex(mutex_id);
    let mut held = lock_state(&m);
    if !*held {
        unsafe {
            let msg = format!("rnx_condvar_wait on unheld mutex {mutex_id}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    *held = false;
    m.cv.notify_one();
    let span = std::time::Duration::from_millis(millis.max(0) as u64);
    let (back, outcome) = cv.cv.wait_timeout(held, span).unwrap_or_else(|e| e.into_inner());
    reacquire(&m, back);
    !outcome.timed_out()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_notify_one(cv_id: i64) {
    sync_condvar(cv_id).cv.notify_one();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_notify_all(cv_id: i64) {
    sync_condvar(cv_id).cv.notify_all();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_barrier_wait(id: i64, threshold: i64) -> bool {
    if threshold <= 0 {
        unsafe {
            let msg = format!("Barrier threshold must be greater than 0, got {threshold}");
            rnx_panic(msg.as_ptr(), msg.len());
        }
    }
    let e = sync_barrier(id);
    let mut st = e.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.count == 0 {
        st.threshold = threshold as usize;
    }
    st.count += 1;
    if st.count >= st.threshold {
        st.count = 0;
        st.generation += 1;
        e.cv.notify_all();
        return true;
    }
    let round = st.generation;
    while st.generation == round {
        st = e.cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    false
}

#[cfg(feature = "native-bundle")]
pub(crate) struct PoolHeaps {
    _words: [usize; 4],
}

#[cfg(not(feature = "native-bundle"))]
pub(crate) type PoolHeaps = crate::ichan::Heaps;

pub(crate) enum PoolTarget {
    Native(usize),
    Interp { module: usize, func: usize, heaps: PoolHeaps },
    Closure { bbox: usize },
    ClosureInterp { module: usize, heaps: PoolHeaps, bbox: usize },
    Job(Box<dyn FnOnce() + Send>),
}

pub(crate) enum PoolCall {
    Once { arg: i64, has_arg: bool },
    Range { start: i64, end: i64 },
}

pub(crate) struct PoolTask {
    pub(crate) target: PoolTarget,
    pub(crate) call: PoolCall,
    pub(crate) result: Option<std::sync::Arc<TaskBox>>,
    pub(crate) ret_tag: u32,
    // Pool workers outlive any single module, so a queued task can start
    // after the JIT that produced it was dropped. Holding the producing
    // module's token keeps that code mapped until the task finishes; the
    // field exists for its Drop, not to be read.
    pub(crate) _residency: JitResidency,
}

fn pool_task(target: PoolTarget, call: PoolCall, result: Option<std::sync::Arc<TaskBox>>, ret_tag: u32) -> PoolTask {
    let _residency = match &target {
        PoolTarget::Native(entry) => JitResidency::enter_addr(*entry),
        PoolTarget::Closure { bbox } => jit_residency_for_box(*bbox as *mut u8),
        PoolTarget::Interp { .. } | PoolTarget::ClosureInterp { .. } | PoolTarget::Job(_) => {
            JitResidency::enter(0)
        }
    };
    PoolTask { target, call, result, ret_tag, _residency }
}

pub struct PoolInterpCall {
    pub module: usize,
    pub func: usize,
    pub heaps: PoolHeaps,
    pub closure_box: usize,
    pub start: i64,
    pub end: i64,
    pub arg: i64,
    pub has_arg: bool,
    pub is_range: bool,
    pub result: Option<std::sync::Arc<TaskBox>>,
    pub ret_tag: u32,
}

pub type PoolInterpRunner = fn(PoolInterpCall);

pub(crate) static POOL_INTERP_RUNNER: std::sync::LazyLock<std::sync::Mutex<Option<PoolInterpRunner>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

pub fn pool_set_interp_runner(runner: PoolInterpRunner) {
    *POOL_INTERP_RUNNER.lock().unwrap_or_else(|e| e.into_inner()) = Some(runner);
}

fn exec_native(entry: usize, arg: Option<i64>) -> u64 {
    unsafe {
        match arg {
            Some(a) => {
                let f: unsafe extern "C-unwind" fn(i64) -> u64 = std::mem::transmute(entry);
                f(a)
            }
            None => {
                let f: unsafe extern "C-unwind" fn() -> u64 = std::mem::transmute(entry);
                f()
            }
        }
    }
}

fn finish_task(task: &PoolTask, tag: u32, payload: u64) {
    if let Some(slot) = task.result.as_ref() {
        task_complete(slot, tag, payload, None);
    }
}

fn exec_pool_task(task: PoolTask) {
    match task.target {
        PoolTarget::Job(job) => job(),
        PoolTarget::Native(entry) => match task.call {
            PoolCall::Once { arg, has_arg } => {
                let out = exec_native(entry, has_arg.then_some(arg));
                finish_task(&task, task.ret_tag, out);
            }
            PoolCall::Range { start, end } => {
                let mut i = start;
                while i < end {
                    exec_native(entry, Some(i));
                    i += 1;
                }
            }
        },
        PoolTarget::Closure { bbox } => {
            let out = match task.call {
                PoolCall::Once { arg, has_arg } => unsafe {
                    if has_arg {
                        rnx_closure_invoke1(bbox as *mut u8, arg as u64)
                    } else {
                        rnx_closure_invoke0(bbox as *mut u8)
                    }
                },
                PoolCall::Range { start, end } => {
                    let mut i = start;
                    while i < end {
                        unsafe {
                            rnx_closure_invoke1(bbox as *mut u8, i as u64);
                        }
                        i += 1;
                    }
                    unsafe {
                        rnx_closure_release(bbox as *mut u8);
                    }
                    return;
                }
            };
            finish_task(&task, task.ret_tag, out);
            unsafe {
                rnx_closure_release(bbox as *mut u8);
            }
        }
        PoolTarget::Interp { module, func, heaps } => {
            let runner = POOL_INTERP_RUNNER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(runner) = runner else {
                if let Some(slot) = task.result.as_ref() {
                    task_complete(slot, task.ret_tag, 0, Some("pool interpreter runner missing".to_string()));
                }
                return;
            };
            let (start, end, arg, has_arg, is_range) = match task.call {
                PoolCall::Once { arg, has_arg } => (0, 0, arg, has_arg, false),
                PoolCall::Range { start, end } => (start, end, 0, false, true),
            };
            let slot = task.result.clone();
            runner(PoolInterpCall { module, func, heaps, closure_box: 0, start, end, arg, has_arg, is_range, result: slot, ret_tag: task.ret_tag });
        }
        PoolTarget::ClosureInterp { module, heaps, bbox } => {
            let runner = POOL_INTERP_RUNNER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(runner) = runner else {
                if let Some(slot) = task.result.as_ref() {
                    task_complete(slot, task.ret_tag, 0, Some("pool interpreter runner missing".to_string()));
                }
                return;
            };
            let (start, end, arg, has_arg, is_range) = match task.call {
                PoolCall::Once { arg, has_arg } => (0, 0, arg, has_arg, false),
                PoolCall::Range { start, end } => (start, end, 0, false, true),
            };
            let slot = task.result.clone();
            runner(PoolInterpCall { module, func: 0, heaps, closure_box: bbox, start, end, arg, has_arg, is_range, result: slot, ret_tag: task.ret_tag });
        }
    }
}

pub(crate) struct ThreadPoolEntry {
    pub(crate) queue: std::sync::Mutex<std::collections::VecDeque<PoolTask>>,
    pub(crate) work_cv: std::sync::Condvar,
    pub(crate) done_cv: std::sync::Condvar,
    pub(crate) active: std::sync::atomic::AtomicUsize,
    pub(crate) live: std::sync::atomic::AtomicUsize,
    pub(crate) shutdown: std::sync::atomic::AtomicBool,
    pub(crate) workers: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>,
    pub(crate) size: usize,
}

const REG_SHARDS: usize = 16;

fn reg_shard(key: u64) -> usize {
    ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 60) as usize
}

pub(crate) static SYNC_THREAD_POOLS: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<ThreadPoolEntry>>>>,
> = std::sync::LazyLock::new(|| {
    (0..REG_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeMap::new()))
        .collect()
});

fn sync_pool_shard(id: i64) -> &'static std::sync::Mutex<std::collections::BTreeMap<i64, std::sync::Arc<ThreadPoolEntry>>> {
    &SYNC_THREAD_POOLS[reg_shard(id as u64)]
}

pub(crate) fn pool_entry(id: i64) -> std::sync::Arc<ThreadPoolEntry> {
    sync_pool_shard(id)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .unwrap_or_else(|| unsafe {
            let msg = format!("thread pool {id} missing");
            rnx_panic(msg.as_ptr(), msg.len());
        })
}

pub(crate) fn pool_push_task(e: &std::sync::Arc<ThreadPoolEntry>, task: PoolTask) {
    e.active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    e.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(task);
    e.work_cv.notify_one();
}

pub(crate) fn pool_wait_idle(e: &std::sync::Arc<ThreadPoolEntry>) {
    let mut q = e.queue.lock().unwrap_or_else(|e| e.into_inner());
    while e.active.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        q = e.done_cv.wait(q).unwrap_or_else(|e| e.into_inner());
    }
}

fn pool_run_task(e: &std::sync::Arc<ThreadPoolEntry>, task: PoolTask) {
    // A fresh thread started with an empty defer stack. A reused worker
    // must not leak a previous task's entries (e.g. after a panic past
    // the pops) into the next task.
    let _ = DEFER_STACK.try_with(|s| {
        if let Ok(mut v) = s.try_borrow_mut() {
            v.clear();
        }
    });
    let result = task.result.clone();
    let ret_tag = task.ret_tag;
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exec_pool_task(task)));
    if outcome.is_err()
        && let Some(slot) = result.as_ref()
    {
        task_complete(slot, ret_tag, 0, Some("pool task panicked".to_string()));
    }
    {
        let _guard = e.queue.lock().unwrap_or_else(|e| e.into_inner());
        if e.active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            e.done_cv.notify_all();
        }
    }
}

pub(crate) fn pool_try_run_one(e: &std::sync::Arc<ThreadPoolEntry>) -> bool {
    let task = {
        let mut q = e.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.pop_front()
    };
    match task {
        Some(t) => {
            pool_run_task(e, t);
            true
        }
        None => false,
    }
}

pub(crate) fn pool_worker(e: std::sync::Arc<ThreadPoolEntry>) {
    loop {
        let task = {
            let mut q = e.queue.lock().unwrap_or_else(|e| e.into_inner());
            while q.is_empty() && !e.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                q = e.work_cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            match q.pop_front() {
                Some(t) => t,
                None => return,
            }
        };
        pool_run_task(&e, task);
    }
}

thread_local! {
    static SHARED_POOL_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static SHARED_POOL: std::sync::LazyLock<
    std::sync::Mutex<Option<std::sync::Arc<ThreadPoolEntry>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

// SHARED_POOL is set once under its lock and never replaced or cleared,
// so a per-thread cached Arc can never go stale.
thread_local! {
    static SHARED_POOL_CACHE: std::cell::RefCell<Option<std::sync::Arc<ThreadPoolEntry>>> =
        std::cell::RefCell::new(None);
}

fn shared_pool_cached() -> Option<std::sync::Arc<ThreadPoolEntry>> {
    SHARED_POOL_CACHE.try_with(|c| c.borrow().clone()).ok().flatten()
}

fn shared_pool_store(entry: &std::sync::Arc<ThreadPoolEntry>) {
    let _ = SHARED_POOL_CACHE.try_with(|c| *c.borrow_mut() = Some(entry.clone()));
}

fn shared_pool_entry() -> Option<std::sync::Arc<ThreadPoolEntry>> {
    if let Some(entry) = shared_pool_cached() {
        return Some(entry);
    }
    let mut slot = SHARED_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = slot.as_ref().cloned() {
        shared_pool_store(&entry);
        return Some(entry);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| (n.get() * 2).clamp(8, 64))
        .unwrap_or(8);
    let entry = std::sync::Arc::new(ThreadPoolEntry {
        queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
        work_cv: std::sync::Condvar::new(),
        done_cv: std::sync::Condvar::new(),
        active: std::sync::atomic::AtomicUsize::new(0),
        live: std::sync::atomic::AtomicUsize::new(0),
        shutdown: std::sync::atomic::AtomicBool::new(false),
        workers: std::sync::Mutex::new(Vec::new()),
        size: workers,
    });
    *slot = Some(entry.clone());
    shared_pool_store(&entry);
    Some(entry)
}

fn shared_pool_ensure(entry: &std::sync::Arc<ThreadPoolEntry>) -> bool {
    // Demand is the in-flight count plus the job about to be queued,
    // capped at the pool size. Nested spawns past the cap still complete
    // through shared_pool_help_once, so the cap cannot deadlock joins.
    let want = (entry.active.load(std::sync::atomic::Ordering::SeqCst) + 1)
        .min(entry.size)
        .max(1);
    loop {
        let live = entry.live.load(std::sync::atomic::Ordering::SeqCst);
        if live >= want {
            return true;
        }
        if entry
            .live
            .compare_exchange(
                live,
                live + 1,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            continue;
        }
        let ec = entry.clone();
        match std::thread::Builder::new()
            .name("rnx-shared-pool".to_string())
            .spawn(move || {
                SHARED_POOL_WORKER.with(|w| w.set(true));
                guard::guard_thread_init();
                pool_worker(ec)
            }) {
            Ok(h) => {
                entry
                    .workers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(h);
            }
            Err(_) => {
                entry.live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                return entry.live.load(std::sync::atomic::Ordering::SeqCst) > 0;
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn shared_pool_worker_count() -> usize {
    let slot = SHARED_POOL.lock().unwrap_or_else(|e| e.into_inner());
    match slot.as_ref() {
        Some(entry) => entry.live.load(std::sync::atomic::Ordering::SeqCst),
        None => 0,
    }
}

pub(crate) fn submit_shared_job(
    job: Box<dyn FnOnce() + Send>,
) -> Result<(), Box<dyn FnOnce() + Send>> {
    let Some(entry) = shared_pool_entry() else {
        return Err(job);
    };
    if entry.shutdown.load(std::sync::atomic::Ordering::SeqCst) || !shared_pool_ensure(&entry) {
        return Err(job);
    }
    pool_push_task(
        &entry,
        pool_task(
            PoolTarget::Job(job),
            PoolCall::Once { arg: 0, has_arg: false },
            None,
            0,
        ),
    );
    Ok(())
}

pub(crate) fn in_shared_pool_worker() -> bool {
    SHARED_POOL_WORKER
        .try_with(|w| w.get())
        .unwrap_or(false)
}

pub(crate) fn shared_pool_help_once() -> bool {
    if !in_shared_pool_worker() {
        return false;
    }
    let entry = shared_pool_cached().or_else(|| {
        let slot = SHARED_POOL.lock().unwrap_or_else(|e| e.into_inner());
        let entry = slot.clone();
        if let Some(entry) = &entry {
            shared_pool_store(entry);
        }
        entry
    });
    match entry {
        Some(entry) => pool_try_run_one(&entry),
        None => false,
    }
}

pub(crate) fn pool_stop(e: std::sync::Arc<ThreadPoolEntry>) {
    // The flag and the wakeup must share the queue lock: a worker
    // parked between check and wait would otherwise miss a lock-free
    // notify and hang join() forever.
    {
        let _guard = e.queue.lock().unwrap_or_else(|e| e.into_inner());
        e.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
        e.work_cv.notify_all();
    }
    let handles = std::mem::take(&mut *e.workers.lock().unwrap_or_else(|e| e.into_inner()));
    for h in handles {
        let _ = h.join();
    }
}

pub(crate) fn pool_check(id: i64) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = id;
        return Err(spawn_failed_msg());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if sync_pool_shard(id)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
        {
            Ok(())
        } else {
            Err(format!("thread pool {id} missing"))
        }
    }
}

pub(crate) fn pool_submit_task(id: i64, task: PoolTask) {
    let e = pool_entry(id);
    pool_push_task(&e, task);
}

pub(crate) fn pool_join(id: i64) {
    let e = pool_entry(id);
    pool_wait_idle(&e);
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
pub unsafe extern "C" fn rnx_thread_pool_init(id: i64, num_workers: i64) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (id, num_workers);
        return;
    }
    let workers = num_workers.max(1) as usize;
    // Init is idempotent for a live pool at the same size so shared pools
    // (such as the @std/fs pool, ensured on every *Async call) survive
    // concurrent ensure calls. A different size still resets the pool.
    // The lookup and the swap share one lock hold so racing inits cannot
    // orphan entries; the old pool stops outside the lock.
    let e = {
        let mut table = sync_pool_shard(id).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = table.get(&id) {
            if cur.size == workers && !cur.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
        }
        let e = std::sync::Arc::new(ThreadPoolEntry {
            queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
            work_cv: std::sync::Condvar::new(),
            done_cv: std::sync::Condvar::new(),
            active: std::sync::atomic::AtomicUsize::new(0),
            live: std::sync::atomic::AtomicUsize::new(0),
            shutdown: std::sync::atomic::AtomicBool::new(false),
            workers: std::sync::Mutex::new(Vec::new()),
            size: workers,
        });
        let old = table.insert(id, e.clone());
        drop(table);
        if let Some(o) = old {
            pool_stop(o);
        }
        e
    };
    let mut handles = e.workers.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..workers {
        let ec = e.clone();
        match std::thread::Builder::new().spawn(move || {
            guard::guard_thread_init();
            pool_worker(ec)
        }) {
            Ok(h) => handles.push(h),
            Err(_) => unsafe {
                rnx_panic(b"pool worker spawn failed\0".as_ptr(), "pool worker spawn failed".len());
            },
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit(id: i64, entry: usize, arg: i64, has_arg: i64) {
    pool_submit_task(
        id,
        pool_task(
            PoolTarget::Native(entry),
            PoolCall::Once { arg, has_arg: has_arg != 0 },
            None,
            0,
        ),
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit_handle(
    id: i64,
    entry: usize,
    arg: i64,
    has_arg: i64,
    ret_tag: u32,
) -> *mut u8 {
    let slot = task_box_new(ret_tag);
    let handle = task_box_handle(&slot);
    pool_submit_task(
        id,
        pool_task(
            PoolTarget::Native(entry),
            PoolCall::Once { arg, has_arg: has_arg != 0 },
            Some(slot),
            ret_tag,
        ),
    );
    handle
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit_closure(
    id: i64,
    bbox: usize,
    arg: i64,
    has_arg: i64,
    ret_tag: u32,
) -> *mut u8 {
    if bbox == 0 {
        return std::ptr::null_mut();
    }
    unsafe {
        rnx_retain(bbox as *mut u8);
    }
    let slot = task_box_new(ret_tag);
    let handle = task_box_handle(&slot);
    pool_submit_task(
        id,
        pool_task(
            PoolTarget::Closure { bbox },
            PoolCall::Once { arg, has_arg: has_arg != 0 },
            Some(slot),
            ret_tag,
        ),
    );
    handle
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_parallel_closure(
    id: i64,
    bbox: usize,
    start: i64,
    end: i64,
    chunk: i64,
) {
    if bbox == 0 {
        return;
    }
    let e = pool_entry(id);
    if end > start && chunk > 0 {
        let mut s = start;
        while s < end {
            let hi = (s + chunk).min(end);
            unsafe {
                rnx_retain(bbox as *mut u8);
            }
            pool_push_task(
                &e,
                pool_task(
                    PoolTarget::Closure { bbox },
                    PoolCall::Range { start: s, end: hi },
                    None,
                    0,
                ),
            );
            s = hi;
        }
    }
    pool_wait_idle(&e);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_parallel_for(
    id: i64,
    entry: usize,
    start: i64,
    end: i64,
    chunk: i64,
) {
    let e = pool_entry(id);
    if end > start && chunk > 0 {
        let mut s = start;
        while s < end {
            let hi = (s + chunk).min(end);
            pool_push_task(
                &e,
                pool_task(
                    PoolTarget::Native(entry),
                    PoolCall::Range { start: s, end: hi },
                    None,
                    0,
                ),
            );
            s = hi;
        }
    }
    pool_wait_idle(&e);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_join(id: i64) {
    pool_join(id);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_shutdown(id: i64) {
    let old = sync_pool_shard(id)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    match old {
        Some(e) => pool_stop(e),
        None => unsafe {
            let msg = format!("thread pool {id} missing");
            rnx_panic(msg.as_ptr(), msg.len());
        },
    }
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
pub unsafe extern "C" fn rnx_thread_spawn(
    entry_fn: unsafe extern "C" fn(*mut u8) -> *mut u8,
    _arg: *mut u8,
) -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (entry_fn, _arg);
        return -1;
    }
    let inner = RawEntry(entry_fn as usize);
    let pack = RawPack(Box::into_raw(Box::new((inner, 0usize))) as usize);
    let pack_addr = pack.0;
    let residency = JitResidency::enter_addr(entry_fn as usize);
    let (id, slot) = thread_alloc();
    struct PackReclaim {
        addr: usize,
        armed: bool,
    }
    impl PackReclaim {
        fn disarm(&mut self) {
            self.armed = false;
        }
    }
    impl Drop for PackReclaim {
        fn drop(&mut self) {
            if self.armed {
                let _ = unsafe { Box::from_raw(self.addr as *mut (RawEntry, usize)) };
            }
        }
    }
    let mut reclaim = PackReclaim { addr: pack_addr, armed: true };
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _residency = residency;
        guard::guard_thread_init();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            thread_main(reclaim.addr)
        }));
        let out = match &result {
            Ok(v) => (*v as u64, None),
            Err(_) => (0, None),
        };
        if result.is_ok() {
            reclaim.disarm();
        }
        thread_complete(&slot, out.0, out.1);
    });
    match submit_shared_job(job) {
        Ok(()) => id,
        Err(_job) => {
            drop(_job);
            thread_drop(id);
            -id
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join(handle: i64) -> u64 {
    let slot = match thread_take(handle) {
        Some(s) => s,
        None => return 0,
    };
    match thread_await(&slot) {
        Some((v, _)) => v,
        None => 0,
    }
}

pub(crate) static THREAD_OUTCOMES: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeMap<usize, Option<String>>>>,
> = std::sync::LazyLock::new(|| {
    (0..REG_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeMap::new()))
        .collect()
});

fn thread_outcome_shard(key: usize) -> &'static std::sync::Mutex<std::collections::BTreeMap<usize, Option<String>>> {
    &THREAD_OUTCOMES[reg_shard(key as u64)]
}

pub(crate) static THREAD_NEXT_ID: AtomicI64 = AtomicI64::new(1);
pub(crate) const THREAD_JOIN_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct NativeThreadSlot {
    pub(crate) id: i64,
    pub(crate) state: Mutex<Option<(u64, Option<String>)>>,
    pub(crate) cond: Condvar,
}

pub(crate) static THREAD_SLOTS: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeMap<i64, Arc<NativeThreadSlot>>>>,
> = std::sync::LazyLock::new(|| {
    (0..REG_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeMap::new()))
        .collect()
});

fn thread_slot_shard(id: i64) -> &'static std::sync::Mutex<std::collections::BTreeMap<i64, Arc<NativeThreadSlot>>> {
    &THREAD_SLOTS[reg_shard(id as u64)]
}

pub(crate) fn thread_alloc() -> (i64, Arc<NativeThreadSlot>) {
    let id = THREAD_NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let slot = Arc::new(NativeThreadSlot { id, state: Mutex::new(None), cond: Condvar::new() });
    thread_slot_shard(id)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, slot.clone());
    (id, slot)
}

pub(crate) fn thread_drop(id: i64) {
    thread_slot_shard(id).lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
}

pub(crate) static THREAD_VALUES: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeMap<i64, (u64, Option<String>)>>>,
> = std::sync::LazyLock::new(|| {
    (0..REG_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeMap::new()))
        .collect()
});

fn thread_value_shard(id: i64) -> &'static std::sync::Mutex<std::collections::BTreeMap<i64, (u64, Option<String>)>> {
    &THREAD_VALUES[reg_shard(id as u64)]
}

const THREAD_VALUE_CAP_PER_SHARD: usize = 512;

pub(crate) fn thread_complete(slot: &NativeThreadSlot, value: u64, err: Option<String>) {
    let cache_err = err.clone();
    if let Ok(mut s) = slot.state.lock() {
        if s.is_none() {
            *s = Some((value, err));
        }
    }
    slot.cond.notify_all();
    {
        let mut map = thread_value_shard(slot.id).lock().unwrap_or_else(|e| e.into_inner());
        map.insert(slot.id, (value, cache_err));
        while map.len() > THREAD_VALUE_CAP_PER_SHARD {
            let first = *map.keys().next().unwrap();
            map.remove(&first);
        }
    }
    thread_slot_shard(slot.id).lock().unwrap_or_else(|e| e.into_inner()).remove(&slot.id);
}

pub(crate) fn thread_take(id: i64) -> Option<Arc<NativeThreadSlot>> {
    if let Some(slot) = thread_slot_shard(id).lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
        return Some(slot);
    }
    let cached = {
        let mut map = thread_value_shard(id).lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&id)
    };
    cached.map(|(value, err)| {
        Arc::new(NativeThreadSlot {
            id,
            state: Mutex::new(Some((value, err))),
            cond: Condvar::new(),
        })
    })
}

pub(crate) fn thread_await(slot: &NativeThreadSlot) -> Option<(u64, Option<String>)> {
    let mut s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = std::time::Instant::now() + THREAD_JOIN_TIMEOUT;
    while s.is_none() {
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        if in_shared_pool_worker() {
            drop(s);
            let helped = shared_pool_help_once();
            s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.is_some() {
                break;
            }
            if helped {
                continue;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let slice = (deadline - now).min(Duration::from_millis(2));
            s = match slot.cond.wait_timeout(s, slice) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
            continue;
        }
        s = match slot.cond.wait_timeout(s, deadline - now) {
            Ok((g, _)) => g,
            Err(e) => e.into_inner().0,
        };
    }
    s.clone()
}

extern "C" fn closure_thread_main(box_arg: *mut u8, ret_tag: u32) -> u64 {
    let out = unsafe { rnx_closure_invoke0(box_arg) };
    let boxed = unsafe { rnx_any_box(ret_tag, out) };
    unsafe {
        rnx_closure_release(box_arg);
    }
    boxed
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "wasm32", allow(unreachable_code))]
pub unsafe extern "C" fn rnx_thread_spawn_closure(box_ptr: *mut u8, ret_tag: u32) -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (box_ptr, ret_tag);
        return -1;
    }
    if box_ptr.is_null() {
        return -1;
    }
    unsafe {
        rnx_retain(box_ptr);
    }
    let residency = jit_residency_for_box(box_ptr);
    let (id, slot) = thread_alloc();
    struct ClosureReclaim {
        ptr: usize,
        armed: bool,
    }
    impl ClosureReclaim {
        fn disarm(&mut self) {
            self.armed = false;
        }
    }
    impl Drop for ClosureReclaim {
        fn drop(&mut self) {
            if self.armed {
                unsafe {
                    rnx_closure_release(self.ptr as *mut u8);
                }
            }
        }
    }
    let mut reclaim = ClosureReclaim { ptr: box_ptr as usize, armed: true };
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _residency = residency;
        guard::guard_thread_init();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            closure_thread_main(reclaim.ptr as *mut u8, ret_tag)
        }));
        let out = match &result {
            Ok(v) => (*v, None),
            Err(_) => (0, Some("thread panicked".to_string())),
        };
        if result.is_ok() {
            reclaim.disarm();
        }
        thread_complete(&slot, out.0, out.1);
    });
    match submit_shared_job(job) {
        Ok(()) => id,
        Err(_job) => {
            drop(_job);
            thread_drop(id);
            -id
        }
    }
}

// The worker inherits the epoch of the closure it was spawned from, so the
// module holding that code cannot be freed while the worker is alive. The
// token is taken here, on the spawning thread, because that thread is
// itself running module code and therefore already counted.
fn jit_residency_for_box(box_ptr: *mut u8) -> JitResidency {
    if box_ptr.is_null() {
        return JitResidency::enter(0);
    }
    let tag = unsafe { (box_ptr.add(8) as *const u64).read_unaligned() };
    JitResidency::enter_tag(tag)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join_val(handle: i64) -> u64 {
    if handle < 0 {
        thread_outcome_shard(handle as usize)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(handle as usize, Some(spawn_failed_msg()));
        return 0;
    }
    let slot = match thread_take(handle) {
        Some(s) => s,
        None => return 0,
    };
    match thread_await(&slot) {
        Some((v, err)) => {
            thread_outcome_shard(handle as usize)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle as usize, err);
            v
        }
        None => {
            thread_outcome_shard(handle as usize)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle as usize, Some(format!("thread {handle} join timed out after 30s")));
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join_err(handle: i64) -> *mut u8 {
    let err = thread_outcome_shard(handle as usize)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize))
        .flatten();
    match err {
        Some(msg) => alloc_str(&msg),
        None => alloc_str(""),
    }
}

pub(crate) struct TaskSlot {
    pub(crate) done: bool,
    pub(crate) tag: u32,
    pub(crate) payload: u64,
    pub(crate) err: Option<String>,
}

pub struct TaskBox {
    pub(crate) slot: std::sync::Mutex<TaskSlot>,
    pub(crate) cv: std::sync::Condvar,
}

pub(crate) fn task_box_new(tag: u32) -> std::sync::Arc<TaskBox> {
    std::sync::Arc::new(TaskBox {
        slot: std::sync::Mutex::new(TaskSlot { done: false, tag, payload: 0, err: None }),
        cv: std::sync::Condvar::new(),
    })
}

pub(crate) fn task_box_handle(tb: &std::sync::Arc<TaskBox>) -> *mut u8 {
    let ptr = std::sync::Arc::into_raw(tb.clone()) as *mut u8;
    live_task_insert(ptr as usize);
    ptr
}

fn task_stall_timeout_from_env() -> std::time::Duration {
    std::env::var("RNX_TASK_STALL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(std::time::Duration::from_secs(5))
}

fn task_stall_timeout() -> std::time::Duration {
    #[cfg(test)]
    {
        task_stall_timeout_from_env()
    }
    #[cfg(not(test))]
    {
        static TIMEOUT: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
        *TIMEOUT.get_or_init(task_stall_timeout_from_env)
    }
}

pub(crate) static LIVE_TASKS: std::sync::LazyLock<
    Vec<std::sync::Mutex<std::collections::BTreeSet<usize>>>,
> = std::sync::LazyLock::new(|| {
    (0..REG_SHARDS)
        .map(|_| std::sync::Mutex::new(std::collections::BTreeSet::new()))
        .collect()
});

fn live_task_shard(addr: usize) -> &'static std::sync::Mutex<std::collections::BTreeSet<usize>> {
    &LIVE_TASKS[reg_shard(addr as u64)]
}

pub(crate) fn live_task_insert(addr: usize) {
    live_task_shard(addr).lock().unwrap_or_else(|e| e.into_inner()).insert(addr);
}

pub(crate) fn live_task_contains(addr: usize) -> bool {
    live_task_shard(addr).lock().unwrap_or_else(|e| e.into_inner()).contains(&addr)
}

pub(crate) fn live_task_remove(addr: usize) -> bool {
    live_task_shard(addr).lock().unwrap_or_else(|e| e.into_inner()).remove(&addr)
}

// Partial root set from sync registries only: SYNC_CHANNELS item words (Raw
// Any words and Heap addrs), THREAD_SLOTS outcome words, queued PoolTask
// closure bbox words with has_arg Once args and result TaskBox payloads, and
// LIVE_TASKS TaskBox payloads copied while holding that addr's shard lock.
// THREAD_OUTCOMES holds Rust Strings, PoolTarget::Job closures and interp
// heaps hold no enumerable words, Range args are loop indices, and
// LIVE_TASKS addrs are Rust TaskBox pointers, not heap words. This set alone
// is never sufficient to free from.
pub(crate) fn heap_root_words_sync() -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let channels: Vec<std::sync::Arc<ChannelQueue>> = SYNC_CHANNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for ch in channels {
        let q = ch.queue.lock().unwrap_or_else(|e| e.into_inner());
        for item in q.iter() {
            match item {
                ChanItem::Raw(v) => out.push(*v as usize),
                ChanItem::Heap(h) => out.push(h.addr),
            }
        }
    }
    let slots: Vec<std::sync::Arc<NativeThreadSlot>> = {
        let guards: Vec<_> = THREAD_SLOTS
            .iter()
            .map(|shard| shard.lock().unwrap_or_else(|e| e.into_inner()))
            .collect();
        guards.iter().flat_map(|g| g.values().cloned()).collect()
    };
    for slot in slots {
        let s = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((v, _)) = &*s {
            out.push(*v as usize);
        }
    }
    for shard in THREAD_VALUES.iter() {
        let map = shard.lock().unwrap_or_else(|e| e.into_inner());
        for (v, _) in map.values() {
            out.push(*v as usize);
        }
    }
    let mut pools: Vec<std::sync::Arc<ThreadPoolEntry>> = {
        let guards: Vec<_> = SYNC_THREAD_POOLS
            .iter()
            .map(|shard| shard.lock().unwrap_or_else(|e| e.into_inner()))
            .collect();
        guards.iter().flat_map(|g| g.values().cloned()).collect()
    };
    if let Some(entry) = SHARED_POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        pools.push(entry);
    }
    let mut boxes: Vec<std::sync::Arc<TaskBox>> = Vec::new();
    for e in pools {
        let q = e.queue.lock().unwrap_or_else(|e| e.into_inner());
        for t in q.iter() {
            match &t.target {
                PoolTarget::Closure { bbox } | PoolTarget::ClosureInterp { bbox, .. } => {
                    out.push(*bbox)
                }
                _ => {}
            }
            if let PoolCall::Once { arg, has_arg: true } = t.call {
                out.push(arg as usize);
            }
            if let Some(b) = &t.result {
                boxes.push(std::sync::Arc::clone(b));
            }
        }
    }
    for b in boxes {
        let s = b.slot.lock().unwrap_or_else(|e| e.into_inner());
        out.push(s.payload as usize);
    }
    for shard in LIVE_TASKS.iter() {
        let set = shard.lock().unwrap_or_else(|e| e.into_inner());
        for &addr in set.iter() {
            let Some(tb) = task_box_of(addr as *mut u8) else {
                continue;
            };
            let s = tb.slot.lock().unwrap_or_else(|e| e.into_inner());
            out.push(s.payload as usize);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub(crate) fn task_complete_pub(tb: &TaskBox, tag: u32, payload: u64, err: Option<String>) {
    task_complete(tb, tag, payload, err)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_await_val(handle: *mut u8) -> u64 {
    let tb = match task_live(handle).then(|| task_box_of(handle)).flatten() {
        Some(t) => t,
        None => return 0,
    };
    let mut s = tb.slot.lock().unwrap_or_else(|e| e.into_inner());
    let timeout = task_stall_timeout();
    while !s.done {
        s = match tb.cv.wait_timeout(s, timeout) {
            Ok((mut g, res)) => {
                if res.timed_out() && !g.done {
                    g.err = Some(format!(
                        "rnx task await stall: task {:p} (tag {}) saw no completion within {:?} (deadlocked or orphaned worker)",
                        handle, g.tag, timeout
                    ));
                    return 0;
                }
                g
            }
            Err(e) => e.into_inner().0,
        };
    }
    let (tag, payload) = (s.tag, s.payload);
    drop(s);
    unsafe {
        match any_box_addr(payload) {
            Some(_) => {
                rnx_any_retain(payload);
                payload
            }
            None => {
                let boxed = rnx_any_box(tag, payload);
                rnx_any_retain(boxed);
                boxed
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_await_err(handle: *mut u8) -> *mut u8 {
    // The worker holds its own Arc, so reclaiming the handle ref here only
    // drops the awaiter's share; a late worker completion writes to a live
    // box instead of freed memory.
    let (msg, payload) = match task_live(handle).then(|| task_box_of(handle)).flatten() {
        Some(tb) => {
            let s = tb.slot.lock().unwrap_or_else(|e| e.into_inner());
            (s.err.clone(), s.payload)
        }
        None => (Some("dead task".to_string()), 0),
    };
    if live_task_remove(handle as usize) {
        unsafe {
            drop(std::sync::Arc::from_raw(handle as *const TaskBox));
            rnx_any_release(payload);
        }
    }
    match msg {
        Some(m) => alloc_str(&m),
        None => alloc_str(""),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_tag(handle: *mut u8) -> u32 {
    match task_live(handle).then(|| task_box_of(handle)).flatten() {
        Some(tb) => tb.slot.lock().unwrap_or_else(|e| e.into_inner()).tag,
        None => TAG_NULL,
    }
}

pub(crate) static NEXT_POOL_ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1_000_000);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_pool_new(num_workers: i64) -> i64 {
    let id = NEXT_POOL_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        rnx_thread_pool_init(id, num_workers);
    }
    id
}

pub const STACK_RESERVE_BYTES: usize = 256 * 1024;

pub const STACK_EXHAUSTED_MSG: &str =
    "call stack exhausted (maximum recursion depth exceeded); rewrite deep recursion as a loop";

thread_local! {
    static STACK_FLOOR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn current_sp() -> usize {
    let probe = 0u64;
    std::hint::black_box(&probe) as *const u64 as usize
}

#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
pub(crate) fn query_stack_floor() -> (usize, usize) {
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return (0, 0);
        }
        let mut addr: *mut libc::c_void = std::ptr::null_mut();
        let mut size: usize = 0;
        let r = libc::pthread_attr_getstack(&attr, &mut addr, &mut size);
        libc::pthread_attr_destroy(&mut attr);
        if r != 0 || addr.is_null() || size == 0 {
            return (0, 0);
        }
        (addr as usize, size)
    }
}

#[cfg(any(not(target_os = "linux"), target_arch = "wasm32"))]
pub(crate) fn query_stack_floor() -> (usize, usize) {
    (0, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_stack_check() -> i64 {
    guard::guard_thread_init();
    let sp = current_sp();
    let mut floor = STACK_FLOOR.with(|c| c.get());
    if floor == 0 || sp < floor {
        (floor, _) = query_stack_floor();
        if floor == 0 {
            return i64::MAX;
        }
        STACK_FLOOR.with(|c| c.set(floor));
    }
    sp.saturating_sub(floor).min(i64::MAX as usize) as i64
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    unsafe extern "C" fn worker(_arg: *mut u8) -> *mut u8 {
        42 as *mut u8
    }

    #[test]
    fn spawn_join_roundtrip() {
        unsafe {
            let h = rnx_thread_spawn(worker, std::ptr::null_mut());
            assert!(h > 0);
            assert_eq!(rnx_thread_join(h), 42);
            assert_eq!(rnx_thread_join(-1), 0);
        }
    }

    #[test]
    fn shared_pool_reuses_workers_for_many_jobs() {
        let ids: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
        let done: std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)> =
            std::sync::Arc::new((std::sync::Mutex::new(0), std::sync::Condvar::new()));
        let total = 128usize;
        for _ in 0..total {
            let ids = ids.clone();
            let done = done.clone();
            let job: Box<dyn FnOnce() + Send> = Box::new(move || {
                ids.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(format!("{:?}", std::thread::current().id()));
                let mut n = done.0.lock().unwrap_or_else(|e| e.into_inner());
                *n += 1;
                done.1.notify_all();
            });
            assert!(submit_shared_job(job).is_ok(), "shared pool unavailable");
        }
        {
            let mut n = done.0.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while *n < total {
                let now = std::time::Instant::now();
                assert!(now < deadline, "shared pool jobs did not finish");
                n = done
                    .1
                    .wait_timeout(n, deadline - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        let workers = shared_pool_worker_count();
        assert!(workers >= 1, "shared pool has no workers");
        let distinct = ids.lock().unwrap_or_else(|e| e.into_inner()).len();
        assert!(
            distinct >= 1 && distinct <= workers,
            "distinct worker threads {distinct} exceeds pool size {workers}"
        );
        assert!(distinct < total, "every job ran on its own thread");
    }

    #[test]
    fn shared_pool_starts_with_no_workers() {
        let entry = shared_pool_entry().expect("shared pool missing");
        assert_eq!(
            entry.live.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "shared pool spawned workers before any job arrived"
        );
        assert!(entry.size >= 1, "shared pool capacity vanished");
    }

    #[test]
    fn shared_pool_worker_nested_spawn_join_completes() {
        let workers = 3usize;
        let gate: std::sync::Arc<(std::sync::Mutex<GateState>, std::sync::Condvar)> =
            std::sync::Arc::new((std::sync::Mutex::new(GateState::default()), std::sync::Condvar::new()));
        #[derive(Default)]
        struct GateState {
            blockers_started: usize,
            release: bool,
            outer_done: bool,
            outer_ok: bool,
        }
        for _ in 0..(workers - 1) {
            let gate = gate.clone();
            let job: Box<dyn FnOnce() + Send> = Box::new(move || {
                let mut s = gate.0.lock().unwrap_or_else(|e| e.into_inner());
                s.blockers_started += 1;
                gate.1.notify_all();
                while !s.release {
                    s = gate.1.wait(s).unwrap_or_else(|e| e.into_inner());
                }
            });
            assert!(submit_shared_job(job).is_ok(), "shared pool unavailable");
        }
        {
            let mut s = gate.0.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while s.blockers_started < workers - 1 {
                let now = std::time::Instant::now();
                assert!(now < deadline, "blockers did not start");
                s = gate
                    .1
                    .wait_timeout(s, deadline - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        let outer_gate = gate.clone();
        let outer: Box<dyn FnOnce() + Send> = Box::new(move || {
            let ok = unsafe {
                let h = rnx_thread_spawn(worker, std::ptr::null_mut());
                h > 0 && rnx_thread_join(h) == 42
            };
            let mut s = outer_gate.0.lock().unwrap_or_else(|e| e.into_inner());
            s.outer_done = true;
            s.outer_ok = ok;
            outer_gate.1.notify_all();
        });
        assert!(submit_shared_job(outer).is_ok(), "shared pool unavailable");
        {
            let mut s = gate.0.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !s.outer_done {
                let now = std::time::Instant::now();
                assert!(now < deadline, "nested spawn/join from pool worker deadlocked");
                s = gate
                    .1
                    .wait_timeout(s, deadline - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            assert!(s.outer_ok, "nested spawn/join returned wrong value");
            s.release = true;
            gate.1.notify_all();
        }
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn sharded_registries_parallel_balance() {
        const THREADS: usize = 8;
        const ITERS: usize = 400;
        std::thread::scope(|s| {
            for t in 0..THREADS {
                s.spawn(move || unsafe {
                    for i in 0..ITERS {
                        let addr = 0x7200_0000_0000usize + t * 0x10_0000 + i * 8;
                        live_task_insert(addr);
                        assert!(live_task_contains(addr));
                        assert!(live_task_remove(addr));
                        assert!(!live_task_contains(addr));
                        assert!(!live_task_remove(addr));

                        let (id, slot) = thread_alloc();
                        assert!(std::sync::Arc::ptr_eq(&thread_take(id).expect("slot missing"), &slot));
                        assert!(thread_take(id).is_none());

                        let handle = -800_000_000i64 - (t as i64) * 1_000_000 - i as i64;
                        assert_eq!(rnx_thread_join_val(handle), 0);
                        let err = rnx_thread_join_err(handle);
                        assert!(!err.is_null());
                        assert!(!native_str(err).is_empty());
                        rnx_release_str(err);
                        let err2 = rnx_thread_join_err(handle);
                        assert!(native_str(err2).is_empty());
                        rnx_release_str(err2);

                        let pool_id = -900_000_000i64 - (t as i64) * 1_000_000 - i as i64;
                        let entry = std::sync::Arc::new(ThreadPoolEntry {
                            queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
                            work_cv: std::sync::Condvar::new(),
                            done_cv: std::sync::Condvar::new(),
                            active: std::sync::atomic::AtomicUsize::new(0),
                            live: std::sync::atomic::AtomicUsize::new(0),
                            shutdown: std::sync::atomic::AtomicBool::new(false),
                            workers: std::sync::Mutex::new(Vec::new()),
                            size: 1,
                        });
                        sync_pool_shard(pool_id)
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(pool_id, entry.clone());
                        assert!(pool_check(pool_id).is_ok());
                        assert!(std::sync::Arc::ptr_eq(&pool_entry(pool_id), &entry));
                        let removed = sync_pool_shard(pool_id)
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&pool_id);
                        assert!(std::sync::Arc::ptr_eq(&removed.expect("pool missing"), &entry));
                        assert!(pool_check(pool_id).is_err());
                    }
                });
            }
        });
    }

    #[test]
    fn atomic_ops() {
        unsafe {
            rnx_sync_atomic_set(9001, 0);
            assert_eq!(rnx_sync_atomic_get(9001), 0);
            assert_eq!(rnx_sync_atomic_fetch_add(9001, 10), 0);
            assert_eq!(rnx_sync_atomic_get(9001), 10);
            assert!(rnx_sync_atomic_cas(9001, 10, 20));
            assert!(!rnx_sync_atomic_cas(9001, 10, 30));
            assert_eq!(rnx_sync_atomic_get(9001), 20);
        }
    }

    #[test]
    fn channel_send_recv_try_len() {
        unsafe {
            assert_eq!(rnx_sync_channel_try_recv(9002), -1);
            assert_eq!(rnx_sync_channel_len(9002), 0);
            rnx_sync_channel_send(9002, 7);
            rnx_sync_channel_send(9002, 8);
            assert_eq!(rnx_sync_channel_len(9002), 2);
            assert_eq!(rnx_sync_channel_try_recv(9002), 7);
            assert_eq!(rnx_sync_channel_recv(9002), 8);
            assert_eq!(rnx_sync_channel_try_recv(9002), -1);
        }
    }

    #[test]
    fn channel_blocks_until_send() {
        unsafe {
            let h = std::thread::spawn(|| rnx_sync_channel_recv(9003));
            std::thread::sleep(std::time::Duration::from_millis(50));
            rnx_sync_channel_send(9003, 123);
            assert_eq!(h.join().unwrap(), 123);
        }
    }

    #[test]
    fn mutex_lock_unlock_balanced() {
        unsafe {
            rnx_mutex_lock(9100);
            rnx_mutex_unlock(9100);
            assert!(rnx_mutex_try_lock(9100));
            rnx_mutex_unlock(9100);
        }
    }

    #[test]
    fn mutex_try_lock_fails_while_held() {
        unsafe {
            rnx_mutex_lock(9101);
            let seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let probe = seen.clone();
            let h = std::thread::spawn(move || {
                probe.store(rnx_mutex_try_lock(9101), std::sync::atomic::Ordering::SeqCst);
            });
            h.join().unwrap();
            assert!(!seen.load(std::sync::atomic::Ordering::SeqCst));
            rnx_mutex_unlock(9101);
            assert!(rnx_mutex_try_lock(9101));
            rnx_mutex_unlock(9101);
        }
    }

    #[test]
    fn mutex_serializes_increments() {
        unsafe {
            rnx_sync_atomic_set(9102, 0);
            let hs: Vec<_> = (0..4)
                .map(|_| {
                    std::thread::spawn(|| {
                        for _ in 0..500 {
                            rnx_mutex_lock(9102);
                            let v = rnx_sync_atomic_get(9102);
                            rnx_sync_atomic_set(9102, v + 1);
                            rnx_mutex_unlock(9102);
                        }
                    })
                })
                .collect();
            for h in hs {
                h.join().unwrap();
            }
            assert_eq!(rnx_sync_atomic_get(9102), 2000);
        }
    }

    #[test]
    fn rwlock_readers_share_writer_excludes() {
        unsafe {
            rnx_rwlock_read_lock(9103);
            assert!(!rnx_rwlock_try_write_lock(9103));
            assert!(rnx_rwlock_try_read_lock(9103));
            rnx_rwlock_read_unlock(9103);
            rnx_rwlock_read_unlock(9103);
            assert!(rnx_rwlock_try_write_lock(9103));
            assert!(!rnx_rwlock_try_read_lock(9103));
            assert!(!rnx_rwlock_try_write_lock(9103));
            rnx_rwlock_write_unlock(9103);
            assert!(rnx_rwlock_try_read_lock(9103));
            rnx_rwlock_read_unlock(9103);
        }
    }

    #[test]
    fn rwlock_writer_blocks_until_readers_release() {        unsafe {
            rnx_rwlock_read_lock(9104);
            rnx_rwlock_read_lock(9104);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = done.clone();
            let h = std::thread::spawn(move || {
                rnx_rwlock_write_lock(9104);
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                rnx_rwlock_write_unlock(9104);
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(!done.load(std::sync::atomic::Ordering::SeqCst));
            rnx_rwlock_read_unlock(9104);
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(!done.load(std::sync::atomic::Ordering::SeqCst));
            rnx_rwlock_read_unlock(9104);
            h.join().unwrap();
            assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        }
    }

    #[test]
    fn condvar_wait_wakes_on_notify() {
        unsafe {
            rnx_mutex_lock(9200);
            let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = fired.clone();
            let h = std::thread::spawn(move || {
                rnx_mutex_lock(9200);
                rnx_condvar_notify_one(9200);
                rnx_mutex_unlock(9200);
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            rnx_condvar_wait(9200, 9200);
            rnx_mutex_unlock(9200);
            h.join().unwrap();
            assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        }
    }

    #[test]
    fn condvar_wait_timeout_false_when_silent() {
        unsafe {
            rnx_mutex_lock(9201);
            let t0 = std::time::Instant::now();
            assert!(!rnx_condvar_wait_timeout(9201, 9201, 20));
            assert!(t0.elapsed() < std::time::Duration::from_secs(5));
            rnx_mutex_unlock(9201);
        }
    }

    #[test]
    fn barrier_rendezvous_single_leader() {
        unsafe {
            let leaders = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let followers = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let hs: Vec<_> = (0..4)
                .map(|_| {
                    let l = leaders.clone();
                    let f = followers.clone();
                    std::thread::spawn(move || {
                        if rnx_barrier_wait(9202, 4) {
                            l.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        } else {
                            f.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    })
                })
                .collect();
            for h in hs {
                h.join().unwrap();
            }
            assert_eq!(leaders.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(followers.load(std::sync::atomic::Ordering::SeqCst), 3);
        }
    }

    #[test]
    fn pool_runs_submit_tasks_to_completion() {
        static COUNT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        unsafe extern "C" fn inc(_: i64) -> i64 {
            COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            0
        }
        unsafe {
            COUNT.store(0, std::sync::atomic::Ordering::SeqCst);
            rnx_thread_pool_init(9300, 4);
            for _ in 0..10 {
                rnx_thread_pool_submit(9300, inc as *const () as usize, 0, 0);
            }
            rnx_thread_pool_join(9300);
            assert_eq!(COUNT.load(std::sync::atomic::Ordering::SeqCst), 10);
            rnx_thread_pool_shutdown(9300);
        }
    }

    #[test]
    fn pool_parallel_for_covers_every_index() {
        static SUM: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        unsafe extern "C" fn add(i: i64) -> i64 {
            SUM.fetch_add(i, std::sync::atomic::Ordering::SeqCst);
            0
        }
        unsafe {
            SUM.store(0, std::sync::atomic::Ordering::SeqCst);
            rnx_thread_pool_init(9301, 4);
            rnx_thread_pool_parallel_for(9301, add as *const () as usize, 0, 100, 7);
            assert_eq!(SUM.load(std::sync::atomic::Ordering::SeqCst), 4950);
            rnx_thread_pool_shutdown(9301);
        }
    }

    #[test]
    fn pool_id_reusable_after_shutdown() {
        static COUNT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        unsafe extern "C" fn inc(_: i64) -> i64 {
            COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            0
        }
        unsafe {
            COUNT.store(0, std::sync::atomic::Ordering::SeqCst);
            for _ in 0..2 {
                rnx_thread_pool_init(9302, 2);
                for _ in 0..5 {
                    rnx_thread_pool_submit(9302, inc as *const () as usize, 0, 1);
                }
                rnx_thread_pool_join(9302);
                rnx_thread_pool_shutdown(9302);
            }
            assert_eq!(COUNT.load(std::sync::atomic::Ordering::SeqCst), 10);
        }
    }

    #[test]
    fn pool_init_same_size_keeps_queued_tasks() {
        static COUNT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        unsafe extern "C" fn slow_inc(_: i64) -> i64 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            0
        }
        unsafe {
            COUNT.store(0, std::sync::atomic::Ordering::SeqCst);
            rnx_thread_pool_init(9310, 2);
            for _ in 0..6 {
                rnx_thread_pool_submit(9310, slow_inc as *const () as usize, 0, 1);
            }
            rnx_thread_pool_init(9310, 2);
            rnx_thread_pool_join(9310);
            assert_eq!(COUNT.load(std::sync::atomic::Ordering::SeqCst), 6);
            rnx_thread_pool_shutdown(9310);
        }
    }

    #[test]
    fn pool_task_panic_completes_with_error() {
        unsafe extern "C-unwind" fn boom(_: i64) -> u64 {
            panic!("boom");
        }
        unsafe {
            rnx_thread_pool_init(9320, 2);
            let h = rnx_thread_pool_submit_handle(9320, boom as *const () as usize, 0, 0, 0);
            assert!(!h.is_null());
            let _ = rnx_task_await_val(h);
            let e = rnx_task_await_err(h);
            assert!(!str_bytes(e).is_empty());
            rnx_thread_pool_join(9320);
            rnx_thread_pool_shutdown(9320);
        }
    }

    #[test]
    fn task_await_stall_then_late_completion_no_use_after_free() {
        unsafe extern "C-unwind" fn slow(_: i64) -> u64 {
            std::thread::sleep(std::time::Duration::from_millis(300));
            0
        }
        unsafe {
            std::env::set_var("RNX_TASK_STALL_MS", "20");
            rnx_thread_pool_init(9331, 2);
            for _ in 0..5 {
                let h = rnx_thread_pool_submit_handle(9331, slow as *const () as usize, 0, 0, 0);
                assert!(!h.is_null());
                let _ = rnx_task_await_val(h);
                let e = rnx_task_await_err(h);
                assert!(!str_bytes(e).is_empty());
            }
            rnx_thread_pool_join(9331);
            rnx_thread_pool_shutdown(9331);
            std::env::remove_var("RNX_TASK_STALL_MS");
        }
    }

    #[test]
    fn interp_runner_lock_released_during_task() {
        fn probe(_: PoolInterpCall) {
            assert!(
                POOL_INTERP_RUNNER.try_lock().is_ok(),
                "interp runner must not hold the runner lock while running"
            );
        }
        pool_set_interp_runner(probe);
        exec_pool_task(pool_task(
            PoolTarget::Interp {
                module: 0,
                func: 0,
                heaps: PoolHeaps {
                    objs: crate::value::Arena::new(),
                    arrs: Default::default(),
                    maps: Default::default(),
                    gmaps: Default::default(),
                },
            },
            PoolCall::Once { arg: 0, has_arg: false },
            None,
            0,
        ));
        *POOL_INTERP_RUNNER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[test]
    fn pool_init_new_size_resets() {
        static COUNT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        unsafe extern "C" fn inc(_: i64) -> i64 {
            COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            0
        }
        unsafe {
            COUNT.store(0, std::sync::atomic::Ordering::SeqCst);
            rnx_thread_pool_init(9311, 2);
            for _ in 0..4 {
                rnx_thread_pool_submit(9311, inc as *const () as usize, 0, 1);
            }
            rnx_thread_pool_join(9311);
            assert_eq!(COUNT.load(std::sync::atomic::Ordering::SeqCst), 4);
            rnx_thread_pool_init(9311, 3);
            for _ in 0..4 {
                rnx_thread_pool_submit(9311, inc as *const () as usize, 0, 1);
            }
            rnx_thread_pool_join(9311);
            assert_eq!(COUNT.load(std::sync::atomic::Ordering::SeqCst), 8);
            rnx_thread_pool_shutdown(9311);
        }
    }

    #[test]
    fn atomics_race_cleanly() {
        unsafe {
            rnx_sync_atomic_set(9004, 0);
            let hs: Vec<_> = (0..8).map(|_| std::thread::spawn(|| {
                for _ in 0..500 {
                    rnx_sync_atomic_fetch_add(9004, 1);
                }
            })).collect();
            for h in hs {
                h.join().unwrap();
            }
            assert_eq!(rnx_sync_atomic_get(9004), 4000);
        }
    }

    macro_rules! arc_counter {
        ($hits:ident, $dtor:ident) => {
            static $hits: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            unsafe extern "C" fn $dtor(_ptr: *mut u8) {
                $hits.fetch_add(1, Ordering::SeqCst);
            }
        };
    }

    arc_counter!(ARC_HITS_RACE, arc_dtor_race);
    arc_counter!(ARC_HITS_HANDOFF, arc_dtor_handoff);
    arc_counter!(ARC_HITS_DROP, arc_dtor_drop);

    fn live_obj() -> *mut u8 {
        unsafe {
            let p = rnx_alloc(24, 8);
            assert!(!p.is_null());
            (p as *mut u32).write(1);
            p
        }
    }

    #[test]
    fn arc_retain_release_race_cleanly() {
        unsafe {
            ARC_HITS_RACE.store(0, Ordering::SeqCst);
            let p = live_obj();
            let addr = p as usize;
            let hs: Vec<_> = (0..8)
                .map(|_| {
                    std::thread::spawn(move || {
                        let q = addr as *mut u8;
                        for _ in 0..500 {
                            rnx_retain(q);
                            rnx_release(q, 24, Some(arc_dtor_race));
                        }
                    })
                })
                .collect();
            for h in hs {
                h.join().unwrap();
            }
            assert_eq!(ARC_HITS_RACE.load(Ordering::SeqCst), 0);
            rnx_release(p, 24, Some(arc_dtor_race));
            assert_eq!(ARC_HITS_RACE.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn channel_object_handoff_transfers_ref() {
        unsafe {
            ARC_HITS_HANDOFF.store(0, Ordering::SeqCst);
            let dtor = arc_dtor_handoff as *const () as usize;
            let p = live_obj();
            rnx_sync_channel_send_obj(9101, p, 24, dtor);
            assert_eq!(rnx_sync_channel_len(9101), 1);
            let got = rnx_sync_channel_recv(9101);
            assert_eq!(got, p as i64);
            assert_eq!(ARC_HITS_HANDOFF.load(Ordering::SeqCst), 0);
            rnx_release(p, 24, Some(arc_dtor_handoff));
            assert_eq!(ARC_HITS_HANDOFF.load(Ordering::SeqCst), 0);
            rnx_release(got as *mut u8, 24, Some(arc_dtor_handoff));
            assert_eq!(ARC_HITS_HANDOFF.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn channel_drop_releases_queued_objects() {
        unsafe {
            ARC_HITS_DROP.store(0, Ordering::SeqCst);
            let dtor = arc_dtor_drop as *const () as usize;
            let mut ptrs = Vec::new();
            for _ in 0..5 {
                let p = live_obj();
                rnx_sync_channel_send_obj(9102, p, 24, dtor);
                ptrs.push(p);
            }
            assert_eq!(rnx_sync_channel_len(9102), 5);
            rnx_sync_channel_drop(9102);
            assert_eq!(rnx_sync_channel_len(9102), 0);
            assert_eq!(ARC_HITS_DROP.load(Ordering::SeqCst), 0);
            for p in ptrs {
                rnx_release(p, 24, Some(arc_dtor_drop));
            }
            assert_eq!(ARC_HITS_DROP.load(Ordering::SeqCst), 5);
        }
    }

    #[test]
    fn channel_str_and_array_roundtrip() {
        unsafe {
            let s = alloc_str("hi");
            rnx_sync_channel_send_str(9103, s);
            let got = rnx_sync_channel_recv(9103);
            let ptr = rnx_any_unbox(got as u64) as *const u8;
            assert!(rnx_string_eq(ptr, s));
            rnx_any_release(got as u64);
            rnx_release_str(s);
            let a = rnx_array_new(0, 8);
            rnx_array_push(a, 11, 8);
            rnx_sync_channel_send_array(9103, a, 8, 0);
            let back = rnx_sync_channel_recv(9103);
            assert_eq!(back, a as i64);
            assert_eq!(rnx_array_get(back as *const u8, 0, 8), 11);
            rnx_release_array(a, 8, None);
            rnx_release_array(back as *mut u8, 8, None);
        }
    }

    #[test]
    fn root_words_snapshot_sync_registries() {
        unsafe {
            rnx_sync_channel_send(9400, 777);
            let roots = heap_root_words_sync();
            assert!(roots.contains(&777usize), "raw channel word missing: {roots:x?}");
            assert_eq!(rnx_sync_channel_try_recv(9400), 777);
            assert!(!heap_root_words_sync().contains(&777usize), "received word kept");
            let s = alloc_str("hi");
            rnx_sync_channel_send_str(9400, s);
            assert!(
                heap_root_words_sync().contains(&(s as usize)),
                "heap channel word missing"
            );
            let got = rnx_sync_channel_recv(9400);
            rnx_any_release(got as u64);
            rnx_release_str(s);
            assert!(!heap_root_words_sync().contains(&(s as usize)), "received heap word kept");
            assert_eq!(rnx_thread_join_val(-940_000), 0);
            assert!(
                !heap_root_words_sync().contains(&((-940_000i64) as usize)),
                "thread outcome handle kept as root"
            );
            let err = rnx_thread_join_err(-940_000);
            rnx_release_str(err);
        }
        let (id, slot) = thread_alloc();
        thread_complete(&slot, 0x7500_0001, None);
        assert!(
            heap_root_words_sync().contains(&0x7500_0001usize),
            "thread slot word missing"
        );
        assert!(thread_take(id).is_some());
        assert!(
            !heap_root_words_sync().contains(&0x7500_0001usize),
            "taken thread slot word kept"
        );
        let pool_id = -940_000_001i64;
        let entry = std::sync::Arc::new(ThreadPoolEntry {
            queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
            work_cv: std::sync::Condvar::new(),
            done_cv: std::sync::Condvar::new(),
            active: std::sync::atomic::AtomicUsize::new(0),
            live: std::sync::atomic::AtomicUsize::new(0),
            shutdown: std::sync::atomic::AtomicBool::new(false),
            workers: std::sync::Mutex::new(Vec::new()),
            size: 1,
        });
        sync_pool_shard(pool_id)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pool_id, entry.clone());
        let tb = task_box_new(2);
        task_complete_pub(&tb, 2, 0x7600_0002, None);
        pool_push_task(
            &entry,
            PoolTask {
                target: PoolTarget::Closure { bbox: 0x7300_0003 },
                call: PoolCall::Once { arg: 0x7400_0004, has_arg: true },
                result: Some(tb.clone()),
                ret_tag: 2,
                _residency: JitResidency::enter(0),
            },
        );
        pool_push_task(
            &entry,
            PoolTask {
                target: PoolTarget::Native(0x7700_0006),
                call: PoolCall::Range { start: 0x7700_0005, end: 0x7700_0007 },
                result: None,
                ret_tag: 0,
                _residency: JitResidency::enter(0),
            },
        );
        let roots = heap_root_words_sync();
        assert!(roots.contains(&0x7300_0003usize), "pool bbox missing: {roots:x?}");
        assert!(roots.contains(&0x7400_0004usize), "pool arg missing: {roots:x?}");
        assert!(roots.contains(&0x7600_0002usize), "pool taskbox payload missing: {roots:x?}");
        assert!(!roots.contains(&0x7700_0005usize), "range start kept: {roots:x?}");
        assert!(!roots.contains(&0x7700_0006usize), "native entry kept: {roots:x?}");
        assert!(!roots.contains(&0x7700_0007usize), "range end kept: {roots:x?}");
        {
            let mut q = entry.queue.lock().unwrap_or_else(|e| e.into_inner());
            assert!(q.pop_front().is_some());
            assert!(q.pop_front().is_some());
        }
        sync_pool_shard(pool_id)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&pool_id);
        drop(tb);
        let roots = heap_root_words_sync();
        assert!(!roots.contains(&0x7300_0003usize), "popped bbox kept: {roots:x?}");
        assert!(!roots.contains(&0x7400_0004usize), "popped arg kept: {roots:x?}");
        assert!(!roots.contains(&0x7600_0002usize), "popped payload kept: {roots:x?}");
        let tb2 = task_box_new(3);
        let handle = task_box_handle(&tb2);
        let haddr = handle as usize;
        task_complete_pub(&tb2, 3, 0x7600_0010, None);
        let roots = heap_root_words_sync();
        assert!(roots.contains(&0x7600_0010usize), "live payload missing: {roots:x?}");
        assert!(!roots.contains(&haddr), "live task addr kept as root: {roots:x?}");
        assert!(live_task_remove(haddr));
        drop(unsafe { std::sync::Arc::from_raw(handle as *const TaskBox) });
        drop(tb2);
        assert!(
            !heap_root_words_sync().contains(&0x7600_0010usize),
            "removed live payload kept"
        );
    }

    #[test]
    fn root_words_snapshot_during_concurrent_insert_remove() {
        const BASE: usize = 0x7300_0000_0000;
        let inserted: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<usize>>> =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
        std::thread::scope(|s| {
            for t in 0..8usize {
                let inserted = std::sync::Arc::clone(&inserted);
                s.spawn(move || unsafe {
                    let cid = 9600 + t as i64;
                    let pool_id = -950_000_000i64 - (t as i64) * 1_000_000;
                    let entry = std::sync::Arc::new(ThreadPoolEntry {
                        queue: std::sync::Mutex::new(std::collections::VecDeque::new()),
                        work_cv: std::sync::Condvar::new(),
                        done_cv: std::sync::Condvar::new(),
                        active: std::sync::atomic::AtomicUsize::new(0),
                        live: std::sync::atomic::AtomicUsize::new(0),
                        shutdown: std::sync::atomic::AtomicBool::new(false),
                        workers: std::sync::Mutex::new(Vec::new()),
                        size: 1,
                    });
                    sync_pool_shard(pool_id)
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(pool_id, entry.clone());
                    for i in 0..200usize {
                        let off = t * 0x10_0000 + i * 16;
                        let raw = 512 + t * 400 + i;
                        inserted.lock().unwrap_or_else(|e| e.into_inner()).insert(raw);
                        rnx_sync_channel_send(cid, raw as i64);
                        let _ = rnx_sync_channel_try_recv(cid);
                        let bbox = BASE + off;
                        let arg = 0x7400_0000_0000 + off;
                        let payload = 0x7600_0000_0000 + off;
                        let live_payload = 0x7600_0000_0000 + 0x8000_0000 + off;
                        let slotval = 0x7500_0000_0000 + off;
                        {
                            let mut set = inserted.lock().unwrap_or_else(|e| e.into_inner());
                            set.insert(bbox);
                            set.insert(arg);
                            set.insert(payload);
                            set.insert(live_payload);
                            set.insert(slotval);
                        }
                        let tb = task_box_new(2);
                        task_complete_pub(&tb, 2, payload as u64, None);
                        pool_push_task(
                            &entry,
                            PoolTask {
                                target: PoolTarget::Closure { bbox },
                                call: PoolCall::Once { arg: arg as i64, has_arg: true },
                                result: Some(tb.clone()),
                                ret_tag: 2,
                                _residency: JitResidency::enter(0),
                            },
                        );
                        let popped = entry.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                        drop(popped);
                        drop(tb);
                        let (tid, slot) = thread_alloc();
                        thread_complete(&slot, slotval as u64, None);
                        assert!(thread_take(tid).is_some());
                        let tb2 = task_box_new(3);
                        let handle = task_box_handle(&tb2);
                        task_complete_pub(&tb2, 3, live_payload as u64, None);
                        assert!(live_task_remove(handle as usize));
                        drop(std::sync::Arc::from_raw(handle as *const TaskBox));
                        drop(tb2);
                    }
                    sync_pool_shard(pool_id)
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&pool_id);
                });
            }
            for _ in 0..300 {
                let roots = heap_root_words_sync();
                let set = inserted.lock().unwrap_or_else(|e| e.into_inner());
                for &w in roots.iter().filter(|&&w| {
                    (BASE..0x7700_0000_0000).contains(&w) || (512..4096).contains(&w)
                }) {
                    assert!(set.contains(&w), "snapshot word {w:#x} was never inserted");
                }
            }
        });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_register(_vector: i64, _fid: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_register_code(_fid: i64, _addr: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_enable() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_disable() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_enabled() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_end(_vector: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_port_in(_port: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_port_out(_port: i64, _value: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_wait() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_pause() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_barrier() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sysreg_read(_reg: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sysreg_write(_reg: i64, _value: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_msr_read(_index: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_msr_write(_index: i64, _value: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cpuid(_leaf: i64, _subleaf: i64, _which: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_rdtsc() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cr3_read() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cr3_write(_value: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_invlpg(_addr: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dc_cvac(_addr: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_ic_ivau(_addr: i64) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_dsb() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_dmb() {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_isb() {}
