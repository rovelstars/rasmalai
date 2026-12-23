use super::collections::{arr_data, arr_write, bytes_len_impl, bytes_state, rnx_array_new};
use super::common::{IntHashMap, IntHashSet, alloc_str, native_str};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{Read, Write};
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

#[cfg(not(target_arch = "wasm32"))]
#[path = "tls.rs"]
pub mod tls;

const WAKE_TOKEN: mio::Token = mio::Token(0);
const MAX_CHUNK: usize = 65536;
const PARK_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct SlotState {
    done: bool,
    cancelled: bool,
    result: i64,
}

pub(crate) struct OpSlot {
    state: Mutex<SlotState>,
    cond: Condvar,
    task: AtomicI64,
    done_flag: AtomicBool,
    cancelled_flag: AtomicBool,
    waiters: AtomicI64,
}

impl OpSlot {
    pub(crate) fn new() -> OpSlot {
        OpSlot {
            state: Mutex::new(SlotState { done: false, cancelled: false, result: -1 }),
            cond: Condvar::new(),
            task: AtomicI64::new(0),
            done_flag: AtomicBool::new(false),
            cancelled_flag: AtomicBool::new(false),
            waiters: AtomicI64::new(0),
        }
    }

    pub fn bind_task(&self, task: i64) {
        let s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let prev = self.task.swap(task, Ordering::SeqCst);
        if prev <= 0 && s.done && !s.cancelled {
            let result = s.result;
            drop(s);
            signal_task(task, result);
        }
    }

    pub(crate) fn complete(&self, result: i64) {
        let mut s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if s.done {
            return;
        }
        s.done = true;
        let notify = self.waiters.load(Ordering::SeqCst) > 0;
        if s.cancelled {
            s.result = -4;
            self.done_flag.store(true, Ordering::SeqCst);
            self.cancelled_flag.store(true, Ordering::SeqCst);
            drop(s);
            if notify {
                self.cond.notify_all();
            }
            return;
        }
        s.result = result;
        self.done_flag.store(true, Ordering::SeqCst);
        let task = self.task.load(Ordering::SeqCst);
        drop(s);
        if notify {
            self.cond.notify_all();
        }
        if task > 0 {
            signal_task(task, result);
        }
    }

    pub(crate) fn cancel(&self) {
        let mut s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.cancelled = true;
        self.cancelled_flag.store(true, Ordering::SeqCst);
        if s.done {
            return;
        }
        s.done = true;
        s.result = -4;
        self.done_flag.store(true, Ordering::SeqCst);
        let notify = self.waiters.load(Ordering::SeqCst) > 0;
        drop(s);
        if notify {
            self.cond.notify_all();
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done_flag.load(Ordering::SeqCst)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled_flag.load(Ordering::SeqCst)
    }

    pub(crate) fn snapshot(&self) -> (bool, bool, i64) {
        match self.state.lock() {
            Ok(s) => (s.done, s.cancelled, s.result),
            Err(_) => (true, false, -1),
        }
    }

    pub(crate) fn result_peek(&self) -> i64 {
        match self.state.lock() {
            Ok(s) => s.result,
            Err(_) => -1,
        }
    }

    pub(crate) fn park_timeout(&self, _op: Op, _handle: i64, timeout: Duration) -> i64 {
        let mut s = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return -1,
        };
        loop {
            if s.done {
                return s.result;
            }
            self.waiters.fetch_add(1, Ordering::SeqCst);
            let (g, res) = match self.cond.wait_timeout(s, timeout) {
                Ok(v) => {
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    v
                }
                Err(_) => {
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    return -1;
                }
            };
            s = g;
            if res.timed_out() && !s.done {
                continue;
            }
            if s.done {
                return s.result;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Connect,
    Read,
    Write,
    Accept,
    TlsHandshake,
    TlsRead,
    TlsWrite,
    Dns,
}

pub(crate) struct Request {
    pub(crate) handle: i64,
    pub(crate) op: Op,
    pub(crate) max: i64,
    pub(crate) payload: Vec<u8>,
    pub(crate) slot: std::sync::Arc<OpSlot>,
    pub(crate) recv_buf: i64,
    pub(crate) buf_off: i64,
    pub(crate) buf_len: i64,
    pub(crate) deadline: Option<Instant>,
    pub(crate) target: Option<&'static Reactor>,
}

pub(crate) struct DeadlineOp {
    slot: std::sync::Arc<OpSlot>,
    handle: i64,
    op: Op,
}

fn deadline_from_timeout_ms(timeout_ms: i64) -> Option<Instant> {
    if timeout_ms < 0 {
        None
    } else {
        Instant::now().checked_add(Duration::from_millis(timeout_ms as u64))
    }
}

fn poll_timeout(conn: &mut ConnState) -> Option<Duration> {
    loop {
        let &(deadline, seq) = &conn.deadlines.peek()?.0;
        let stale = match conn.deadline_ops.get(&seq) {
            None => true,
            Some(op) => op.slot.is_done(),
        };
        if stale {
            conn.deadlines.pop();
            conn.deadline_ops.remove(&seq);
            continue;
        }
        return Some(deadline.saturating_duration_since(Instant::now()));
    }
}

const DEADLINE_SCRUB_MIN: usize = 1024;

fn scrub_deadline_ops(conn: &mut ConnState) {
    conn.deadline_inserts_since_scrub = 0;
    let mut stale: Vec<u64> = Vec::new();
    for (seq, op) in conn.deadline_ops.iter() {
        if op.slot.is_done() {
            stale.push(*seq);
        }
    }
    if stale.is_empty() {
        return;
    }
    for seq in &stale {
        conn.deadline_ops.remove(seq);
    }
    if conn.deadlines.is_empty() {
        return;
    }
    let live: Vec<_> = std::mem::take(&mut conn.deadlines)
        .into_iter()
        .filter(|Reverse((_, seq))| conn.deadline_ops.contains_key(seq))
        .collect();
    conn.deadlines = live.into_iter().collect();
}

fn register_deadline(
    inner: &std::sync::Arc<Inner>,
    deadline: Instant,
    handle: i64,
    op: Op,
    slot: std::sync::Arc<OpSlot>,
) -> bool {
    if let Ok(mut conn) = inner.conn.lock() {
        let seq = conn.next_deadline_seq;
        conn.next_deadline_seq = conn.next_deadline_seq.wrapping_add(1);
        conn.deadline_ops.insert(seq, DeadlineOp { slot, handle, op });
        conn.deadlines.push(Reverse((deadline, seq)));
        conn.deadline_inserts_since_scrub += 1;
        if conn.deadline_inserts_since_scrub >= DEADLINE_SCRUB_MIN
            && conn.deadline_inserts_since_scrub * 2 >= conn.deadline_ops.len()
        {
            scrub_deadline_ops(&mut conn);
        }
        return inner.reactor_idle.load(Ordering::SeqCst)
            && conn.poll_at.is_none_or(|at| deadline < at);
    }
    false
}

fn timeout_error(op: Op) -> &'static str {
    match op {
        Op::Write | Op::TlsWrite => "send failed: timed out",
        Op::Connect => "connect failed: timed out",
        Op::Accept => "accept failed: timed out",
        Op::TlsHandshake => "handshake failed: timed out",
        Op::Read | Op::TlsRead | Op::Dns => "recv failed: timed out",
    }
}

fn expire_due(inner: &std::sync::Arc<Inner>) {
    let due: Vec<(DeadlineOp, String)> = {
        let mut conn = match inner.conn.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let now = Instant::now();
        let mut due = Vec::new();
        loop {
            let Some(&(deadline, seq)) = conn.deadlines.peek().map(|r| &r.0) else {
                break;
            };
            if deadline > now {
                break;
            }
            conn.deadlines.pop();
            if let Some(op) = conn.deadline_ops.remove(&seq) {
                if !op.slot.is_done() {
                    let text = timeout_error(op.op).to_string();
                    due.push((op, text));
                }
            }
        }
        due
    };
    for (op, text) in due {
        if let Some(entry) = table_entry(inner, op.handle) {
            if let Ok(mut entry) = entry.lock() {
                entry.error = text;
            }
        }
        op.slot.complete(-3);
    }
}

pub(crate) struct SocketEntry {
    pub(crate) stream: Arc<Mutex<mio::net::TcpStream>>,
    pub(crate) token: mio::Token,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
    write_pos: usize,
    error: String,
    closed: bool,
    write_watch: bool,
}

type SocketRef = Arc<Mutex<SocketEntry>>;

const WRITE_BUF_CAP: usize = MAX_CHUNK;

fn table_entry(inner: &Inner, handle: i64) -> Option<SocketRef> {
    inner.conn.lock().ok()?.table.get(&handle).cloned()
}

fn lock_stream(entry: &SocketEntry) -> std::sync::MutexGuard<'_, mio::net::TcpStream> {
    entry.stream.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_write_watch(inner: &Inner, entry: &mut SocketEntry, want: bool) {
    if entry.write_watch == want {
        return;
    }
    let interest = if want {
        mio::Interest::READABLE | mio::Interest::WRITABLE
    } else {
        mio::Interest::READABLE
    };
    let mut stream = lock_stream(entry);
    if inner
        .registry
        .reregister(&mut *stream, entry.token, interest)
        .is_ok()
    {
        drop(stream);
        entry.write_watch = want;
    }
}

pub(crate) enum FlushOutcome {
    Done,
    Blocked,
    Error,
}

fn flush_entry_write(entry: &mut SocketEntry) -> FlushOutcome {
    loop {
        if entry.write_pos >= entry.write_buf.len() {
            break;
        }
        let result = {
            let mut stream = lock_stream(entry);
            stream.write(&entry.write_buf[entry.write_pos..])
        };
        match result {
            Ok(0) => return FlushOutcome::Blocked,
            Ok(n) => entry.write_pos += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return FlushOutcome::Blocked;
            }
            Err(e) => {
                entry.error = format!("send failed: {e}");
                entry.write_buf.clear();
                entry.write_pos = 0;
                return FlushOutcome::Error;
            }
        }
    }
    entry.write_buf.clear();
    entry.write_pos = 0;
    FlushOutcome::Done
}

struct ListenerEntry {
    listener: mio::net::TcpListener,
    token: mio::Token,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct TokenIndex {
    by_token: Vec<Option<i64>>,
    by_handle: IntHashMap<i64, Vec<mio::Token>>,
    // Token numbers freed by clear/retain; take_token reuses them before
    // the monotonic counter advances, so by_token is bounded by the peak
    // concurrent token count instead of the ever-connected count.
    // A token is freed only after deregister on every close path, and
    // tokens are never exposed outside this module. A stale event from
    // an already-polled batch naming a reused token therefore resolves
    // to the new handle and triggers one spurious (idempotent) retry of
    // its queued ops, never a wrong completion.
    free: Vec<usize>,
}

impl TokenIndex {
    pub(crate) fn get(&self, token: mio::Token) -> Option<i64> {
        self.by_token.get(token.0).copied().flatten()
    }

    fn index_token(&mut self, handle: i64, token: mio::Token) {
        let tokens = self.by_handle.entry(handle).or_default();
        if !tokens.contains(&token) {
            tokens.push(token);
        }
    }

    fn unindex_token(&mut self, handle: i64, token: mio::Token) {
        let empty = match self.by_handle.get_mut(&handle) {
            Some(tokens) => {
                if let Some(pos) = tokens.iter().position(|t| *t == token) {
                    tokens.remove(pos);
                }
                tokens.is_empty()
            }
            None => false,
        };
        if empty {
            self.by_handle.remove(&handle);
        }
    }

    pub(crate) fn insert(&mut self, token: mio::Token, handle: i64) {
        if token.0 >= self.by_token.len() {
            self.by_token.resize(token.0 + 1, None);
        }
        let old = self.by_token[token.0].replace(handle);
        if let Some(old) = old {
            if old != handle {
                self.unindex_token(old, token);
            }
        }
        self.index_token(handle, token);
    }

    pub(crate) fn take_token(&mut self, next: &AtomicUsize) -> mio::Token {
        match self.free.pop() {
            Some(index) => mio::Token(index),
            None => mio::Token(next.fetch_add(1, Ordering::Relaxed)),
        }
    }

    // Caller guarantees the token was never registered or inserted
    // (the register-failed paths); those paths leak it otherwise.
    pub(crate) fn recycle_unused(&mut self, token: mio::Token) {
        if self.get(token).is_none() && !self.free.contains(&token.0) {
            self.free.push(token.0);
        }
    }

    pub(crate) fn clear(&mut self, token: mio::Token) {
        let removed = match self.by_token.get_mut(token.0) {
            Some(slot) => slot.take(),
            None => None,
        };
        if let Some(handle) = removed {
            self.free.push(token.0);
            self.unindex_token(handle, token);
        }
    }

    pub(crate) fn clear_handle(&mut self, handle: i64) {
        let Some(mut tokens) = self.by_handle.remove(&handle) else {
            return;
        };
        tokens.sort_unstable_by_key(|token| token.0);
        for token in tokens {
            if let Some(slot) = self.by_token.get_mut(token.0) {
                if *slot == Some(handle) {
                    *slot = None;
                    self.free.push(token.0);
                }
            }
        }
    }

    pub(crate) fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(mio::Token, &mut i64) -> bool,
    {
        for index in 0..self.by_token.len() {
            let Some(mut handle) = self.by_token[index].take() else {
                continue;
            };
            let original = handle;
            let token = mio::Token(index);
            if keep(token, &mut handle) {
                self.by_token[index] = Some(handle);
                if handle != original {
                    self.unindex_token(original, token);
                    self.index_token(handle, token);
                }
            } else {
                self.free.push(index);
                self.unindex_token(original, token);
            }
        }
    }

    pub(crate) fn rewrite_handle(&mut self, old_handle: i64, new_handle: i64) {
        if old_handle == new_handle {
            return;
        }
        let Some(tokens) = self.by_handle.remove(&old_handle) else {
            return;
        };
        let mut moved = Vec::new();
        for token in tokens {
            if let Some(slot) = self.by_token.get_mut(token.0) {
                if *slot == Some(old_handle) {
                    *slot = Some(new_handle);
                    moved.push(token);
                }
            }
        }
        let dest = self.by_handle.entry(new_handle).or_default();
        for token in moved {
            if !dest.contains(&token) {
                dest.push(token);
            }
        }
    }

    #[cfg(test)]
    fn slots(&self) -> usize {
        self.by_token.len()
    }

    #[cfg(test)]
    fn free_count(&self) -> usize {
        self.free.len()
    }

    #[cfg(test)]
    fn tokens_for_handle(&self, handle: i64) -> Vec<mio::Token> {
        self.by_handle.get(&handle).cloned().unwrap_or_default()
    }
}

// All per-connection state sits behind this one lock. Lock ordering
// is therefore trivial inside the connection state: the only locks
// taken while holding it are last_error (accept-failure path in
// try_accept) and OpSlot state (completions). OpSlot drops its state
// before signal_task, and signal_task only touches scheduler state
// without running user code or calling back into the reactor. The
// queue lock is never taken while holding this lock; every enqueue,
// requeue and take happens with no connection lock held. Before the
// merge the cross-lock pairs were table->pending_dns (drain/retry
// batches) and listeners->last_error; both are now plain field
// accesses under the single lock. Poisoning now spans all connection
// state instead of one map at a time.
#[derive(Default)]
pub(crate) struct ConnState {
    table: IntHashMap<i64, SocketRef>,
    listeners: IntHashMap<i64, ListenerEntry>,
    #[cfg(not(target_arch = "wasm32"))]
    sessions: IntHashMap<i64, tls::TlsSession>,
    #[cfg(not(target_arch = "wasm32"))]
    tls_dirty: IntHashSet<i64>,
    parked_slots: IntHashMap<i64, (i64, std::sync::Arc<OpSlot>)>,
    parked_by_handle: IntHashMap<i64, Vec<i64>>,
    pending_dns: IntHashMap<i64, Option<String>>,
    token_map: TokenIndex,
    dns: IntHashMap<i64, DnsEntry>,
    deadlines: BinaryHeap<Reverse<(Instant, u64)>>,
    deadline_ops: IntHashMap<u64, DeadlineOp>,
    next_deadline_seq: u64,
    deadline_inserts_since_scrub: usize,
    tombstoned_tasks: IntHashSet<i64>,
    poll_at: Option<Instant>,
}

impl ConnState {
    fn unindex_parked(&mut self, handle: i64, slot_id: i64) {
        let empty = match self.parked_by_handle.get_mut(&handle) {
            Some(ids) => {
                if let Some(pos) = ids.iter().position(|id| *id == slot_id) {
                    ids.remove(pos);
                }
                ids.is_empty()
            }
            None => false,
        };
        if empty {
            self.parked_by_handle.remove(&handle);
        }
    }

    fn insert_parked(&mut self, slot_id: i64, handle: i64, slot: std::sync::Arc<OpSlot>) {
        if let Some((old_handle, _)) = self.parked_slots.insert(slot_id, (handle, slot)) {
            if old_handle != handle {
                self.unindex_parked(old_handle, slot_id);
            }
        }
        let ids = self.parked_by_handle.entry(handle).or_default();
        if !ids.contains(&slot_id) {
            ids.push(slot_id);
        }
    }

    fn remove_parked(&mut self, slot_id: i64) -> Option<(i64, std::sync::Arc<OpSlot>)> {
        let removed = self.parked_slots.remove(&slot_id)?;
        self.unindex_parked(removed.0, slot_id);
        Some(removed)
    }

    fn take_parked_for_handle(&mut self, handle: i64) -> Vec<std::sync::Arc<OpSlot>> {
        let Some(ids) = self.parked_by_handle.remove(&handle) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(ids.len());
        for slot_id in ids {
            if let Some((_, slot)) = self.parked_slots.remove(&slot_id) {
                out.push(slot);
            }
        }
        out
    }
}

pub(crate) struct Inner {
    pub(crate) conn: Mutex<ConnState>,
    pub(crate) queue: Mutex<PendingQueues>,
    pub(crate) next_handle: AtomicI64,
    pub(crate) next_slot: AtomicI64,
    pub(crate) next_token: AtomicUsize,
    pub(crate) last_error: Mutex<String>,
    pub(crate) registry: mio::Registry,
    pub(crate) reactor_idle: AtomicBool,
    pub(crate) tombstoned_any: AtomicBool,
}

#[derive(Default)]
pub(crate) struct PendingQueues {
    by_handle: IntHashMap<i64, std::collections::VecDeque<Request>>,
    order: std::collections::VecDeque<i64>,
    waiting: IntHashMap<i64, Vec<Request>>,
    parked_accepts: IntHashMap<i64, Vec<Request>>,
}

impl PendingQueues {
    fn push(&mut self, req: Request) {
        let handle = req.handle;
        let queue = self.by_handle.entry(handle).or_default();
        if queue.is_empty() {
            self.order.push_back(handle);
        }
        queue.push_back(req);
    }

    fn push_many(&mut self, reqs: Vec<Request>) {
        for req in reqs {
            self.push(req);
        }
    }

    fn push_waiting(&mut self, reqs: Vec<Request>) {
        for req in reqs {
            self.waiting.entry(req.handle).or_default().push(req);
        }
    }

    fn take_handle(&mut self, handle: i64) -> Vec<Request> {
        let mut out: Vec<Request> = self
            .by_handle
            .remove(&handle)
            .map(|queue| queue.into_iter().collect())
            .unwrap_or_default();
        if let Some(wait) = self.waiting.remove(&handle) {
            out.extend(wait);
        }
        out
    }

    fn take_all_for(&mut self, handle: i64) -> Vec<Request> {
        let mut out = self.take_handle(handle);
        if let Some(accepts) = self.parked_accepts.remove(&handle) {
            out.extend(accepts);
        }
        out
    }

    fn take_all(&mut self) -> Vec<Request> {
        let total: usize = self.by_handle.values().map(|queue| queue.len()).sum();
        let mut out = Vec::with_capacity(total);
        while let Some(handle) = self.order.pop_front() {
            if let Some(queue) = self.by_handle.remove(&handle) {
                out.extend(queue);
            }
        }
        for (_, queue) in self.by_handle.drain() {
            out.extend(queue);
        }
        out
    }
}

impl Inner {
    pub(crate) fn enqueue(&self, req: Request) -> bool {
        match self.queue.lock() {
            Ok(mut queue) => {
                queue.push(req);
                true
            }
            Err(_) => false,
        }
    }

    pub(crate) fn try_requeue(&self, reqs: Vec<Request>) -> Option<Vec<Request>> {
        match self.queue.lock() {
            Ok(mut queue) => {
                queue.push_waiting(reqs);
                None
            }
            Err(_) => Some(reqs),
        }
    }

    pub(crate) fn take_handle_queue(&self, handle: i64) -> Vec<Request> {
        match self.queue.lock() {
            Ok(mut queue) => queue.take_handle(handle),
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn park_accept(&self, req: Request) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.parked_accepts.entry(req.handle).or_default().push(req);
        }
    }

    pub(crate) fn take_parked_accepts(&self, handle: i64) -> Vec<Request> {
        match self.queue.lock() {
            Ok(mut queue) => queue.parked_accepts.remove(&handle).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn take_handle_all(&self, handle: i64) -> Vec<Request> {
        match self.queue.lock() {
            Ok(mut queue) => queue.take_all_for(handle),
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn take_all_queue(&self) -> Vec<Request> {
        match self.queue.lock() {
            Ok(mut queue) => queue.take_all(),
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn take_last_error(&self) -> String {
        self.last_error
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    pub(crate) fn alloc_token(&self) -> mio::Token {
        if let Ok(mut conn) = self.conn.lock() {
            return conn.token_map.take_token(&self.next_token);
        }
        mio::Token(self.next_token.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn recycle_token(&self, token: mio::Token) {
        if let Ok(mut conn) = self.conn.lock() {
            conn.token_map.recycle_unused(token);
        }
    }

    pub(crate) fn token_handle(&self, token: mio::Token) -> Option<i64> {
        match self.conn.lock() {
            Ok(conn) => conn.token_map.get(token),
            Err(_) => None,
        }
    }

    pub(crate) fn queue_nonempty(&self) -> bool {
        match self.queue.lock() {
            Ok(queue) => queue.by_handle.values().any(|queued| !queued.is_empty()),
            Err(_) => false,
        }
    }

    pub(crate) fn park_slot(&self, slot_id: i64, handle: i64, slot: std::sync::Arc<OpSlot>) {
        if let Ok(mut conn) = self.conn.lock() {
            conn.insert_parked(slot_id, handle, slot);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn with_tls_session<R>(
        &self,
        handle: i64,
        f: impl FnOnce(&mut tls::TlsSession) -> R,
    ) -> Result<Option<R>, ()> {
        let mut conn = self.conn.lock().map_err(|_| ())?;
        match conn.sessions.get_mut(&handle) {
            Some(session) => {
                let result = f(session);
                if tls::session_needs_flush(session) {
                    conn.tls_dirty.insert(handle);
                } else {
                    conn.tls_dirty.remove(&handle);
                }
                Ok(Some(result))
            }
            None => {
                conn.tls_dirty.remove(&handle);
                Ok(None)
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn flush_dirty_tls_sessions(&self) {
        let mut conn = match self.conn.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if conn.tls_dirty.is_empty() {
            return;
        }
        let dirty = std::mem::take(&mut conn.tls_dirty);
        for handle in dirty {
            match conn.sessions.get_mut(&handle) {
                Some(session) => {
                    tls::flush_session_writes(session);
                    if tls::session_needs_flush(session) {
                        conn.tls_dirty.insert(handle);
                    }
                }
                None => {}
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_table_entry(&self, handle: i64) -> Result<Option<SocketRef>, ()> {
        let mut conn = self.conn.lock().map_err(|_| ())?;
        Ok(conn.table.remove(&handle))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn remove_tls_session(
        &self,
        handle: i64,
    ) -> Result<Option<tls::TlsSession>, ()> {
        let mut conn = self.conn.lock().map_err(|_| ())?;
        conn.tls_dirty.remove(&handle);
        Ok(conn.sessions.remove(&handle))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn insert_tls_session(
        &self,
        handle: i64,
        session: tls::TlsSession,
        old_handle: i64,
    ) {
        if let Ok(mut conn) = self.conn.lock() {
            conn.sessions.insert(handle, session);
            conn.tls_dirty.remove(&handle);
            conn.token_map.rewrite_handle(old_handle, handle);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn tls_close_cleanup(&self, handle: i64) {
        let slots = match self.conn.lock() {
            Ok(mut conn) => {
                let slots = conn.take_parked_for_handle(handle);
                conn.token_map.clear_handle(handle);
                conn.tls_dirty.remove(&handle);
                slots
            }
            Err(_) => Vec::new(),
        };
        for slot in slots {
            slot.complete(-1);
        }
    }
}

pub(crate) struct DnsEntry {
    slot: std::sync::Arc<OpSlot>,
    ip: Option<String>,
    err: Option<String>,
}

struct PollState {
    poll: mio::Poll,
    events: mio::Events,
}

pub struct Reactor {
    id: u64,
    pub(crate) registry: mio::Registry,
    pub(crate) waker: mio::Waker,
    pub(crate) inner: std::sync::Arc<Inner>,
    poll: Mutex<PollState>,
    reactor_thread: AtomicBool,
    inline_wake_pending: AtomicBool,
}

static NEXT_REACTOR_ID: AtomicU64 = AtomicU64::new(1);
static REACTORS: RwLock<Vec<&'static Reactor>> = RwLock::new(Vec::new());

std::thread_local! {
    static THREAD_REACTOR: std::cell::RefCell<Option<&'static Reactor>> =
        const { std::cell::RefCell::new(None) };
    static IN_REACTOR_POLL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BOUND_OWNER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static OWNER_REACTORS: std::sync::LazyLock<Mutex<IntHashMap<u64, &'static Reactor>>> =
    std::sync::LazyLock::new(|| Mutex::new(IntHashMap::default()));

struct ReactorPollGuard {
    id: u64,
}
impl Drop for ReactorPollGuard {
    fn drop(&mut self) {
        IN_REACTOR_POLL.with(|c| c.set(0));
    }
}

const REF_SHIFT: u32 = 32;
const REF_LOCAL_MASK: i64 = 0xFFFF_FFFF;

fn pack_ref(id: u64, local: i64) -> i64 {
    ((id as i64) << REF_SHIFT) | (local & REF_LOCAL_MASK)
}

fn ref_reactor_id(reference: i64) -> u64 {
    (reference.unsigned_abs() >> REF_SHIFT) as u64
}

pub(crate) fn alloc_handle(r: &Reactor) -> i64 {
    pack_ref(r.id, r.inner.next_handle.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn alloc_slot(r: &Reactor) -> i64 {
    pack_ref(r.id, r.inner.next_slot.fetch_add(1, Ordering::Relaxed))
}

fn reactor_by_id(id: u64) -> Option<&'static Reactor> {
    if id == 0 {
        return None;
    }
    REACTORS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get((id - 1) as usize)
        .copied()
}

pub(crate) fn reactor_for_ref(reference: i64) -> &'static Reactor {
    let id = ref_reactor_id(reference);
    let current = current_reactor();
    if id == 0 || id == current.id {
        return current;
    }
    reactor_by_id(id).unwrap_or(current)
}

pub(crate) fn current_reactor() -> &'static Reactor {
    THREAD_REACTOR.with(|cell| {
        if let Some(r) = *cell.borrow() {
            return r;
        }
        let poll = mio::Poll::new().expect("net reactor poll");
        let registry = poll.registry().try_clone().expect("net reactor registry");
        let waker = mio::Waker::new(&registry, WAKE_TOKEN).expect("net reactor waker");
        let mut reactors = REACTORS.write().unwrap_or_else(|e| e.into_inner());
        let id = NEXT_REACTOR_ID.fetch_add(1, Ordering::Relaxed);
        let inner = std::sync::Arc::new(Inner {
            conn: Mutex::new(ConnState::default()),
            queue: Mutex::new(PendingQueues::default()),
            next_handle: AtomicI64::new(1),
            next_slot: AtomicI64::new(2),
            next_token: AtomicUsize::new(1),
            last_error: Mutex::new(String::new()),
            registry: registry.try_clone().expect("net reactor registry clone"),
            reactor_idle: AtomicBool::new(false),
            tombstoned_any: AtomicBool::new(false),
        });
        let r: &'static Reactor = Box::leak(Box::new(Reactor {
            id,
            registry,
            waker,
            inner,
            poll: Mutex::new(PollState { poll, events: mio::Events::with_capacity(1024) }),
            reactor_thread: AtomicBool::new(false),
            inline_wake_pending: AtomicBool::new(false),
        }));
        reactors.push(r);
        *cell.borrow_mut() = Some(r);
        r
    })
}

pub(crate) fn bind_owner(owner: u64) {
    let current = current_reactor();
    let prev = BOUND_OWNER.with(|c| {
        let old = c.get();
        if old == owner {
            return u64::MAX;
        }
        c.set(owner);
        old
    });
    if prev == u64::MAX {
        return;
    }
    let mut map = OWNER_REACTORS.lock().unwrap_or_else(|e| e.into_inner());
    if prev != 0
        && map
            .get(&prev)
            .is_some_and(|r| std::ptr::eq(*r, current))
    {
        map.remove(&prev);
    }
    map.insert(owner, current);
}

fn notify_inline_poke_for(r: &Reactor) {
    if IN_REACTOR_POLL.with(|c| c.get()) == r.id {
        return;
    }
    if r.inner.reactor_idle.load(Ordering::SeqCst) {
        let _ = r.waker.wake();
    } else {
        r.inline_wake_pending.store(true, Ordering::SeqCst);
    }
}

pub(crate) fn notify_owner_poke(owner: u64) {
    if owner != 0 && BOUND_OWNER.with(|c| c.get()) == owner {
        return;
    }
    let r = OWNER_REACTORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&owner)
        .copied();
    if let Some(r) = r {
        notify_inline_poke_for(r);
    }
}

pub(crate) fn notify_all_inline_pokes() {
    let reactors: Vec<&'static Reactor> = REACTORS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for r in reactors {
        notify_inline_poke_for(r);
    }
}

pub(crate) fn reactor_thread_active() -> bool {
    current_reactor().reactor_thread.load(Ordering::SeqCst)
}

fn ensure_reactor_thread(r: &'static Reactor) {
    if r.reactor_thread.swap(true, Ordering::SeqCst) {
        return;
    }
    let inner = r.inner.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("rnx-reactor-{}", r.id))
        .spawn(move || {
            let mut state = match r.poll.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            loop {
                poll_step(&mut state, r, &inner, None);
            }
        });
    if spawned.is_err() {
        r.reactor_thread.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn poll_inline(max_wait: Option<Duration>) -> bool {
    let r = current_reactor();
    if r.reactor_thread.load(Ordering::SeqCst) {
        return false;
    }
    let mut state = match r.poll.try_lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if r.reactor_thread.load(Ordering::SeqCst) {
        return false;
    }
    poll_step(&mut state, r, &r.inner, max_wait);
    true
}

fn try_request(inner: &Inner, req: &mut Request) -> Option<i64> {
    let (done, cancelled, result) = req.slot.snapshot();
    if done {
        if cancelled {
            let task = req.slot.task.load(Ordering::SeqCst);
            if task > 0 {
                if let Ok(mut conn) = inner.conn.lock() {
                    conn.tombstoned_tasks.remove(&task);
                }
            }
        }
        return Some(result);
    }
    let task = req.slot.task.load(Ordering::SeqCst);
    let tombstoned = if task > 0 && inner.tombstoned_any.load(Ordering::Acquire) {
        match inner.conn.lock() {
            Ok(conn) => conn.tombstoned_tasks.contains(&task),
            Err(_) => return None,
        }
    } else {
        false
    };
    let entry_arc = table_entry(inner, req.handle);
    if cancelled || tombstoned {
        req.slot.cancel();
        if task > 0 {
            if let Ok(mut conn) = inner.conn.lock() {
                conn.tombstoned_tasks.remove(&task);
            }
        }
        return Some(-4);
    }
    let entry_arc = entry_arc?;
    let mut entry = match entry_arc.lock() {
        Ok(g) => g,
        Err(_) => return Some(-1),
    };
    if entry.closed {
        return Some(-1);
    }
    match req.op {
        Op::Accept => Some(-1),
        Op::TlsHandshake | Op::TlsRead | Op::TlsWrite | Op::Dns => Some(-1),
        Op::Connect => {
            let outcome = {
                let mut stream = lock_stream(&entry);
                match stream.take_error() {
                    Ok(Some(e)) => {
                        let code = e.raw_os_error().map(|c| c as i64).unwrap_or(-2);
                        Err((code, format!("connect failed: {e}")))
                    }
                    Ok(None) => match stream.peer_addr() {
                        Ok(_) => Ok(Some(0)),
                        Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(None),
                        Err(e) => Err((-1, format!("peer check failed: {e}"))),
                    },
                    Err(e) => Err((-2, format!("take_error failed: {e}"))),
                }
            };
            match outcome {
                Ok(Some(code)) => {
                    set_write_watch(inner, &mut entry, false);
                    Some(code)
                }
                Ok(None) => None,
                Err((code, msg)) => {
                    entry.error = msg;
                    Some(code)
                }
            }
        }
        Op::Read => {
            if req.recv_buf != 0 {
                let buf = req.recv_buf as usize as *mut u8;
                let total = bytes_len_impl(buf);
                if req.buf_off < 0
                    || req.buf_len < 0
                    || req.buf_off > total
                    || req.buf_len > total - req.buf_off
                {
                    entry.error = "recv failed: byte buffer out of bounds".to_string();
                    return Some(-1);
                }
                let cap = (req.buf_len as usize).min(MAX_CHUNK);
                if cap == 0 {
                    return Some(0);
                }
                let off = req.buf_off as usize;
                let dst = &mut bytes_state(buf).data[off..off + cap];
                let result = {
                    let mut stream = lock_stream(&entry);
                    stream.read(dst)
                };
                return match result {
                    Ok(n) => Some(n as i64),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => None,
                    Err(e) => {
                        entry.error = format!("recv failed: {e}");
                        Some(-1)
                    }
                };
            }
            let cap = (req.max.max(0) as usize).min(MAX_CHUNK).max(1);
            let mut buf = std::mem::take(&mut entry.read_buf);
            buf.resize(cap, 0);
            let mut stream = lock_stream(&entry);
            match stream.read(&mut buf) {
                Ok(n) => {
                    drop(stream);
                    buf.truncate(n);
                    entry.read_buf = buf;
                    Some(n as i64)
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    drop(stream);
                    entry.read_buf = buf;
                    None
                }
                Err(e) => {
                    drop(stream);
                    entry.read_buf = buf;
                    entry.error = format!("recv failed: {e}");
                    Some(-1)
                }
            }
        }
        Op::Write => {
            loop {
                if req.payload.is_empty() {
                    return Some(req.max);
                }
                let pending = entry.write_buf.len() - entry.write_pos;
                let space = WRITE_BUF_CAP.saturating_sub(pending);
                if space > 0 {
                    let take = space.min(req.payload.len());
                    entry.write_buf.extend_from_slice(&req.payload[..take]);
                    req.payload.drain(..take);
                    req.max += take as i64;
                    if req.payload.is_empty() {
                        return Some(req.max);
                    }
                }
                match flush_entry_write(&mut entry) {
                    FlushOutcome::Done => {
                        set_write_watch(inner, &mut entry, false);
                        continue;
                    }
                    FlushOutcome::Blocked => {
                        set_write_watch(inner, &mut entry, true);
                        return None;
                    }
                    FlushOutcome::Error => {
                        set_write_watch(inner, &mut entry, false);
                        return Some(-1);
                    }
                }
            }
        }
    }
}

fn try_accept(
    owner: &std::sync::Arc<Inner>,
    handle: i64,
    target: &'static Reactor,
) -> Option<i64> {
    let mut stream = {
        let mut conn = match owner.conn.lock() {
            Ok(g) => g,
            Err(_) => return Some(-1),
        };
        let listeners = &mut conn.listeners;
        let Some(entry) = listeners.get_mut(&handle) else { return Some(-1) };
        if entry.closed {
            return Some(-1);
        }
        match entry.listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return None,
            Err(e) => {
                set_last_error(owner, format!("accept failed: {e}"));
                return Some(-1);
            }
        }
    };
    let stream_handle = alloc_handle(target);
    let token = target.inner.alloc_token();
    let stream = Arc::new(Mutex::new(stream));
    match target.inner.conn.lock() {
        Ok(mut conn) => {
            conn.table.insert(stream_handle, Arc::new(Mutex::new(SocketEntry {
                stream: stream.clone(),
                token,
                read_buf: Vec::new(),
                write_buf: Vec::new(),
                write_pos: 0,
                error: String::new(),
                closed: false,
                write_watch: false,
            })));
            conn.token_map.insert(token, stream_handle);
        }
        Err(_) => {
            target.inner.recycle_token(token);
            return Some(-1);
        }
    }
    let registered = {
        let mut s = stream.lock().unwrap_or_else(|e| e.into_inner());
        target
            .registry
            .register(&mut *s, token, mio::Interest::READABLE)
            .is_ok()
    };
    if !registered {
        if let Ok(mut conn) = target.inner.conn.lock() {
            conn.table.remove(&stream_handle);
            conn.token_map.clear(token);
        }
        target.inner.recycle_token(token);
        set_last_error(owner, "reactor register failed".to_string());
        return Some(-1);
    }
    Some(stream_handle)
}

fn drain_queue(inner: &std::sync::Arc<Inner>) {
    let pending: Vec<Request> = inner.take_all_queue();
    if !pending.is_empty() {
        process_pending(inner, pending);
    }
}

fn keep_after_retry(inner: &Inner, handle: i64) -> bool {
    if let Some(entry) = table_entry(inner, handle) {
        return match entry.lock() {
            Ok(entry) => !entry.closed,
            Err(_) => false,
        };
    }
    if let Ok(conn) = inner.conn.lock() {
        if let Some(pending) = conn.pending_dns.get(&handle) {
            return pending.is_none();
        }
    }
    false
}

fn process_pending(inner: &std::sync::Arc<Inner>, pending: Vec<Request>) {
    if pending.len() == 1
        && matches!(
            pending[0].op,
            Op::Read | Op::Write | Op::Connect
        )
    {
        let mut req = pending.into_iter().next().expect("single pending request");
        if req.slot.is_done() {
            return;
        }
        let handle = req.handle;
        match try_request(inner, &mut req) {
            Some(result) => {
                if let Some(entry_arc) = table_entry(inner, handle) {
                    if let Ok(mut entry) = entry_arc.lock() {
                        let blocked = matches!(flush_entry_write(&mut entry), FlushOutcome::Blocked);
                        set_write_watch(inner, &mut entry, blocked);
                    }
                }
                req.slot.complete(result);
            }
            None => {
                if keep_after_retry(inner, handle) {
                    if let Some(keep) = inner.try_requeue(vec![req]) {
                        for req in keep {
                            req.slot.complete(-1);
                        }
                    }
                } else {
                    req.slot.complete(-1);
                }
            }
        }
        return;
    }
    let mut accept_count = 0usize;
    let mut stream_count = 0usize;
    #[cfg(not(target_arch = "wasm32"))]
    let mut tls_count = 0usize;
    for req in &pending {
        match req.op {
            Op::Accept => accept_count += 1,
            #[cfg(not(target_arch = "wasm32"))]
            Op::TlsHandshake | Op::TlsRead | Op::TlsWrite => tls_count += 1,
            _ => stream_count += 1,
        }
    }
    let mut accepts = Vec::with_capacity(accept_count);
    let mut streams = Vec::with_capacity(stream_count);
    #[cfg(not(target_arch = "wasm32"))]
    let mut tls_reqs = Vec::with_capacity(tls_count);
    for req in pending {
        match req.op {
            Op::Accept => accepts.push(req),
            #[cfg(not(target_arch = "wasm32"))]
            Op::TlsHandshake | Op::TlsRead | Op::TlsWrite => tls_reqs.push(req),
            _ => streams.push(req),
        }
    }
    let mut keep = Vec::new();
    for req in accepts {
        if req.slot.is_done() {
            continue;
        }
        let target = req.target.unwrap_or_else(current_reactor);
        match try_accept(inner, req.handle, target) {
            Some(result) => req.slot.complete(result),
            None => inner.park_accept(req),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    for req in tls_reqs {
        tls::retry_tls(inner, req, &mut keep);
    }
    #[cfg(not(target_arch = "wasm32"))]
    inner.flush_dirty_tls_sessions();
    if streams.is_empty() {
        if !keep.is_empty() {
            if let Some(keep) = inner.try_requeue(keep) {
                for req in keep {
                    req.slot.complete(-1);
                }
            }
        }
        return;
    }
    let mut touched_buf = [0i64; 16];
    let mut touched_len = 0usize;
    let mut touched_extra: Vec<i64> = Vec::new();
    let mut completions: Vec<(std::sync::Arc<OpSlot>, i64)> = Vec::new();
    for mut req in streams {
        if touched_extra.is_empty() && touched_len < touched_buf.len() {
            touched_buf[touched_len] = req.handle;
            touched_len += 1;
        } else {
            if touched_extra.is_empty() {
                touched_extra.extend_from_slice(&touched_buf[..touched_len]);
            }
            touched_extra.push(req.handle);
        }
        match try_request(inner, &mut req) {
            Some(result) => {
                completions.push((req.slot, result))
            }
            None => {
                if keep_after_retry(inner, req.handle) {
                    keep.push(req);
                } else {
                    completions.push((req.slot, -1));
                }
            }
        }
    }
    let touched_len_final = if touched_extra.is_empty() {
        touched_buf[..touched_len].sort_unstable();
        touched_len
    } else {
        touched_extra.sort_unstable();
        touched_extra.dedup();
        0
    };
    let touched_ref: &[i64] = if touched_len_final == 0 {
        &touched_extra
    } else {
        &touched_buf[..touched_len_final]
    };
    let mut prev: Option<i64> = None;
    for handle in touched_ref.iter().copied() {
        if prev == Some(handle) {
            continue;
        }
        prev = Some(handle);
        if let Some(entry_arc) = table_entry(inner, handle) {
            if let Ok(mut entry) = entry_arc.lock() {
                let blocked = matches!(flush_entry_write(&mut entry), FlushOutcome::Blocked);
                set_write_watch(inner, &mut entry, blocked);
            }
        }
    }
    for (slot, result) in completions {
        slot.complete(result);
    }
    if !keep.is_empty() {
        if let Some(keep) = inner.try_requeue(keep) {
            for req in keep {
                req.slot.complete(-1);
            }
        }
    }
}

fn retry_handle(inner: &std::sync::Arc<Inner>, handle: i64) {
    let pending = inner.take_handle_all(handle);
    if !pending.is_empty() {
        process_pending(inner, pending);
    }
}

pub(crate) fn wake_if_idle(r: &Reactor) {
    if r.inner.reactor_idle.load(Ordering::SeqCst) {
        let _ = r.waker.wake();
    }
}

fn poll_step(
    state: &mut PollState,
    r: &'static Reactor,
    inner: &std::sync::Arc<Inner>,
    max_wait: Option<Duration>,
) {
    IN_REACTOR_POLL.with(|c| c.set(r.id));
    let _poll_guard = ReactorPollGuard { id: r.id };
    let mut timeout = match inner.conn.lock() {
        Ok(mut conn) => {
            let reactor_wait = poll_timeout(&mut conn);
            let chosen = match (reactor_wait, max_wait) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            let timeout = chosen.unwrap_or_else(|| Duration::from_millis(100)).min(Duration::from_millis(100));
            conn.poll_at = Some(Instant::now() + timeout);
            inner.reactor_idle.store(true, Ordering::SeqCst);
            Some(timeout)
        }
        Err(_) => None,
    };
    if inner.queue_nonempty() {
        timeout = Some(Duration::ZERO);
    }
    if r.inline_wake_pending.swap(false, Ordering::SeqCst) {
        timeout = Some(Duration::ZERO);
    }
    if state.poll.poll(&mut state.events, timeout).is_err() {
        inner.reactor_idle.store(false, Ordering::SeqCst);
        return;
    }
    inner.reactor_idle.store(false, Ordering::SeqCst);
    drain_queue(inner);
    for ev in state.events.iter() {
        if ev.token() == WAKE_TOKEN {
            continue;
        }
        let ready = ev.is_readable()
            || ev.is_writable()
            || ev.is_read_closed()
            || ev.is_write_closed()
            || ev.is_error();
        if !ready {
            continue;
        }
        let handle = inner.token_handle(ev.token());
        if let Some(h) = handle {
            retry_handle(inner, h);
        }
    }
    expire_due(inner);
}

fn set_last_error(inner: &std::sync::Arc<Inner>, msg: String) {
    if let Ok(mut g) = inner.last_error.lock() {
        *g = msg;
    }
}

fn signal_task(task: i64, result: i64) {
    super::scheduler::signal_int(task, result, 0);
}

pub(crate) fn submit_op_bound(r: &'static Reactor, req: Request, task: i64) -> i64 {
    let mut need_wake = false;
    let direct_tried = match req.op {
        Op::Read => req.recv_buf != 0,
        Op::Write | Op::Accept | Op::Connect => true,
        _ => false,
    };
    if let Some(deadline) = req.deadline {
        need_wake = register_deadline(&r.inner, deadline, req.handle, req.op, req.slot.clone());
    }
    req.slot.bind_task(task);
    if !r.inner.enqueue(req) {
        return -1;
    }
    if need_wake || !direct_tried || r.reactor_thread.load(Ordering::SeqCst) {
        wake_if_idle(r);
    }
    0
}

pub(crate) fn resolve_host(host: &str) -> Result<std::net::IpAddr, String> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(ip);
    }
    let mut addrs = match (host, 0).to_socket_addrs() {
        Ok(a) => a,
        Err(e) => return Err(format!("cannot resolve `{host}`: {e}")),
    };
    let mut first: Option<std::net::IpAddr> = None;
    for a in addrs.by_ref() {
        let ip = a.ip();
        if first.is_none() {
            first = Some(ip);
        }
        if ip.is_ipv4() {
            return Ok(ip);
        }
    }
    first.ok_or_else(|| format!("cannot resolve `{host}`"))
}

fn port_u16(port: i64) -> Result<u16, String> {
    u16::try_from(port).map_err(|_| format!("invalid port `{port}`"))
}

fn connect_to_addr(r: &'static Reactor, addr: std::net::SocketAddr) -> i64 {
    let mut stream = match mio::net::TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(&r.inner, format!("connect `{addr}` failed: {e}"));
            return -1;
        }
    };
    let handle = alloc_handle(r);
    let token = r.inner.alloc_token();
    if let Err(e) = r.registry.register(
        &mut stream,
        token,
        mio::Interest::READABLE | mio::Interest::WRITABLE,
    ) {
        r.inner.recycle_token(token);
        set_last_error(&r.inner, format!("reactor register failed: {e}"));
        return -1;
    }
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.table.insert(handle, Arc::new(Mutex::new(SocketEntry {
            stream: Arc::new(Mutex::new(stream)),
            token,
            read_buf: Vec::new(),
            write_buf: Vec::new(),
            write_pos: 0,
            error: String::new(),
            closed: false,
            write_watch: true,
        })));
        conn.token_map.insert(token, handle);
    }
    handle
}

struct DnsQueue {
    jobs: Mutex<std::collections::VecDeque<Box<dyn FnOnce() + Send>>>,
    cv: Condvar,
}

static DNS_QUEUE: Mutex<Option<std::sync::Arc<DnsQueue>>> = Mutex::new(None);

fn dns_queue() -> std::io::Result<std::sync::Arc<DnsQueue>> {
    let mut slot = match DNS_QUEUE.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(queue) = slot.as_ref() {
        return Ok(queue.clone());
    }
    let queue = std::sync::Arc::new(DnsQueue {
        jobs: Mutex::new(std::collections::VecDeque::new()),
        cv: Condvar::new(),
    });
    let worker = queue.clone();
    std::thread::Builder::new()
        .name("rnx-dns".to_string())
        .spawn(move || {
            super::guard::guard_thread_init();
            loop {
                let job = {
                    let mut jobs = match worker.jobs.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    while jobs.is_empty() {
                        jobs = match worker.cv.wait(jobs) {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                    }
                    jobs.pop_front()
                };
                if let Some(job) = job {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            }
        })?;
    *slot = Some(queue.clone());
    Ok(queue)
}

fn dns_submit(job: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    let queue = dns_queue()?;
    {
        let mut jobs = match queue.jobs.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        jobs.push_back(job);
    }
    queue.cv.notify_one();
    Ok(())
}

pub fn net_connect_start(host: &str, port: i64) -> i64 {
    let r = current_reactor();
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let addr = match port_u16(port) {
            Ok(p) => std::net::SocketAddr::new(ip, p),
            Err(msg) => {
                set_last_error(&r.inner, msg);
                return -1;
            }
        };
        return connect_to_addr(r, addr);
    }
    let handle = alloc_handle(r);
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.pending_dns.insert(handle, None);
    }
    let owner = r;
    let inner = r.inner.clone();
    let owned = host.to_string();
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let fail = |msg: String| {
            if let Ok(mut conn) = inner.conn.lock() {
                if let Some(slot) = conn.pending_dns.get_mut(&handle) {
                    *slot = Some(msg);
                }
            }
            let _ = owner.waker.wake();
        };
        let ip = match resolve_host(&owned) {
            Ok(ip) => ip,
            Err(msg) => {
                fail(msg);
                return;
            }
        };
        let addr = match port_u16(port) {
            Ok(p) => std::net::SocketAddr::new(ip, p),
            Err(msg) => {
                fail(msg);
                return;
            }
        };
        let stream = match mio::net::TcpStream::connect(addr) {
            Ok(s) => s,
            Err(e) => {
                fail(format!("connect `{addr}` failed: {e}"));
                return;
            }
        };
        let token = inner.alloc_token();
        let stream = Arc::new(Mutex::new(stream));
        let mut conn = match inner.conn.lock() {
            Ok(g) => g,
            Err(_) => {
                inner.recycle_token(token);
                fail(format!("connect `{addr}` failed: reactor lock poisoned"));
                return;
            }
        };
        conn.table.insert(handle, Arc::new(Mutex::new(SocketEntry {
            stream: stream.clone(),
            token,
            read_buf: Vec::new(),
            write_buf: Vec::new(),
            write_pos: 0,
            error: String::new(),
            closed: false,
            write_watch: true,
        })));
        conn.token_map.insert(token, handle);
        let registered = {
            let mut stream = stream.lock().unwrap_or_else(|e| e.into_inner());
            inner.registry.register(
                &mut *stream,
                token,
                mio::Interest::READABLE | mio::Interest::WRITABLE,
            )
        };
        if let Err(e) = registered {
            conn.table.remove(&handle);
            conn.token_map.clear(token);
            conn.pending_dns.insert(handle, Some(format!("reactor register failed: {e}")));
            drop(conn);
            let _ = owner.waker.wake();
            return;
        }
        conn.pending_dns.remove(&handle);
        drop(conn);
        let _ = owner.waker.wake();
    });
    match dns_submit(job) {
        Ok(()) => handle,
        Err(e) => {
            if let Ok(mut conn) = r.inner.conn.lock() {
                if let Some(slot) = conn.pending_dns.get_mut(&handle) {
                    *slot = Some(format!("DNS worker spawn failed: {e}"));
                }
            }
            handle
        }
    }
}

pub fn net_take_error(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let Some(entry_arc) = table_entry(&r.inner, handle) else { return -1 };
    let mut entry = match entry_arc.lock() {
        Ok(g) => g,
        Err(_) => return -1,
    };
    if entry.closed {
        return -1;
    }
    let outcome = {
        let mut stream = lock_stream(&entry);
        match stream.take_error() {
            Ok(None) => Ok(0),
            Ok(Some(e)) => Err((
                e.raw_os_error().map(|c| c as i64).unwrap_or(-2),
                format!("connect failed: {e}"),
            )),
            Err(e) => Err((-2, format!("take_error failed: {e}"))),
        }
    };
    match outcome {
        Ok(code) => code,
        Err((code, msg)) => {
            entry.error = msg;
            code
        }
    }
}

fn submit(r: &'static Reactor, req: Request) -> i64 {
    submit_op(r, req)
}

pub(crate) fn submit_op(r: &'static Reactor, req: Request) -> i64 {
    ensure_reactor_thread(r);
    let slot = req.slot.clone();
    let (op, handle) = (req.op, req.handle);
    if let Some(deadline) = req.deadline {
        let _ = register_deadline(&r.inner, deadline, handle, op, slot.clone());
    }
    if !r.inner.enqueue(req) {
        return -1;
    }
    wake_if_idle(r);
    slot.park_timeout(op, handle, PARK_TIMEOUT)
}

pub fn net_connect_wait(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let slot = std::sync::Arc::new(OpSlot::new());
    submit_op(r, Request { handle, op: Op::Connect, max: 0, payload: Vec::new(), slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None })
}

pub fn net_recv_or_wait(handle: i64, max: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let slot = std::sync::Arc::new(OpSlot::new());
    submit_op(r, Request { handle, op: Op::Read, max, payload: Vec::new(), slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None })
}

pub fn net_send_or_wait(handle: i64, byte: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let slot = std::sync::Arc::new(OpSlot::new());
    submit_op(r, Request { handle, op: Op::Write, max: 0, payload: vec![byte as u8], slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None })
}

pub fn net_send_buf(handle: i64, data: Vec<u8>) -> i64 {
    let r = reactor_for_ref(handle);
    let slot = std::sync::Arc::new(OpSlot::new());
    submit_op(r, Request { handle, op: Op::Write, max: 0, payload: data, slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None })
}

pub fn net_recv_take(handle: i64, n: i64) -> Vec<u8> {
    let r = reactor_for_ref(handle);
    let Some(entry_arc) = table_entry(&r.inner, handle) else { return Vec::new() };
    let entry = match entry_arc.lock() {
        Ok(g) => g,
        Err(_) => return Vec::new(),
    };
    if entry.closed {
        return Vec::new();
    }
    let take = (n.max(0) as usize).min(entry.read_buf.len());
    entry.read_buf[..take].to_vec()
}

pub(crate) fn net_recv_array_impl(handle: i64, n: i64) -> *mut u8 {
    let bytes = net_recv_take(handle, n);
    let out = unsafe { rnx_array_new(bytes.len(), 8) };
    if out.is_null() {
        return out;
    }
    let data = arr_data(out);
    if !data.is_null() {
        for (i, b) in bytes.iter().enumerate() {
            unsafe { (data.add(i * 8) as *mut i64).write_unaligned(*b as i64) };
        }
    }
    arr_write(out, bytes.len(), bytes.len(), data);
    out
}

pub fn net_recv_get(handle: i64, idx: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let Some(entry_arc) = table_entry(&r.inner, handle) else { return -1 };
    let entry = match entry_arc.lock() {
        Ok(g) => g,
        Err(_) => return -1,
    };
    if entry.closed {
        return -1;
    }
    entry.read_buf.get(idx as usize).copied().map(|b| b as i64).unwrap_or(-1)
}

pub fn net_error_text(handle: i64) -> String {
    let r = if handle < 0 { current_reactor() } else { reactor_for_ref(handle) };
    if handle < 0 {
        return r.inner.take_last_error();
    }
    if let Some(entry_arc) = table_entry(&r.inner, handle) {
        if let Ok(mut entry) = entry_arc.lock() {
            let text = std::mem::take(&mut entry.error);
            if !text.is_empty() {
                return text;
            }
        }
    }
    if let Ok(mut conn) = r.inner.conn.lock() {
        if let Some(Some(msg)) = conn.pending_dns.get_mut(&handle) {
            return std::mem::take(msg);
        }
    }
    String::new()
}

pub fn net_close(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let entry_arc = match r.inner.conn.lock() {
        Ok(mut conn) => conn.table.remove(&handle),
        Err(_) => return -1,
    };
    let Some(entry_arc) = entry_arc else {
        if let Ok(mut conn) = r.inner.conn.lock() {
            conn.pending_dns.remove(&handle);
        }
        return -1;
    };
    let token = {
        let mut entry = match entry_arc.lock() {
            Ok(g) => g,
            Err(_) => return -1,
        };
        if entry.closed {
            return -1;
        }
        let token = entry.token;
        let _ = flush_entry_write(&mut entry);
        {
            let mut stream = lock_stream(&entry);
            let _ = r.registry.deregister(&mut *stream);
        }
        entry.closed = true;
        token
    };
    for req in r.inner.take_handle_all(handle) {
        req.slot.complete(-1);
    }
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.token_map.clear(token);
    }
    0
}

pub fn dns_lookup_start(host: &str) -> i64 {
    let r = current_reactor();
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let slot_id = alloc_slot(r);
        let slot = std::sync::Arc::new(OpSlot::new());
        slot.complete(0);
        if let Ok(mut conn) = r.inner.conn.lock() {
            conn.dns.insert(slot_id, DnsEntry { slot, ip: Some(ip.to_string()), err: None });
        }
        return slot_id;
    }
    let slot_id = alloc_slot(r);
    let slot = std::sync::Arc::new(OpSlot::new());
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.dns.insert(slot_id, DnsEntry { slot: slot.clone(), ip: None, err: None });
    }
    let inner = r.inner.clone();
    let owned = host.to_string();
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let result = resolve_host(&owned);
        if let Ok(mut conn) = inner.conn.lock() {
            if let Some(entry) = conn.dns.get_mut(&slot_id) {
                match result {
                    Ok(ip) => {
                        entry.ip = Some(ip.to_string());
                        entry.slot.complete(0);
                    }
                    Err(reason) => {
                        entry.err =
                            Some(format!("DNS resolution failed for host `{owned}`: {reason}"));
                        entry.slot.complete(-1);
                    }
                }
            }
        }
    });
    match dns_submit(job) {
        Ok(()) => slot_id,
        Err(e) => {
            if let Ok(mut conn) = r.inner.conn.lock() {
                if let Some(entry) = conn.dns.get_mut(&slot_id) {
                    entry.err = Some(format!("DNS worker spawn failed: {e}"));
                    entry.slot.complete(-1);
                }
            }
            slot_id
        }
    }
}

pub fn dns_lookup_wait(slot_id: i64) -> i64 {
    let r = reactor_for_ref(slot_id);
    ensure_reactor_thread(r);
    let slot = match r.inner.conn.lock() {
        Ok(g) => g.dns.get(&slot_id).map(|e| e.slot.clone()),
        Err(_) => None,
    };
    match slot {
        Some(s) => s.park_timeout(Op::Dns, slot_id, PARK_TIMEOUT),
        None => -1,
    }
}

pub fn dns_lookup_get(slot_id: i64) -> String {
    let r = reactor_for_ref(slot_id);
    match r.inner.conn.lock() {
        Ok(mut g) => g.dns.remove(&slot_id).and_then(|e| e.ip).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

pub fn dns_lookup_error(slot_id: i64) -> String {
    let r = reactor_for_ref(slot_id);
    match r.inner.conn.lock() {
        Ok(mut g) => g.dns
            .remove(&slot_id)
            .and_then(|e| e.err)
            .unwrap_or_else(|| "DNS resolution failed".to_string()),
        Err(_) => "DNS resolution failed".to_string(),
    }
}


#[cfg(unix)]
fn bind_reuseport(addr: std::net::SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use std::os::unix::io::FromRawFd;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SO_REUSEPORT_VALUE: libc::c_int = 15;
    #[cfg(target_os = "macos")]
    const SO_REUSEPORT_VALUE: libc::c_int = 0x0200;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos"
    )))]
    const SO_REUSEPORT_VALUE: libc::c_int = 15;
    unsafe {
        let domain = if addr.is_ipv6() { libc::AF_INET6 } else { libc::AF_INET };
        let fd = libc::socket(domain, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let one: libc::c_int = 1;
        for opt in [libc::SO_REUSEADDR, SO_REUSEPORT_VALUE] {
            if libc::setsockopt(fd, libc::SOL_SOCKET, opt, &one as *const libc::c_int as *const libc::c_void, std::mem::size_of::<libc::c_int>() as libc::socklen_t) < 0 {
                let err = std::io::Error::last_os_error();
                libc::close(fd);
                return Err(err);
            }
        }
        let (storage, len) = match addr {
            std::net::SocketAddr::V4(v4) => {
                let mut sin: libc::sockaddr_in = std::mem::zeroed();
                sin.sin_family = libc::AF_INET as libc::sa_family_t;
                sin.sin_port = v4.port().to_be();
                sin.sin_addr = libc::in_addr { s_addr: u32::from_ne_bytes(v4.ip().octets()) };
                #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd", target_os = "dragonfly"))]
                {
                    sin.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
                }
                let mut storage: libc::sockaddr_storage = std::mem::zeroed();
                std::ptr::copy_nonoverlapping(&sin as *const libc::sockaddr_in as *const u8, &mut storage as *mut libc::sockaddr_storage as *mut u8, std::mem::size_of::<libc::sockaddr_in>());
                (storage, std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t)
            }
            std::net::SocketAddr::V6(v6) => {
                let mut sin: libc::sockaddr_in6 = std::mem::zeroed();
                sin.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sin.sin6_port = v6.port().to_be();
                sin.sin6_flowinfo = v6.flowinfo();
                sin.sin6_addr = libc::in6_addr { s6_addr: v6.ip().octets() };
                sin.sin6_scope_id = v6.scope_id();
                #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd", target_os = "dragonfly"))]
                {
                    sin.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
                }
                let mut storage: libc::sockaddr_storage = std::mem::zeroed();
                std::ptr::copy_nonoverlapping(&sin as *const libc::sockaddr_in6 as *const u8, &mut storage as *mut libc::sockaddr_storage as *mut u8, std::mem::size_of::<libc::sockaddr_in6>());
                (storage, std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t)
            }
        };
        if libc::bind(fd, &storage as *const libc::sockaddr_storage as *const libc::sockaddr, len) < 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        if libc::listen(fd, 128) < 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        Ok(std::net::TcpListener::from_raw_fd(fd))
    }
}

#[cfg(not(unix))]
fn bind_reuseport(addr: std::net::SocketAddr) -> std::io::Result<std::net::TcpListener> {
    let _ = addr;
    Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP))
}

pub fn net_listener_bind_reuseport(host: &str, port: i64) -> i64 {
    net_listener_bind_inner(host, port, true)
}

pub fn net_listener_bind(host: &str, port: i64) -> i64 {
    net_listener_bind_inner(host, port, false)
}

fn net_listener_bind_inner(host: &str, port: i64, reuse_port: bool) -> i64 {
    let r = current_reactor();
    let ip = match resolve_host(host) {
        Ok(ip) => ip,
        Err(msg) => {
            set_last_error(&r.inner, msg);
            return -1;
        }
    };
    let addr = match port_u16(port) {
        Ok(p) => std::net::SocketAddr::new(ip, p),
        Err(msg) => {
            set_last_error(&r.inner, msg);
            return -1;
        }
    };
    let bound = if reuse_port {
        bind_reuseport(addr).map(mio::net::TcpListener::from_std)
    } else {
        mio::net::TcpListener::bind(addr)
    };
    let mut listener = match bound {
        Ok(l) => l,
        Err(e) => {
            set_last_error(&r.inner, format!("bind `{addr}` failed: {e}"));
            return -1;
        }
    };
    let handle = alloc_handle(r);
    let token = r.inner.alloc_token();
    if let Err(e) = r.registry.register(&mut listener, token, mio::Interest::READABLE) {
        r.inner.recycle_token(token);
        set_last_error(&r.inner, format!("reactor register failed: {e}"));
        return -1;
    }
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.listeners.insert(handle, ListenerEntry { listener, token, closed: false });
        conn.token_map.insert(token, handle);
    }
    handle
}

pub fn net_listener_port(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let conn = match r.inner.conn.lock() {
        Ok(g) => g,
        Err(_) => return -1,
    };
    match conn.listeners.get(&handle) {
        Some(entry) if !entry.closed => entry
            .listener
            .local_addr()
            .map(|a| a.port() as i64)
            .unwrap_or(-1),
        _ => -1,
    }
}

pub fn net_listener_accept_start(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let target = current_reactor();
    if let Ok(conn) = r.inner.conn.lock() {
        match conn.listeners.get(&handle) {
            Some(entry) if !entry.closed => {}
            _ => return -1,
        }
    } else {
        return -1;
    }
    match try_accept(&r.inner, handle, target) {
        Some(stream_handle) => stream_handle,
        None => {
            // Park: slot ids start at 2 so the parked encoding -slot_id
            // never collides with the -1 fatal sentinel.
            let slot_id = alloc_slot(r);
            let slot = std::sync::Arc::new(OpSlot::new());
            r.inner.park_slot(slot_id, handle, slot.clone());
            if !r.inner.enqueue(Request { handle, op: Op::Accept, max: 0, payload: Vec::new(), slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: Some(target) }) {
                return -1;
            }
            wake_if_idle(r);
            -slot_id
        }
    }
}

pub fn net_listener_accept_wait(slot_id: i64) -> i64 {
    let r = reactor_for_ref(slot_id);
    parked_wait(r, slot_id, Op::Accept)
}

pub fn bind_slot_task(slot_id: i64, task: i64) -> i64 {
    let r = reactor_for_ref(slot_id);
    match r.inner.conn.lock() {
        Ok(conn) => match conn.parked_slots.get(&slot_id.abs()) {
            Some((_, slot)) => {
                slot.bind_task(task);
                0
            }
            None => -1,
        },
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_connect(handle: i64, task: i64) -> i64 {
    submit_op_bound(
        reactor_for_ref(handle),
        Request { handle, op: Op::Connect, max: 0, payload: Vec::new(), slot: std::sync::Arc::new(OpSlot::new()), recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None },
        task,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv(handle: i64, max: i64, task: i64) -> i64 {
    submit_op_bound(
        reactor_for_ref(handle),
        Request { handle, op: Op::Read, max, payload: Vec::new(), slot: std::sync::Arc::new(OpSlot::new()), recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None },
        task,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send(handle: i64, byte: i64, task: i64) -> i64 {
    submit_op_bound(
        reactor_for_ref(handle),
        Request { handle, op: Op::Write, max: 0, payload: vec![byte as u8], slot: std::sync::Arc::new(OpSlot::new()), recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: None },
        task,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv_buf(
    handle: i64,
    buf: i64,
    off: i64,
    len: i64,
    task: i64,
    timeout_ms: i64,
) -> i64 {
    let r = reactor_for_ref(handle);
    submit_op_bound(
        r,
        Request {
            handle,
            op: Op::Read,
            max: len,
            payload: Vec::new(),
            slot: std::sync::Arc::new(OpSlot::new()),
            recv_buf: buf,
            buf_off: off,
            buf_len: len,
            deadline: deadline_from_timeout_ms(timeout_ms),
            target: None,
        },
        task,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send_buf(
    handle: i64,
    buf: i64,
    off: i64,
    len: i64,
    task: i64,
    timeout_ms: i64,
) -> i64 {
    let r = reactor_for_ref(handle);
    if buf == 0 {
        set_last_error(&r.inner, "send failed: byte buffer out of bounds".to_string());
        return -1;
    }
    let ptr = buf as usize as *mut u8;
    let total = bytes_len_impl(ptr);
    if off < 0 || len < 0 || off > total || len > total - off {
        set_last_error(&r.inner, "send failed: byte buffer out of bounds".to_string());
        return -1;
    }
    let direct = direct_send_buf_code(r, handle, ptr, off, len);
    if task == 0 {
        return direct;
    }
    if direct != -2 {
        super::scheduler::signal_int(task, direct, 0);
        return 0;
    }
    let payload = bytes_state(ptr).data[off as usize..(off + len) as usize].to_vec();
    submit_op_bound(
        r,
        Request {
            handle,
            op: Op::Write,
            max: 0,
            payload,
            slot: std::sync::Arc::new(OpSlot::new()),
            recv_buf: 0,
            buf_off: 0,
            buf_len: 0,
            deadline: deadline_from_timeout_ms(timeout_ms),
            target: None,
        },
        task,
    )
}

fn direct_send_buf_code(r: &Reactor, handle: i64, ptr: *mut u8, off: i64, len: i64) -> i64 {
    if len <= 0 {
        return 0;
    }
    let cap = (len as usize).min(MAX_CHUNK);
    let Some(entry_arc) = table_entry(&r.inner, handle) else {
        return -1;
    };
    let mut entry = match entry_arc.lock() {
        Ok(g) => g,
        Err(_) => return -1,
    };
    if entry.closed {
        return -1;
    }
    let start = off as usize;
    let data = &bytes_state(ptr).data[start..start + cap];
    let mut stream = lock_stream(&entry);
    match stream.write(data) {
        Ok(n) if n > 0 => n as i64,
        Ok(_) => -2,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => -2,
        Err(e) => {
            drop(stream);
            entry.error = format!("send failed: {e}");
            -1
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_cancel_task(task: i64) -> i64 {
    if task <= 0 {
        return -1;
    }
    let reactors: Vec<&'static Reactor> = REACTORS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if reactors.is_empty() {
        cancel_task_on(current_reactor(), task);
    } else {
        for r in reactors {
            cancel_task_on(r, task);
        }
    }
    0
}

fn cancel_task_on(r: &'static Reactor, task: i64) {
    let mut matches: Vec<std::sync::Arc<OpSlot>> = Vec::new();
    r.inner.tombstoned_any.store(true, Ordering::SeqCst);
    if let Ok(mut conn) = r.inner.conn.lock() {
        conn.tombstoned_tasks.insert(task);
        for (_, slot) in conn.parked_slots.values() {
            if slot.task.load(Ordering::SeqCst) == task {
                matches.push(slot.clone());
            }
        }
        for entry in conn.dns.values() {
            if entry.slot.task.load(Ordering::SeqCst) == task {
                matches.push(entry.slot.clone());
            }
        }
        let mut stale: Vec<u64> = Vec::new();
        for (seq, op) in conn.deadline_ops.iter() {
            if op.slot.is_done() {
                stale.push(*seq);
            } else if op.slot.task.load(Ordering::SeqCst) == task {
                matches.push(op.slot.clone());
            }
        }
        for seq in stale {
            conn.deadline_ops.remove(&seq);
        }
    }
    for slot in &matches {
        slot.cancel();
    }
    let mut queued_matches: Vec<std::sync::Arc<OpSlot>> = Vec::new();
    if let Ok(queue) = r.inner.queue.lock() {
        for queued in queue.by_handle.values() {
            for req in queued {
                if req.slot.task.load(Ordering::SeqCst) == task {
                    queued_matches.push(req.slot.clone());
                }
            }
        }
    }
    for slot in &queued_matches {
        slot.cancel();
    }
    let _ = r.waker.wake();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_accept(handle: i64, task: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let target = current_reactor();
    match r.inner.conn.lock() {
        Ok(conn) => match conn.listeners.get(&handle) {
            Some(entry) if !entry.closed => {}
            _ => return -1,
        },
        Err(_) => return -1,
    }
    let slot = std::sync::Arc::new(OpSlot::new());
    slot.bind_task(task);
    match try_accept(&r.inner, handle, target) {
        Some(stream_handle) => slot.complete(stream_handle),
        None => {
            if !r.inner.enqueue(Request { handle, op: Op::Accept, max: 0, payload: Vec::new(), slot, recv_buf: 0, buf_off: 0, buf_len: 0, deadline: None, target: Some(target) }) {
                return -1;
            }
        }
    }
    wake_if_idle(r);
    0
}

fn bind_dns_impl(slot_id: i64, task: i64) -> i64 {
    let r = reactor_for_ref(slot_id);
    let slot = match r.inner.conn.lock() {
        Ok(conn) => conn.dns.get(&slot_id).map(|e| e.slot.clone()),
        Err(_) => None,
    };
    match slot {
        Some(s) => {
            s.bind_task(task);
            0
        }
        None => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_dns(slot_id: i64, task: i64) -> i64 {
    bind_dns_impl(slot_id, task)
}

fn enqueue_op_from_code(op: i64) -> Option<Op> {
    match op {
        0 => Some(Op::Connect),
        1 => Some(Op::Read),
        2 => Some(Op::Write),
        _ => None,
    }
}

// The payload bytes are copied here; recv_buf stays borrowed until the op settles.
fn copy_enqueue_payload(payload: *const u8, payload_len: i64) -> Option<Vec<u8>> {
    if payload_len < 0 || (payload_len > 0 && payload.is_null()) {
        return None;
    }
    if payload_len == 0 {
        return Some(Vec::new());
    }
    let len = usize::try_from(payload_len).ok()?;
    Some(unsafe { std::slice::from_raw_parts(payload, len) }.to_vec())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_enqueue_bound(op: i64, handle: i64, max: i64, payload: *const u8, payload_len: i64, recv_buf: i64, buf_off: i64, buf_len: i64, timeout_ms: i64, task: i64) -> i64 {
    let Some(op) = enqueue_op_from_code(op) else {
        return -1;
    };
    let Some(payload) = copy_enqueue_payload(payload, payload_len) else {
        return -1;
    };
    submit_op_bound(
        reactor_for_ref(handle),
        Request {
            handle,
            op,
            max,
            payload,
            slot: std::sync::Arc::new(OpSlot::new()),
            recv_buf,
            buf_off,
            buf_len,
            deadline: deadline_from_timeout_ms(timeout_ms),
            target: None,
        },
        task,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_submit_park(op: i64, handle: i64, max: i64, payload: *const u8, payload_len: i64) -> i64 {
    let Some(op) = enqueue_op_from_code(op) else {
        return -1;
    };
    let Some(payload) = copy_enqueue_payload(payload, payload_len) else {
        return -1;
    };
    submit_op(
        reactor_for_ref(handle),
        Request {
            handle,
            op,
            max,
            payload,
            slot: std::sync::Arc::new(OpSlot::new()),
            recv_buf: 0,
            buf_off: 0,
            buf_len: 0,
            deadline: None,
            target: None,
        },
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_direct_send_buf(handle: i64, buf: i64, off: i64, len: i64) -> i64 {
    let r = reactor_for_ref(handle);
    if buf == 0 || off < 0 || len < 0 {
        set_last_error(&r.inner, "send failed: byte buffer out of bounds".to_string());
        return -1;
    }
    let ptr = buf as usize as *mut u8;
    let total = bytes_len_impl(ptr);
    if off > total || len > total - off {
        set_last_error(&r.inner, "send failed: byte buffer out of bounds".to_string());
        return -1;
    }
    direct_send_buf_code(r, handle, ptr, off, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_existing(kind: i64, id: i64, task: i64) -> i64 {
    match kind {
        // bind_dns_impl, not the exported name: under trampoline
        // weakening the wrapper defines __rnx_reactor_bind_dns, and
        // routing through that name would recurse wrapper to substrate.
        0 => bind_dns_impl(id, task),
        1 => bind_slot_task(id, task),
        _ => -1,
    }
}

// The table getters call the internal impls above, never the exported
// rnx_net_*/rnx_dns_* names: under trampoline weakening those names are
// wrapper definitions in the same program, so routing through them would
// recurse wrapper to substrate. Each getter runs its impl exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_get(handle: i64, idx: i64) -> i64 {
    net_recv_get(handle, idx)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_array(handle: i64, n: i64) -> *mut u8 {
    net_recv_array_impl(handle, n)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_close(handle: i64) -> i64 {
    net_close(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_error_text(handle: i64) -> *mut u8 {
    alloc_str(&net_error_text(handle))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_take_error(handle: i64) -> i64 {
    net_take_error(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_port(handle: i64) -> i64 {
    net_listener_port(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_close(handle: i64) -> i64 {
    net_listener_close(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_get(slot: i64) -> *mut u8 {
    alloc_str(&dns_lookup_get(slot))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_error(slot: i64) -> *mut u8 {
    alloc_str(&dns_lookup_error(slot))
}

// Park-on-existing entries: the slot already exists substrate-side
// (a parked accept slot or a DNS row slot) and only its id crosses
// this boundary, mirroring the exported wait shapes. Each entry
// calls the internal wait impl exactly once, never the exported
// rnx_net_listener_accept_wait / rnx_dns_lookup_wait names: under
// trampoline weakening those names are wrapper definitions in the
// same program, so routing through them would recurse wrapper to
// substrate. The internal impls own the PARK_TIMEOUT re-wait loop;
// callers must not add a retry of their own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_accept(slot: i64) -> i64 {
    net_listener_accept_wait(slot)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_dns(slot: i64) -> i64 {
    dns_lookup_wait(slot)
}

fn set_last_error_forced(inner: &Inner, msg: String) {
    let mut g = inner.last_error.lock().unwrap_or_else(|e| e.into_inner());
    *g = msg;
}

fn lock_conn_forced(inner: &Inner) -> std::sync::MutexGuard<'_, ConnState> {
    inner.conn.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(unix)]
fn socket_inode(fd: libc::c_int) -> Option<(u64, u64)> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } == 0 {
        Some((st.st_ino as u64, st.st_dev as u64))
    } else {
        None
    }
}

#[cfg(unix)]
fn fd_already_adopted(inner: &Inner, inode: (u64, u64)) -> bool {
    use std::os::unix::io::AsRawFd;
    let conn = lock_conn_forced(inner);
    for entry in conn.table.values() {
        let arc = entry.lock().unwrap_or_else(|e| e.into_inner());
        let stream = lock_stream(&arc);
        if socket_inode(stream.as_raw_fd()) == Some(inode) {
            return true;
        }
    }
    for entry in conn.listeners.values() {
        if socket_inode(entry.listener.as_raw_fd()) == Some(inode) {
            return true;
        }
    }
    false
}

#[cfg(unix)]
fn prepare_adopt_fd(r: &'static Reactor, fd: i64) -> Result<libc::c_int, i64> {
    let raw = match libc::c_int::try_from(fd) {
        Ok(v) if v >= 0 => v,
        _ => {
            set_last_error_forced(&r.inner, format!("reactor adopt failed: invalid fd `{fd}`"));
            return Err(-1);
        }
    };
    let dup_fd = unsafe { libc::dup(raw) };
    if dup_fd < 0 {
        set_last_error_forced(
            &r.inner,
            format!("reactor adopt failed: {}", std::io::Error::last_os_error()),
        );
        return Err(-1);
    }
    let mut sock_type: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let type_ok = unsafe {
        libc::getsockopt(
            dup_fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            &mut sock_type as *mut libc::c_int as *mut libc::c_void,
            &mut len,
        )
    } == 0
        && sock_type == libc::SOCK_STREAM;
    if !type_ok {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(dup_fd) };
        set_last_error_forced(
            &r.inner,
            format!("reactor adopt failed: not a stream socket: {err}"),
        );
        return Err(-1);
    }
    let flags = unsafe { libc::fcntl(dup_fd, libc::F_GETFL, 0) };
    if flags < 0 || unsafe { libc::fcntl(dup_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(dup_fd) };
        set_last_error_forced(&r.inner, format!("reactor adopt failed: {err}"));
        return Err(-1);
    }
    if let Some(inode) = socket_inode(dup_fd)
        && fd_already_adopted(&r.inner, inode)
    {
        unsafe { libc::close(dup_fd) };
        set_last_error_forced(
            &r.inner,
            "reactor adopt failed: fd already adopted".to_string(),
        );
        return Err(-1);
    }
    Ok(dup_fd)
}

#[cfg(unix)]
fn adopt_fd_unix(fd: i64, kind: i64) -> i64 {
    use std::os::unix::io::FromRawFd;
    let r = current_reactor();
    let dup_fd = match prepare_adopt_fd(r, fd) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if kind == 2 {
        let mut listener = unsafe { mio::net::TcpListener::from_raw_fd(dup_fd) };
        let handle = alloc_handle(r);
        let token = r.inner.alloc_token();
        if let Err(e) = r
            .registry
            .register(&mut listener, token, mio::Interest::READABLE)
        {
            r.inner.recycle_token(token);
            set_last_error_forced(&r.inner, format!("reactor register failed: {e}"));
            return -1;
        }
        {
            let mut conn = lock_conn_forced(&r.inner);
            conn.listeners.insert(
                handle,
                ListenerEntry {
                    listener,
                    token,
                    closed: false,
                },
            );
            conn.token_map.insert(token, handle);
        }
        unsafe { libc::close(fd as libc::c_int) };
        return handle;
    }
    let stream = unsafe { mio::net::TcpStream::from_raw_fd(dup_fd) };
    let handle = alloc_handle(r);
    let token = r.inner.alloc_token();
    let stream = Arc::new(Mutex::new(stream));
    {
        let mut conn = lock_conn_forced(&r.inner);
        conn.table.insert(
            handle,
            Arc::new(Mutex::new(SocketEntry {
                stream: stream.clone(),
                token,
                read_buf: Vec::new(),
                write_buf: Vec::new(),
                write_pos: 0,
                error: String::new(),
                closed: false,
                write_watch: kind == 1,
            })),
        );
        conn.token_map.insert(token, handle);
    }
    let interest = if kind == 1 {
        mio::Interest::READABLE | mio::Interest::WRITABLE
    } else {
        mio::Interest::READABLE
    };
    let registered = {
        let mut s = stream.lock().unwrap_or_else(|e| e.into_inner());
        r.registry.register(&mut *s, token, interest)
    };
    if let Err(e) = registered {
        {
            let mut conn = lock_conn_forced(&r.inner);
            conn.table.remove(&handle);
            conn.token_map.clear(token);
        }
        set_last_error_forced(&r.inner, format!("reactor register failed: {e}"));
        return -1;
    }
    unsafe { libc::close(fd as libc::c_int) };
    handle
}

pub(crate) fn adopt_fd(fd: i64, kind: i64) -> i64 {
    let r = current_reactor();
    if fd < 0 {
        set_last_error_forced(&r.inner, format!("reactor adopt failed: invalid fd `{fd}`"));
        return -1;
    }
    if !(1..=3).contains(&kind) {
        set_last_error_forced(
            &r.inner,
            format!("reactor adopt failed: invalid kind `{kind}`"),
        );
        return -1;
    }
    #[cfg(unix)]
    {
        adopt_fd_unix(fd, kind)
    }
    #[cfg(not(unix))]
    {
        set_last_error_forced(
            &r.inner,
            "reactor adopt failed: unsupported on this target".to_string(),
        );
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_adopt_fd(fd: i64, kind: i64) -> i64 {
    adopt_fd(fd, kind)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_note_error(msg: *const u8) -> i64 {
    if msg.is_null() {
        return -1;
    }
    let text = native_str(msg);
    set_last_error_forced(&current_reactor().inner, text);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_resolve_ip(host: *const u8) -> *mut u8 {
    let host = native_str(host);
    let r = current_reactor();
    match resolve_host(&host) {
        Ok(ip) => alloc_str(&ip.to_string()),
        Err(msg) => {
            set_last_error_forced(&r.inner, msg);
            std::ptr::null_mut()
        }
    }
}

pub(crate) fn dns_entry_start() -> i64 {
    let r = current_reactor();
    let slot_id = alloc_slot(r);
    let slot = Arc::new(OpSlot::new());
    let mut conn = lock_conn_forced(&r.inner);
    conn.dns.insert(
        slot_id,
        DnsEntry {
            slot,
            ip: None,
            err: None,
        },
    );
    slot_id
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_start() -> i64 {
    dns_entry_start()
}

pub(crate) fn dns_entry_complete(slot_id: i64, ip: Option<String>, err: Option<String>) -> i64 {
    dns_entry_complete_on(reactor_for_ref(slot_id), slot_id, ip, err)
}

pub(crate) fn dns_entry_complete_on(
    r: &'static Reactor,
    slot_id: i64,
    ip: Option<String>,
    err: Option<String>,
) -> i64 {
    let mut conn = lock_conn_forced(&r.inner);
    let Some(entry) = conn.dns.get_mut(&slot_id) else {
        return -1;
    };
    match (ip, err) {
        (Some(ip), None) => {
            entry.ip = Some(ip);
            entry.slot.complete(0);
        }
        (_, Some(err)) => {
            entry.err = Some(err);
            entry.slot.complete(-1);
        }
        (None, None) => {
            entry.err = Some("DNS resolution failed".to_string());
            entry.slot.complete(-1);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_complete(slot: i64, ip: *const u8, err: *const u8) -> i64 {
    let ip = if ip.is_null() {
        None
    } else {
        Some(native_str(ip))
    };
    let err = if err.is_null() {
        None
    } else {
        Some(native_str(err))
    };
    dns_entry_complete(slot, ip, err)
}

pub(crate) fn pending_start() -> i64 {
    let r = current_reactor();
    let handle = alloc_handle(r);
    lock_conn_forced(&r.inner).pending_dns.insert(handle, None);
    handle
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_start() -> i64 {
    pending_start()
}

pub(crate) fn pending_fail(handle: i64, msg: String) -> i64 {
    pending_fail_on(reactor_for_ref(handle), handle, msg)
}

pub(crate) fn pending_fail_on(r: &'static Reactor, handle: i64, msg: String) -> i64 {
    let wrote = {
        let mut conn = lock_conn_forced(&r.inner);
        match conn.pending_dns.get_mut(&handle) {
            Some(slot @ None) => {
                *slot = Some(msg);
                true
            }
            _ => false,
        }
    };
    if !wrote {
        return -1;
    }
    let _ = r.waker.wake();
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_fail(handle: i64, msg: *const u8) -> i64 {
    if msg.is_null() {
        return -1;
    }
    pending_fail(handle, native_str(msg))
}

#[cfg(unix)]
fn pending_succeed_unix(r: &'static Reactor, handle: i64, fd: i64) -> i64 {
    use std::os::unix::io::FromRawFd;
    {
        let conn = lock_conn_forced(&r.inner);
        if !matches!(conn.pending_dns.get(&handle), Some(None))
            || conn.table.contains_key(&handle)
        {
            return -1;
        }
    }
    let dup_fd = match prepare_adopt_fd(r, fd) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let stream = unsafe { mio::net::TcpStream::from_raw_fd(dup_fd) };
    let token = r.inner.alloc_token();
    let stream = Arc::new(Mutex::new(stream));
    let live = {
        let mut conn = lock_conn_forced(&r.inner);
        if !matches!(conn.pending_dns.get(&handle), Some(None)) {
            false
        } else {
            conn.table.insert(
                handle,
                Arc::new(Mutex::new(SocketEntry {
                    stream: stream.clone(),
                    token,
                    read_buf: Vec::new(),
                    write_buf: Vec::new(),
                    write_pos: 0,
                    error: String::new(),
                    closed: false,
                    write_watch: true,
                })),
            );
            conn.token_map.insert(token, handle);
            true
        }
    };
    if !live {
        r.inner.recycle_token(token);
        return -1;
    }
    let registered = {
        let mut s = stream.lock().unwrap_or_else(|e| e.into_inner());
        r.registry
            .register(&mut *s, token, mio::Interest::READABLE | mio::Interest::WRITABLE)
    };
    if let Err(e) = registered {
        {
            let mut conn = lock_conn_forced(&r.inner);
            let removed = conn.table.remove(&handle);
            conn.token_map.clear(token);
            conn.pending_dns
                .insert(handle, Some(format!("reactor register failed: {e}")));
            drop(removed);
        }
        let _ = r.waker.wake();
        return -1;
    }
    lock_conn_forced(&r.inner).pending_dns.remove(&handle);
    unsafe { libc::close(fd as libc::c_int) };
    let _ = r.waker.wake();
    0
}

pub(crate) fn pending_succeed(handle: i64, fd: i64) -> i64 {
    pending_succeed_on(reactor_for_ref(handle), handle, fd)
}

pub(crate) fn pending_succeed_on(r: &'static Reactor, handle: i64, fd: i64) -> i64 {
    #[cfg(unix)]
    {
        pending_succeed_unix(r, handle, fd)
    }
    #[cfg(not(unix))]
    {
        let _ = (handle, fd);
        set_last_error_forced(
            &r.inner,
            "reactor adopt failed: unsupported on this target".to_string(),
        );
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_succeed(handle: i64, fd: i64) -> i64 {
    pending_succeed(handle, fd)
}

pub(crate) fn dns_submit_entry(slot_id: i64, host: String) -> i64 {
    let r = reactor_for_ref(slot_id);
    {
        let conn = lock_conn_forced(&r.inner);
        if !conn.dns.contains_key(&slot_id) {
            return -1;
        }
    }
    let owned = host;
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        match resolve_host(&owned) {
            Ok(ip) => {
                dns_entry_complete_on(r, slot_id, Some(ip.to_string()), None);
            }
            Err(reason) => {
                dns_entry_complete_on(
                    r,
                    slot_id,
                    None,
                    Some(format!("DNS resolution failed for host `{owned}`: {reason}")),
                );
            }
        }
    });
    match dns_submit(job) {
        Ok(()) => 0,
        Err(e) => {
            dns_entry_complete_on(
                r,
                slot_id,
                None,
                Some(format!("DNS worker spawn failed: {e}")),
            );
            -1
        }
    }
}

pub(crate) fn perform_pending_connect(handle: i64, host: String, port: i64) -> i64 {
    let r = reactor_for_ref(handle);
    {
        let conn = lock_conn_forced(&r.inner);
        if !matches!(conn.pending_dns.get(&handle), Some(None)) {
            return -1;
        }
    }
    let owned = host;
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let ip = match resolve_host(&owned) {
            Ok(ip) => ip,
            Err(msg) => {
                pending_fail_on(r, handle, msg);
                return;
            }
        };
        let addr = match port_u16(port) {
            Ok(p) => std::net::SocketAddr::new(ip, p),
            Err(msg) => {
                pending_fail_on(r, handle, msg);
                return;
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::io::IntoRawFd;
            let stream = match mio::net::TcpStream::connect(addr) {
                Ok(s) => s,
                Err(e) => {
                    pending_fail_on(r, handle, format!("connect `{addr}` failed: {e}"));
                    return;
                }
            };
            let fd = stream.into_raw_fd() as i64;
            if pending_succeed_on(r, handle, fd) == 0 {
                return;
            }
            unsafe { libc::close(fd as libc::c_int) };
            let still_pending =
                matches!(lock_conn_forced(&r.inner).pending_dns.get(&handle), Some(None));
            if still_pending {
                let msg = r.inner.take_last_error();
                let msg = if msg.is_empty() {
                    "reactor adopt failed: fd already adopted".to_string()
                } else {
                    msg
                };
                pending_fail_on(r, handle, msg);
            }
        }
        #[cfg(not(unix))]
        {
            pending_fail_on(
                r,
                handle,
                "reactor adopt failed: unsupported on this target".to_string(),
            );
        }
    });
    match dns_submit(job) {
        Ok(()) => 0,
        Err(e) => {
            pending_fail_on(r, handle, format!("DNS worker spawn failed: {e}"));
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_submit(slot: i64, host: *const u8) -> i64 {
    if host.is_null() {
        return -1;
    }
    dns_submit_entry(slot, native_str(host))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_perform_pending_connect(
    handle: i64,
    host: *const u8,
    port: i64,
) -> i64 {
    if host.is_null() {
        return -1;
    }
    perform_pending_connect(handle, native_str(host), port)
}

pub(crate) fn parked_wait(r: &'static Reactor, slot_id: i64, op: Op) -> i64 {
    ensure_reactor_thread(r);
    if slot_id <= 1 {
        return -1;
    }
    let (handle, slot) = match r.inner.conn.lock() {
        Ok(mut conn) => match conn.remove_parked(slot_id) {
            Some(v) => v,
            None => return -1,
        },
        Err(_) => return -1,
    };
    slot.park_timeout(op, handle, PARK_TIMEOUT)
}

pub fn net_listener_close(handle: i64) -> i64 {
    let r = reactor_for_ref(handle);
    let entry = match r.inner.conn.lock() {
        Ok(mut conn) => conn.listeners.remove(&handle),
        Err(_) => return -1,
    };
    let Some(mut entry) = entry else { return -1 };
    let _ = r.registry.deregister(&mut entry.listener);
    entry.closed = true;
    for req in r.inner.take_handle_all(handle) {
        req.slot.complete(-1);
    }
    let slots = match r.inner.conn.lock() {
        Ok(mut conn) => {
            let slots = conn.take_parked_for_handle(handle);
            conn.token_map.clear(entry.token);
            slots
        }
        Err(_) => Vec::new(),
    };
    for slot in slots {
        slot.complete(-1);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn loopback_pair() -> (std::net::TcpStream, i64) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = net_connect_start("127.0.0.1", port as i64);
        assert!(handle > 0);
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(false).unwrap();
        (server, handle)
    }

    #[test]
    fn token_index_lookup_clear_and_rewrite() {
        let mut index = TokenIndex::default();
        index.insert(mio::Token(1), 10);
        index.insert(mio::Token(3), 30);
        assert_eq!(index.get(mio::Token(0)), None);
        assert_eq!(index.get(mio::Token(1)), Some(10));
        assert_eq!(index.get(mio::Token(2)), None);
        assert_eq!(index.get(mio::Token(3)), Some(30));
        assert_eq!(index.tokens_for_handle(10), vec![mio::Token(1)]);
        assert_eq!(index.tokens_for_handle(30), vec![mio::Token(3)]);
        assert!(index.tokens_for_handle(999).is_empty());
        index.rewrite_handle(999, 11);
        assert_eq!(index.get(mio::Token(1)), Some(10));
        index.rewrite_handle(10, 10);
        assert_eq!(index.tokens_for_handle(10), vec![mio::Token(1)]);
        index.rewrite_handle(10, 11);
        assert_eq!(index.get(mio::Token(1)), Some(11));
        assert!(index.tokens_for_handle(10).is_empty());
        assert_eq!(index.tokens_for_handle(11), vec![mio::Token(1)]);
        assert_eq!(index.tokens_for_handle(30), vec![mio::Token(3)]);
        index.retain(|_, h| *h != 30);
        assert_eq!(index.get(mio::Token(3)), None);
        assert!(index.tokens_for_handle(30).is_empty());
        assert_eq!(index.tokens_for_handle(11), vec![mio::Token(1)]);
        index.clear(mio::Token(1));
        assert_eq!(index.get(mio::Token(1)), None);
        assert!(index.tokens_for_handle(11).is_empty());
        index.insert(mio::Token(1), 12);
        assert_eq!(index.get(mio::Token(1)), Some(12));
        assert_eq!(index.tokens_for_handle(12), vec![mio::Token(1)]);
    }

    #[test]
    fn token_index_reverse_index_on_overwrite_retain_and_rewrite_merge() {
        let mut index = TokenIndex::default();
        index.insert(mio::Token(1), 10);
        index.insert(mio::Token(1), 10);
        index.insert(mio::Token(2), 10);
        assert_eq!(index.tokens_for_handle(10), vec![mio::Token(1), mio::Token(2)]);
        index.insert(mio::Token(1), 20);
        assert_eq!(index.get(mio::Token(1)), Some(20));
        assert_eq!(index.tokens_for_handle(10), vec![mio::Token(2)]);
        assert_eq!(index.tokens_for_handle(20), vec![mio::Token(1)]);
        index.retain(|token, h| {
            if token == mio::Token(2) {
                *h = 21;
            }
            token != mio::Token(1)
        });
        assert_eq!(index.get(mio::Token(1)), None);
        assert!(index.tokens_for_handle(20).is_empty());
        assert_eq!(index.get(mio::Token(2)), Some(21));
        assert!(index.tokens_for_handle(10).is_empty());
        assert_eq!(index.tokens_for_handle(21), vec![mio::Token(2)]);
        index.insert(mio::Token(3), 30);
        index.insert(mio::Token(4), 30);
        index.insert(mio::Token(5), 31);
        index.rewrite_handle(30, 31);
        assert!(index.tokens_for_handle(30).is_empty());
        assert_eq!(index.get(mio::Token(3)), Some(31));
        assert_eq!(index.get(mio::Token(4)), Some(31));
        assert_eq!(
            index.tokens_for_handle(31),
            vec![mio::Token(5), mio::Token(3), mio::Token(4)]
        );
        index.clear(mio::Token(3));
        assert_eq!(index.tokens_for_handle(31), vec![mio::Token(5), mio::Token(4)]);
        index.insert(mio::Token(6), 99);
        index.rewrite_handle(31, 32);
        assert_eq!(index.get(mio::Token(3)), None);
        assert_eq!(index.get(mio::Token(5)), Some(32));
        assert_eq!(index.get(mio::Token(4)), Some(32));
        assert!(index.tokens_for_handle(31).is_empty());
        assert_eq!(index.tokens_for_handle(32), vec![mio::Token(5), mio::Token(4)]);
        assert_eq!(index.get(mio::Token(6)), Some(99));
        assert_eq!(index.tokens_for_handle(99), vec![mio::Token(6)]);
    }

    #[test]
    fn token_index_reuses_freed_slots() {
        let next = AtomicUsize::new(1);
        let mut index = TokenIndex::default();
        let first = index.take_token(&next);
        let second = index.take_token(&next);
        assert_eq!(first, mio::Token(1));
        assert_eq!(second, mio::Token(2));
        index.insert(first, 10);
        index.insert(second, 20);
        index.clear(first);
        assert_eq!(index.get(first), None);
        assert_eq!(index.free_count(), 1);
        let reused = index.take_token(&next);
        assert_eq!(reused, mio::Token(1));
        index.insert(reused, 30);
        assert_eq!(index.get(mio::Token(1)), Some(30));
        assert_eq!(index.slots(), 3);
        // Double clear must not queue the slot twice.
        index.clear(reused);
        index.clear(reused);
        assert_eq!(index.free_count(), 1);
        // Retain frees the removed token for reuse as well.
        index.retain(|_, h| *h != 20);
        assert_eq!(index.get(second), None);
        assert_eq!(index.free_count(), 2);
        let a = index.take_token(&next);
        let b = index.take_token(&next);
        let c = index.take_token(&next);
        assert_eq!(a, mio::Token(2));
        assert_eq!(b, mio::Token(1));
        assert_eq!(c, mio::Token(3));
        // Reuse alone never grows the table; inserting token 3 does, once.
        assert_eq!(index.slots(), 3);
        index.insert(c, 40);
        assert_eq!(index.slots(), 4);
        // Register-failed tokens recycle once only.
        let unused = index.take_token(&next);
        assert_eq!(unused, mio::Token(4));
        index.recycle_unused(unused);
        index.recycle_unused(unused);
        assert_eq!(index.free_count(), 1);
        assert_eq!(index.take_token(&next), mio::Token(4));
    }

    #[test]
    fn tls_close_cleanup_takes_one_lock_for_parked_and_token() {
        let poll = mio::Poll::new().unwrap();
        let inner = std::sync::Arc::new(Inner {
            conn: Mutex::new(ConnState::default()),
            queue: Mutex::new(PendingQueues::default()),
            next_handle: AtomicI64::new(1),
            next_slot: AtomicI64::new(2),
            next_token: AtomicUsize::new(6),
            last_error: Mutex::new(String::new()),
            registry: poll.registry().try_clone().unwrap(),
            reactor_idle: AtomicBool::new(false),
            tombstoned_any: AtomicBool::new(false),
        });
        let slot = std::sync::Arc::new(OpSlot::new());
        inner.park_slot(9, 42, slot.clone());
        {
            let mut conn = inner.conn.lock().unwrap();
            conn.token_map.insert(mio::Token(5), 42);
        }
        inner.tls_close_cleanup(42);
        assert_eq!(slot.park_timeout(Op::TlsRead, 42, Duration::from_millis(10)), -1);
        assert_eq!(inner.token_handle(mio::Token(5)), None);
        {
            let conn = inner.conn.lock().unwrap();
            assert!(conn.token_map.tokens_for_handle(42).is_empty());
        }
        assert_eq!(inner.alloc_token(), mio::Token(5));
    }

    fn test_inner() -> std::sync::Arc<Inner> {
        let poll = mio::Poll::new().unwrap();
        std::sync::Arc::new(Inner {
            conn: Mutex::new(ConnState::default()),
            queue: Mutex::new(PendingQueues::default()),
            next_handle: AtomicI64::new(1),
            next_slot: AtomicI64::new(2),
            next_token: AtomicUsize::new(100),
            last_error: Mutex::new(String::new()),
            registry: poll.registry().try_clone().unwrap(),
            reactor_idle: AtomicBool::new(false),
            tombstoned_any: AtomicBool::new(false),
        })
    }

    fn test_request(handle: i64, op: Op, slot: std::sync::Arc<OpSlot>) -> Request {
        Request {
            handle,
            op,
            max: 16,
            payload: Vec::new(),
            slot,
            recv_buf: 0,
            buf_off: 0,
            buf_len: 0,
            deadline: None,
            target: None,
        }
    }

    fn synthetic_stream_entry(
        inner: &Inner,
        handle: i64,
        token: mio::Token,
    ) -> std::net::TcpStream {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.set_nonblocking(true).unwrap();
        let stream = mio::net::TcpStream::from_std(client);
        let mut conn = inner.conn.lock().unwrap();
        conn.table.insert(handle, Arc::new(Mutex::new(SocketEntry {
            stream: Arc::new(Mutex::new(stream)),
            token,
            read_buf: Vec::new(),
            write_buf: Vec::new(),
            write_pos: 0,
            error: String::new(),
            closed: false,
            write_watch: false,
        })));
        conn.token_map.insert(token, handle);
        server
    }

    #[test]
    fn process_pending_completes_unknown_and_drops_done_accepts() {
        let inner = test_inner();
        let unknown_slot = std::sync::Arc::new(OpSlot::new());
        let done_slot = std::sync::Arc::new(OpSlot::new());
        done_slot.complete(42);
        let tls_slot = std::sync::Arc::new(OpSlot::new());
        process_pending(&inner, vec![
            test_request(999, Op::Read, unknown_slot.clone()),
            test_request(998, Op::Accept, done_slot.clone()),
            test_request(997, Op::TlsRead, tls_slot.clone()),
        ]);
        assert_eq!(unknown_slot.result_peek(), -1);
        assert_eq!(done_slot.result_peek(), 42);
        assert_eq!(tls_slot.result_peek(), -1);
        assert!(inner.take_all_queue().is_empty());
        process_pending(&inner, Vec::new());
        assert!(inner.take_all_queue().is_empty());
    }

    #[test]
    fn process_pending_requeues_stream_until_data_ready() {
        let inner = test_inner();
        let mut server = synthetic_stream_entry(&inner, 77, mio::Token(50));
        {
            let conn = inner.conn.lock().unwrap();
            assert_eq!(conn.token_map.tokens_for_handle(77), vec![mio::Token(50)]);
        }
        let slot = std::sync::Arc::new(OpSlot::new());
        process_pending(&inner, vec![test_request(77, Op::Read, slot.clone())]);
        assert!(!slot.is_done());
        let requeued = inner.take_handle_queue(77);
        assert_eq!(requeued.len(), 1);
        assert_eq!(requeued[0].handle, 77);
        assert_eq!(requeued[0].op, Op::Read);
        server.write_all(b"hi").unwrap();
        process_pending(&inner, requeued);
        assert_eq!(slot.result_peek(), 2);
        {
            let conn = inner.conn.lock().unwrap();
            let entry = conn.table.get(&77).unwrap().lock().unwrap();
            assert_eq!(entry.read_buf, b"hi".to_vec());
            assert_eq!(conn.token_map.tokens_for_handle(77), vec![mio::Token(50)]);
        }
        assert!(inner.take_all_queue().is_empty());
    }

    #[test]
    fn drain_and_retry_wrappers_delegate_to_process_pending() {
        let inner = test_inner();
        let drained = std::sync::Arc::new(OpSlot::new());
        assert!(inner.enqueue(test_request(901, Op::Read, drained.clone())));
        drain_queue(&inner);
        assert_eq!(drained.result_peek(), -1);
        let parked = std::sync::Arc::new(OpSlot::new());
        assert!(inner.enqueue(test_request(903, Op::Read, parked.clone())));
        retry_handle(&inner, 904);
        assert!(!parked.is_done());
        retry_handle(&inner, 903);
        assert_eq!(parked.result_peek(), -1);
        assert!(inner.take_all_queue().is_empty());
    }

    #[test]
    fn concurrent_dns_lookups_share_single_worker() {
        let _guard = serial();
        let mut slots = Vec::new();
        for _ in 0..16 {
            slots.push(dns_lookup_start("localhost"));
        }
        for slot_id in slots {
            assert_eq!(dns_lookup_wait(slot_id), 0);
            let ip = dns_lookup_get(slot_id);
            assert!(
                ip == "127.0.0.1" || ip == "::1",
                "unexpected dns result {ip:?}"
            );
        }
        let queue = dns_queue().unwrap();
        assert!(queue.jobs.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    }

    #[test]
    fn park_timeout_rewaits_past_deadline() {
        let _guard = serial();
        let slot = std::sync::Arc::new(OpSlot::new());
        let waker = slot.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            waker.complete(42);
        });
        let got = slot.park_timeout(Op::Accept, 7, std::time::Duration::from_millis(50));
        assert_eq!(got, 42);
    }

    #[test]
    fn idle_socket_sleeps_without_spurious_wakeups() {
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        let woke = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = woke.clone();
        let waiter = std::thread::spawn(move || {
            let st = net_recv_or_wait(handle, 16);
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            (st, handle)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!woke.load(std::sync::atomic::Ordering::SeqCst), "idle socket woke with no data");
        server.write_all(b"x").unwrap();
        let (st, handle) = waiter.join().unwrap();
        assert_eq!(st, 1);
        assert!(woke.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(net_recv_get(handle, 0), 120);
        assert_eq!(net_close(handle), 0);
    }
    #[test]
    fn blocked_accept_parks_until_listener_readable() {
        let _guard = serial();
        let inner = test_inner();
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let listener = mio::net::TcpListener::bind(addr).unwrap();
        let port = listener.local_addr().unwrap().port();
        {
            let mut conn = inner.conn.lock().unwrap();
            conn.listeners.insert(55, ListenerEntry {
                listener,
                token: mio::Token(77),
                closed: false,
            });
        }
        let slot = std::sync::Arc::new(OpSlot::new());
        process_pending(&inner, vec![test_request(55, Op::Accept, slot.clone())]);
        assert!(!slot.is_done());
        assert!(inner.take_all_queue().is_empty());
        assert_eq!(inner.take_parked_accepts(999).len(), 0);
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        retry_handle(&inner, 55);
        assert!(slot.is_done());
        assert!(slot.result_peek() > 0);
        drop(client);
    }

    #[test]
    fn listener_accept_round_trip() {
        let _guard = serial();
        let lh = net_listener_bind("127.0.0.1", 0);
        assert!(lh > 0);
        let port = net_listener_port(lh);
        assert!(port > 0, "ephemeral port assigned");
        assert_eq!(net_listener_port(-999), -1);
        let ch = net_connect_start("127.0.0.1", port);
        assert!(ch > 0);
        assert_eq!(net_connect_wait(ch), 0);
        let first = net_listener_accept_start(lh);
        let sh = if first < 0 { net_listener_accept_wait(-first) } else { first };
        assert!(sh > 0);
        assert_eq!(net_listener_accept_start(-999), -1);
        assert_eq!(net_send_or_wait(ch, 65), 1);
        assert_eq!(net_recv_or_wait(sh, 16), 1);
        assert_eq!(net_recv_get(sh, 0), 65);
        assert_eq!(net_send_or_wait(sh, 66), 1);
        assert_eq!(net_recv_or_wait(ch, 16), 1);
        assert_eq!(net_recv_get(ch, 0), 66);
        assert_eq!(net_close(ch), 0);
        assert_eq!(net_close(sh), 0);
        assert_eq!(net_listener_close(lh), 0);
        assert_eq!(net_listener_close(lh), -1);
    }

    #[test]
    fn listener_accept_parked_wakes_on_connect() {
        let _guard = serial();
        let lh = net_listener_bind("127.0.0.1", 0);
        assert!(lh > 0);
        let port = net_listener_port(lh);
        let first = net_listener_accept_start(lh);
        assert!(first < 0, "no pending connection parks, got {first}");
        let slot = -first;
        let waiter = std::thread::spawn(move || net_listener_accept_wait(slot));
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ch = net_connect_start("127.0.0.1", port);
        assert!(ch > 0);
        assert_eq!(net_connect_wait(ch), 0);
        let sh = waiter.join().unwrap();
        assert!(sh > 0);
        assert_eq!(net_close(ch), 0);
        assert_eq!(net_close(sh), 0);
        assert_eq!(net_listener_close(lh), 0);
    }

    #[test]
    fn burst_100_bare_connects() {
        let _guard = serial();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..100 {
                let _ = listener.accept();
            }
        });
        let mut handles = Vec::new();
        for _ in 0..100 {
            let h = net_connect_start("127.0.0.1", port as i64);
            assert!(h > 0);
            handles.push(h);
        }
        let mut workers = Vec::new();
        for h in handles {
            workers.push(std::thread::spawn(move || {
                assert_eq!(net_connect_wait(h), 0);
                assert_eq!(net_take_error(h), 0);
                assert_eq!(net_close(h), 0);
            }));
        }
        for w in workers {
            w.join().unwrap();
        }
    }

    #[test]
    fn readiness_round_trip() {
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        assert_eq!(net_take_error(handle), 0);
        assert_eq!(net_send_or_wait(handle, 65), 1);
        let mut one = [0u8; 1];
        server.read_exact(&mut one).unwrap();
        assert_eq!(one, [65]);
        server.write_all(b"hi").unwrap();
        assert_eq!(net_recv_or_wait(handle, 16), 2);
        assert_eq!(net_recv_get(handle, 0), 104);
        assert_eq!(net_recv_get(handle, 1), 105);
        assert_eq!(net_close(handle), 0);
        assert_eq!(net_recv_or_wait(handle, 16), -1);
    }

    fn wait_done(slot: &OpSlot, budget: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < budget {
            if slot.is_done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        slot.is_done()
    }

    #[test]
    fn recv_buf_lands_in_caller_buffer() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        let buf_addr = buf as usize as i64;
        let slot = std::sync::Arc::new(OpSlot::new());
        let rc = submit_op_bound(
            current_reactor(),
            Request {
                handle,
                op: Op::Read,
                max: 8,
                payload: Vec::new(),
                slot: slot.clone(),
                recv_buf: buf_addr,
                buf_off: 4,
                buf_len: 8,
                deadline: None,
                target: None,
            },
            977101,
        );
        assert_eq!(rc, 0);
        server.write_all(b"hello").unwrap();
        assert!(wait_done(&slot, Duration::from_secs(10)), "recv_buf op did not complete");
        assert_eq!(slot.result_peek(), 5);
        assert_eq!(&bytes_state(buf).data[4..9], b"hello");
        assert_eq!(&bytes_state(buf).data[0..4], &[0, 0, 0, 0]);
        let rc = unsafe { __rnx_reactor_bind_recv_buf(handle, buf_addr, 12, 99, 0, -1) };
        assert_eq!(rc, 0);
        server.write_all(b"x").unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if net_error_text(handle) == "recv failed: byte buffer out of bounds" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(net_error_text(handle), "");
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn send_buf_bounded_by_write_buf_under_backpressure() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        server.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let total = 16_000_000usize;
        let buf = bytes_alloc_impl(total as i64);
        for (i, b) in bytes_state(buf).data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let buf_addr = buf as usize as i64;
        assert_eq!(unsafe { __rnx_reactor_bind_send_buf(handle, buf_addr, total as i64 - 1, 2, 0, -1) }, -1);
        let payload = bytes_state(buf).data.clone();
        let slot = std::sync::Arc::new(OpSlot::new());
        let rc = submit_op_bound(
            current_reactor(),
            Request {
                handle,
                op: Op::Write,
                max: 0,
                payload,
                slot: slot.clone(),
                recv_buf: 0,
                buf_off: 0,
                buf_len: 0,
                deadline: None,
                target: None,
            },
            977102,
        );
        assert_eq!(rc, 0);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!slot.is_done(), "oversized send completed before any drain");
        let mut got = vec![0u8; total];
        server.read_exact(&mut got).unwrap();
        assert!(wait_done(&slot, Duration::from_secs(10)), "send_buf op did not complete after drain");
        assert_eq!(slot.result_peek(), total as i64);
        for (i, b) in got.iter().enumerate() {
            assert_eq!(*b, (i % 251) as u8, "byte {i} mismatch");
        }
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn cancelled_op_does_not_execute_or_signal() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        for b in bytes_state(buf).data.iter_mut() {
            *b = 0xAA;
        }
        let slot = std::sync::Arc::new(OpSlot::new());
        let rc = submit_op_bound(
            current_reactor(),
            Request {
                handle,
                op: Op::Read,
                max: 8,
                payload: Vec::new(),
                slot: slot.clone(),
                recv_buf: buf as usize as i64,
                buf_off: 0,
                buf_len: 8,
                deadline: None,
                target: None,
            },
            977103,
        );
        assert_eq!(rc, 0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977103) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(0) }, -1);
        server.write_all(b"hello").unwrap();
        assert!(wait_done(&slot, Duration::from_secs(10)), "cancelled op never settled");
        assert_eq!(slot.result_peek(), -4);
        assert!(slot.is_cancelled());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(&bytes_state(buf).data[0..8], &[0xAA; 8]);
        let late = std::sync::Arc::new(OpSlot::new());
        late.cancel();
        late.bind_task(977103);
        assert_eq!(late.result_peek(), -4);
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn deadline_completes_idle_op() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl};
        let _guard = serial();
        let (_server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        let slot = std::sync::Arc::new(OpSlot::new());
        let rc = submit_op_bound(
            current_reactor(),
            Request {
                handle,
                op: Op::Read,
                max: 8,
                payload: Vec::new(),
                slot: slot.clone(),
                recv_buf: buf as usize as i64,
                buf_off: 0,
                buf_len: 8,
                deadline: Some(Instant::now() + Duration::from_millis(150)),
                target: None,
            },
            977104,
        );
        assert_eq!(rc, 0);
        assert!(wait_done(&slot, Duration::from_secs(10)), "deadline op never expired");
        assert_eq!(slot.result_peek(), -3);
        assert_eq!(slot.park_timeout(Op::Read, handle, Duration::from_millis(10)), -3);
        assert_eq!(net_error_text(handle), "recv failed: timed out");
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn no_deadlines_poll_stays_unbounded() {
        let mut conn = ConnState::default();
        assert_eq!(poll_timeout(&mut conn), None);
        let slot = std::sync::Arc::new(OpSlot::new());
        let seq = conn.next_deadline_seq;
        conn.next_deadline_seq += 1;
        conn.deadline_ops.insert(seq, DeadlineOp { slot: slot.clone(), handle: 7, op: Op::Read });
        conn.deadlines.push(Reverse((Instant::now() + Duration::from_secs(3600), seq)));
        let timeout = poll_timeout(&mut conn).expect("future deadline bounds the poll");
        assert!(timeout > Duration::from_secs(3590) && timeout <= Duration::from_secs(3600));
        slot.complete(0);
        assert_eq!(poll_timeout(&mut conn), None);
        assert!(conn.deadlines.is_empty());
        assert!(conn.deadline_ops.is_empty());
    }

    #[test]
    fn op_slot_flags_match_locked_state() {
        let slot = OpSlot::new();
        assert!(!slot.is_done() && !slot.is_cancelled());
        assert_eq!(slot.snapshot(), (false, false, -1));
        slot.complete(7);
        assert!(slot.is_done() && !slot.is_cancelled());
        assert_eq!(slot.snapshot(), (true, false, 7));
        let cancelled = OpSlot::new();
        cancelled.cancel();
        assert!(cancelled.is_done() && cancelled.is_cancelled());
        assert_eq!(cancelled.snapshot(), (true, true, -4));
        cancelled.complete(9);
        assert_eq!(cancelled.snapshot(), (true, true, -4));
    }

    #[test]
    fn token_index_clear_handle_frees_only_that_handle() {
        let next = AtomicUsize::new(10);
        let mut index = TokenIndex::default();
        index.insert(mio::Token(1), 10);
        index.insert(mio::Token(2), 10);
        index.insert(mio::Token(3), 20);
        index.clear_handle(10);
        assert_eq!(index.get(mio::Token(1)), None);
        assert_eq!(index.get(mio::Token(2)), None);
        assert_eq!(index.get(mio::Token(3)), Some(20));
        assert!(index.tokens_for_handle(10).is_empty());
        assert_eq!(index.tokens_for_handle(20), vec![mio::Token(3)]);
        assert_eq!(index.take_token(&next), mio::Token(2));
        assert_eq!(index.take_token(&next), mio::Token(1));
        index.clear_handle(999);
        assert_eq!(index.get(mio::Token(3)), Some(20));
    }

    #[test]
    fn parked_by_handle_index_tracks_insert_remove_and_take() {
        let mut conn = ConnState::default();
        let a = std::sync::Arc::new(OpSlot::new());
        let b = std::sync::Arc::new(OpSlot::new());
        let c = std::sync::Arc::new(OpSlot::new());
        conn.insert_parked(11, 42, a.clone());
        conn.insert_parked(12, 42, b.clone());
        conn.insert_parked(13, 43, c.clone());
        conn.insert_parked(13, 44, c.clone());
        assert!(conn.take_parked_for_handle(43).is_empty());
        assert!(conn.parked_slots.contains_key(&13));
        let removed = conn.remove_parked(11).expect("parked slot 11");
        assert_eq!(removed.0, 42);
        assert!(std::sync::Arc::ptr_eq(&removed.1, &a));
        assert!(!conn.parked_slots.contains_key(&11));
        let taken = conn.take_parked_for_handle(42);
        assert_eq!(taken.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&taken[0], &b));
        assert!(!conn.parked_slots.contains_key(&12));
        let taken44 = conn.take_parked_for_handle(44);
        assert_eq!(taken44.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&taken44[0], &c));
        assert!(conn.parked_slots.is_empty() && conn.parked_by_handle.is_empty());
    }

    #[test]
    fn tls_close_cleanup_leaves_other_handles_parked_and_tokenized() {
        let inner = test_inner();
        let keep_slot = std::sync::Arc::new(OpSlot::new());
        let drop_slot = std::sync::Arc::new(OpSlot::new());
        inner.park_slot(21, 420, drop_slot.clone());
        inner.park_slot(22, 430, keep_slot.clone());
        {
            let mut conn = inner.conn.lock().unwrap();
            conn.token_map.insert(mio::Token(7), 420);
            conn.token_map.insert(mio::Token(8), 430);
        }
        inner.tls_close_cleanup(420);
        assert!(drop_slot.is_done());
        assert_eq!(drop_slot.result_peek(), -1);
        assert!(!keep_slot.is_done());
        assert_eq!(inner.token_handle(mio::Token(7)), None);
        assert_eq!(inner.token_handle(mio::Token(8)), Some(430));
        assert!(!keep_slot.is_done());
        let conn = inner.conn.lock().unwrap();
        assert!(conn.parked_slots.contains_key(&22));
        assert_eq!(conn.parked_by_handle.get(&430).map(|ids| ids.len()), Some(1));
    }

    #[test]
    fn deadline_scrub_removes_done_ops_and_rebuilds_heap() {
        let mut conn = ConnState::default();
        let live = std::sync::Arc::new(OpSlot::new());
        let done = std::sync::Arc::new(OpSlot::new());
        done.complete(0);
        let future = Instant::now() + Duration::from_secs(3600);
        conn.deadline_ops.insert(1, DeadlineOp { slot: done, handle: 7, op: Op::Read });
        conn.deadline_ops.insert(2, DeadlineOp { slot: live, handle: 7, op: Op::Read });
        conn.deadlines.push(Reverse((future, 1)));
        conn.deadlines.push(Reverse((future, 2)));
        scrub_deadline_ops(&mut conn);
        assert_eq!(conn.deadline_ops.len(), 1);
        assert!(conn.deadline_ops.contains_key(&2));
        assert_eq!(conn.deadlines.len(), 1);
        let timeout = poll_timeout(&mut conn).expect("live deadline remains");
        assert!(timeout > Duration::from_secs(3590));
    }

    #[test]
    fn register_deadline_scrubs_completed_ops_under_load() {
        let inner = test_inner();
        for _ in 0..2100 {
            let slot = std::sync::Arc::new(OpSlot::new());
            register_deadline(&inner, Instant::now() + Duration::from_secs(3600), 7, Op::Read, slot.clone());
            slot.complete(0);
        }
        let conn = inner.conn.lock().unwrap();
        assert!(conn.deadline_ops.len() < 100, "stale deadline ops retained: {}", conn.deadline_ops.len());
        assert!(conn.deadlines.len() < 100, "stale heap entries retained: {}", conn.deadlines.len());
    }

    #[test]
    fn process_pending_spills_touched_past_stack_buffer() {
        let inner = test_inner();
        let mut servers = Vec::new();
        let mut reqs = Vec::new();
        let mut slots = Vec::new();
        for i in 0..20i64 {
            let handle = 100 + i;
            servers.push(synthetic_stream_entry(&inner, handle, mio::Token((100 + i) as usize)));
            let slot = std::sync::Arc::new(OpSlot::new());
            slots.push(slot.clone());
            reqs.push(test_request(handle, Op::Read, slot));
        }
        process_pending(&inner, reqs);
        for (i, slot) in slots.iter().enumerate() {
            assert!(!slot.is_done(), "slot {i} completed without data");
            assert_eq!(inner.take_handle_queue(100 + i as i64).len(), 1);
        }
        drop(servers);
    }

    #[test]
    fn cancel_task_prunes_done_deadline_entries() {
        let _guard = serial();
        let r = current_reactor();
        let slot = std::sync::Arc::new(OpSlot::new());
        slot.bind_task(977_105);
        register_deadline(&r.inner, Instant::now() + Duration::from_secs(3600), 7, Op::Read, slot.clone());
        slot.complete(0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_105) }, 0);
        let conn = r.inner.conn.lock().unwrap();
        assert!(
            !conn.deadline_ops.values().any(|op| std::sync::Arc::ptr_eq(&op.slot, &slot)),
            "done deadline entry survived cancel scan"
        );
    }

    #[cfg(unix)]
    #[test]
    fn adopt_stream_drives_connect_wait_through_poll_step() {
        use std::os::unix::io::IntoRawFd;
        let _guard = serial();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let r = current_reactor();
        let before = r.inner.next_handle.load(Ordering::Relaxed);
        let fd = client.into_raw_fd();
        let handle = unsafe { __rnx_reactor_adopt_fd(fd as i64, 1) };
        assert!(handle > 0, "adopt failed: {}", net_error_text(-1));
        assert_eq!(handle & REF_LOCAL_MASK, before & REF_LOCAL_MASK);
        assert_eq!(handle.unsigned_abs() >> 32, r.id);
        {
            let conn = r.inner.conn.lock().unwrap();
            let tokens = conn.token_map.tokens_for_handle(handle);
            assert_eq!(tokens.len(), 1);
            assert_ne!(tokens[0], WAKE_TOKEN);
            let entry = conn.table.get(&handle).unwrap().lock().unwrap();
            assert!(entry.write_watch);
        }
        assert_eq!(net_connect_wait(handle), 0);
        assert_eq!(net_take_error(handle), 0);
        assert_eq!(net_send_or_wait(handle, 65), 1);
        let mut one = [0u8; 1];
        server.read_exact(&mut one).unwrap();
        assert_eq!(one, [65]);
        server.write_all(b"hi").unwrap();
        assert_eq!(net_recv_or_wait(handle, 16), 2);
        assert_eq!(net_recv_get(handle, 0), 104);
        assert_eq!(net_recv_get(handle, 1), 105);
        assert_eq!(net_close(handle), 0);
    }

    #[cfg(unix)]
    #[test]
    fn adopt_listener_and_accepted_stream_kinds_drive_accept_and_recv() {
        use std::os::unix::io::IntoRawFd;
        let _guard = serial();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fd = listener.into_raw_fd();
        let lh = unsafe { __rnx_reactor_adopt_fd(fd as i64, 2) };
        assert!(lh > 0, "adopt listener failed: {}", net_error_text(-1));
        assert_eq!(net_listener_port(lh), port as i64);
        let ch = net_connect_start("127.0.0.1", port as i64);
        assert!(ch > 0);
        assert_eq!(net_connect_wait(ch), 0);
        let first = net_listener_accept_start(lh);
        let sh = if first < 0 { net_listener_accept_wait(-first) } else { first };
        assert!(sh > 0);
        {
            let r = reactor_for_ref(sh);
            let conn = r.inner.conn.lock().unwrap();
            let entry = conn.table.get(&sh).unwrap().lock().unwrap();
            assert!(!entry.write_watch);
        }
        assert_eq!(net_send_or_wait(ch, 65), 1);
        assert_eq!(net_recv_or_wait(sh, 16), 1);
        assert_eq!(net_recv_get(sh, 0), 65);
        let (server, client_handle) = loopback_pair();
        assert_eq!(net_connect_wait(client_handle), 0);
        let server_fd = server.into_raw_fd();
        let h3 = unsafe { __rnx_reactor_adopt_fd(server_fd as i64, 3) };
        assert!(h3 > 0, "adopt accepted failed: {}", net_error_text(-1));
        {
            let r = reactor_for_ref(h3);
            let conn = r.inner.conn.lock().unwrap();
            let entry = conn.table.get(&h3).unwrap().lock().unwrap();
            assert!(!entry.write_watch);
        }
        assert_eq!(net_send_or_wait(client_handle, 66), 1);
        assert_eq!(net_recv_or_wait(h3, 16), 1);
        assert_eq!(net_recv_get(h3, 0), 66);
        assert_eq!(net_close(ch), 0);
        assert_eq!(net_close(sh), 0);
        assert_eq!(net_close(client_handle), 0);
        assert_eq!(net_close(h3), 0);
        assert_eq!(net_listener_close(lh), 0);
    }

    #[cfg(unix)]
    #[test]
    fn adopt_rejects_invalid_and_duplicate_without_consuming_fd() {
        use std::os::unix::io::IntoRawFd;
        let _guard = serial();
        let r = current_reactor();
        let before = r.inner.next_handle.load(Ordering::Relaxed);
        assert_eq!(unsafe { __rnx_reactor_adopt_fd(-1, 1) }, -1);
        assert!(net_error_text(-1).starts_with("reactor adopt failed: invalid fd"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let fd = client.into_raw_fd();
        assert_eq!(unsafe { __rnx_reactor_adopt_fd(fd as i64, 99) }, -1);
        assert!(net_error_text(-1).starts_with("reactor adopt failed: invalid kind"));
        assert_eq!(r.inner.next_handle.load(Ordering::Relaxed), before);
        let dup_fd = unsafe { libc::dup(fd) };
        assert!(dup_fd >= 0);
        let handle = unsafe { __rnx_reactor_adopt_fd(fd as i64, 1) };
        assert!(handle > 0, "adopt failed: {}", net_error_text(-1));
        assert_eq!(unsafe { __rnx_reactor_adopt_fd(dup_fd as i64, 1) }, -1);
        assert_eq!(net_error_text(-1), "reactor adopt failed: fd already adopted");
        assert_eq!(unsafe { libc::close(dup_fd) }, 0);
        assert_eq!(net_connect_wait(handle), 0);
        assert_eq!(net_close(handle), 0);
        let null_fd = unsafe {
            libc::open(b"/dev/null\0".as_ptr() as *const libc::c_char, libc::O_RDONLY)
        };
        assert!(null_fd >= 0);
        assert_eq!(unsafe { __rnx_reactor_adopt_fd(null_fd as i64, 1) }, -1);
        assert!(
            net_error_text(-1).starts_with("reactor adopt failed: not a stream socket"),
            "non-socket text mismatch"
        );
        assert_eq!(unsafe { libc::close(null_fd) }, 0);
    }

    #[test]
    fn note_error_and_resolve_ip_substrate_strings() {
        let _guard = serial();
        assert_eq!(unsafe { __rnx_reactor_note_error(alloc_str("adopt probe")) }, 0);
        assert_eq!(net_error_text(-1), "adopt probe");
        assert_eq!(net_error_text(-1), "");
        assert_eq!(unsafe { __rnx_reactor_note_error(std::ptr::null()) }, -1);
        assert_eq!(unsafe { __rnx_reactor_note_error(alloc_str("still probe")) }, 0);
        assert_eq!(unsafe { __rnx_reactor_note_error(std::ptr::null()) }, -1);
        assert_eq!(net_error_text(-1), "still probe");
        let literal = unsafe { __rnx_dns_resolve_ip(alloc_str("127.0.0.1")) };
        assert!(!literal.is_null());
        assert_eq!(native_str(literal), "127.0.0.1");
        let empty = unsafe { __rnx_dns_resolve_ip(alloc_str("")) };
        assert!(empty.is_null());
        let text = net_error_text(-1);
        assert!(text.starts_with("cannot resolve ``"), "text={text:?}");
        let null_host = unsafe { __rnx_dns_resolve_ip(std::ptr::null()) };
        assert!(null_host.is_null());
        assert!(net_error_text(-1).starts_with("cannot resolve ``"));
    }

    #[test]
    fn dns_entry_start_complete_cancel_and_row_removal_lifecycle() {
        let _guard = serial();
        let r = current_reactor();
        let before = r.inner.next_slot.load(Ordering::Relaxed);
        let slot = unsafe { __rnx_dns_entry_start() };
        assert!(slot > 0);
        assert_eq!(slot & REF_LOCAL_MASK, before & REF_LOCAL_MASK);
        assert_eq!(slot.unsigned_abs() >> 32, r.id);
        let slot_arc = {
            let conn = r.inner.conn.lock().unwrap();
            conn.dns.get(&slot).unwrap().slot.clone()
        };
        slot_arc.bind_task(977_301);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_301) }, 0);
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_wait(slot), -4);
        assert_eq!(dns_lookup_get(slot), "127.0.0.1");
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot, alloc_str("127.0.0.1"), std::ptr::null()) },
            -1
        );
        let slot2 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot2, std::ptr::null(), alloc_str("boom")) },
            0
        );
        assert_eq!(dns_lookup_wait(slot2), -1);
        assert_eq!(dns_lookup_error(slot2), "boom");
        let slot3 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_dns_entry_complete(slot3, std::ptr::null(), std::ptr::null()) }, 0);
        assert_eq!(dns_lookup_wait(slot3), -1);
        assert_eq!(dns_lookup_error(slot3), "DNS resolution failed");
        let slot4 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(dns_lookup_get(slot4), "");
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot4, alloc_str("127.0.0.1"), std::ptr::null()) },
            -1
        );
        let slot5 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(
            unsafe {
                __rnx_dns_entry_complete(slot5, alloc_str("127.0.0.1"), alloc_str("err wins"))
            },
            0
        );
        assert_eq!(dns_lookup_wait(slot5), -1);
        assert_eq!(dns_lookup_error(slot5), "err wins");
    }

    #[cfg(unix)]
    #[test]
    fn adopt_leaves_tls_session_keying_and_token_rewrite_intact() {
        use std::os::unix::io::IntoRawFd;
        let _guard = serial();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let tcp = unsafe { __rnx_reactor_adopt_fd(client.into_raw_fd() as i64, 1) };
        assert!(tcp > 0, "adopt failed: {}", net_error_text(-1));
        let r = reactor_for_ref(tcp);
        let tokens_before = {
            let conn = r.inner.conn.lock().unwrap();
            conn.token_map.tokens_for_handle(tcp)
        };
        assert_eq!(tokens_before.len(), 1);
        let tls_handle = tls::tls_connect_start(tcp, "localhost");
        assert!(tls_handle > 0 && tls_handle != tcp);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(conn.token_map.tokens_for_handle(tcp).is_empty());
            assert_eq!(conn.token_map.tokens_for_handle(tls_handle), tokens_before);
            assert!(conn.sessions.contains_key(&tls_handle));
            assert!(!conn.sessions.contains_key(&tcp));
        }
        let listener2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let client2 = std::net::TcpStream::connect(("127.0.0.1", port2)).unwrap();
        let (_server2, _) = listener2.accept().unwrap();
        let tcp2 = unsafe { __rnx_reactor_adopt_fd(client2.into_raw_fd() as i64, 1) };
        assert!(tcp2 > 0 && tcp2 != tls_handle);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert_eq!(conn.token_map.tokens_for_handle(tls_handle), tokens_before);
            assert!(conn.sessions.contains_key(&tls_handle));
        }
        assert_eq!(tls::tls_close(tls_handle), 0);
        assert_eq!(net_close(tcp2), 0);
    }

    fn bounded_connect_wait(handle: i64) -> i64 {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(net_connect_wait(handle));
        });
        rx.recv_timeout(Duration::from_secs(20))
            .expect("connect_wait exceeded bounded wait")
    }

    fn dns_entry_done(r: &Reactor, slot_id: i64) -> bool {
        let conn = r.inner.conn.lock().unwrap();
        conn.dns.get(&slot_id).is_some_and(|e| e.slot.is_done())
    }

    #[test]
    fn pending_fail_lifecycle_transient_readers_and_invalid_handles() {
        let _guard = serial();
        let r = current_reactor();
        let before = r.inner.next_handle.load(Ordering::Relaxed);
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert!(handle > 0);
        assert_eq!(handle & REF_LOCAL_MASK, before & REF_LOCAL_MASK);
        assert_eq!(handle.unsigned_abs() >> 32, r.id);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(matches!(conn.pending_dns.get(&handle), Some(None)));
            assert!(!conn.table.contains_key(&handle));
        }
        assert_eq!(net_take_error(handle), -1);
        assert_eq!(net_error_text(handle), "");
        let bogus = pack_ref(r.id, 999_999);
        assert_eq!(unsafe { __rnx_reactor_pending_fail(bogus, alloc_str("x")) }, -1);
        assert_eq!(unsafe { __rnx_reactor_pending_fail(handle, std::ptr::null()) }, -1);
        assert_eq!(r.inner.next_handle.load(Ordering::Relaxed), before + 1);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(matches!(conn.pending_dns.get(&handle), Some(None)));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(net_connect_wait(handle));
        });
        assert_eq!(
            unsafe { __rnx_reactor_pending_fail(handle, alloc_str("cannot resolve `x`: boom")) },
            0
        );
        let waited = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("pending connect_wait exceeded bounded wait");
        assert_eq!(waited, -1);
        assert_eq!(net_take_error(handle), -1);
        assert_eq!(net_error_text(handle), "cannot resolve `x`: boom");
        assert_eq!(net_error_text(handle), "");
        assert_eq!(unsafe { __rnx_reactor_pending_fail(handle, alloc_str("again")) }, -1);
        assert_eq!(net_close(handle), -1);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(!conn.pending_dns.contains_key(&handle));
        }
    }

    #[cfg(unix)]
    #[test]
    fn pending_succeed_adopts_into_preminted_handle() {
        use std::os::unix::io::IntoRawFd;
        let _guard = serial();
        let r = current_reactor();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert!(handle > 0);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(conn.token_map.tokens_for_handle(handle).is_empty());
        }
        assert_eq!(unsafe { __rnx_reactor_pending_succeed(handle, -1) }, -1);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(matches!(conn.pending_dns.get(&handle), Some(None)));
            assert!(!conn.table.contains_key(&handle));
        }
        let fd = client.into_raw_fd();
        assert_eq!(unsafe { __rnx_reactor_pending_succeed(handle, fd as i64) }, 0);
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, -1);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(!conn.pending_dns.contains_key(&handle));
            let tokens = conn.token_map.tokens_for_handle(handle);
            assert_eq!(tokens.len(), 1);
            assert_ne!(tokens[0], WAKE_TOKEN);
            let entry = conn.table.get(&handle).unwrap().lock().unwrap();
            assert!(entry.write_watch);
        }
        assert_eq!(bounded_connect_wait(handle), 0);
        assert_eq!(net_take_error(handle), 0);
        assert_eq!(net_send_or_wait(handle, 65), 1);
        let mut one = [0u8; 1];
        server.read_exact(&mut one).unwrap();
        assert_eq!(one, [65]);
        assert_eq!(net_close(handle), 0);
        let client2 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let fd2 = client2.into_raw_fd();
        let before = r.inner.next_handle.load(Ordering::Relaxed);
        assert_eq!(unsafe { __rnx_reactor_pending_succeed(handle, fd2 as i64) }, -1);
        assert!(unsafe { libc::fcntl(fd2, libc::F_GETFD) } >= 0);
        assert_eq!(r.inner.next_handle.load(Ordering::Relaxed), before);
        assert_eq!(unsafe { libc::close(fd2) }, 0);
    }

    #[test]
    fn pending_cancel_during_window_settles_minus4_and_late_fail_lands() {
        let _guard = serial();
        let r = current_reactor();
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert!(handle > 0);
        assert_eq!(unsafe { __rnx_reactor_bind_connect(handle, 977_401) }, 0);
        let queued_slot = {
            let queue = r.inner.queue.lock().unwrap();
            queue
                .by_handle
                .get(&handle)
                .and_then(|q| q.front())
                .map(|req| req.slot.clone())
                .expect("connect request was not queued")
        };
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_401) }, 0);
        assert_eq!(queued_slot.result_peek(), -4);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(matches!(conn.pending_dns.get(&handle), Some(None)));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while r.inner.queue_nonempty() && Instant::now() < deadline {
            poll_inline(Some(Duration::ZERO));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!r.inner.queue_nonempty(), "cancelled connect request never drained");
        assert_eq!(
            unsafe { __rnx_reactor_pending_fail(handle, alloc_str("late boom")) },
            0
        );
        assert_eq!(net_error_text(handle), "late boom");
    }

    #[test]
    fn dns_submit_fifo_order_texts_and_invalid_handles() {
        let _guard = serial();
        let r = current_reactor();
        let slot_a = unsafe { __rnx_dns_entry_start() };
        assert_eq!(
            unsafe { __rnx_dns_submit(slot_a, alloc_str("nonexistent.invalid")) },
            0
        );
        let slot_b = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_dns_submit(slot_b, alloc_str("127.0.0.1")) }, 0);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !dns_entry_done(r, slot_b) {
            assert!(
                Instant::now() < deadline,
                "dns_submit FIFO second job never completed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(dns_entry_done(r, slot_a), "FIFO order violated: later job finished first");
        assert_eq!(dns_lookup_wait(slot_a), -1);
        let err = dns_lookup_error(slot_a);
        assert!(
            err.starts_with(
                "DNS resolution failed for host `nonexistent.invalid`: \
                 cannot resolve `nonexistent.invalid`"
            ),
            "err={err:?}"
        );
        assert_eq!(dns_lookup_wait(slot_b), 0);
        assert_eq!(dns_lookup_get(slot_b), "127.0.0.1");
        let before = r.inner.next_slot.load(Ordering::Relaxed);
        let bogus = pack_ref(r.id, 999_999);
        assert_eq!(unsafe { __rnx_dns_submit(bogus, alloc_str("127.0.0.1")) }, -1);
        let slot_c = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_dns_submit(slot_c, std::ptr::null()) }, -1);
        assert!(!dns_entry_done(r, slot_c));
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot_c, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_get(slot_c), "127.0.0.1");
        assert_eq!(r.inner.next_slot.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn dns_submit_cancel_before_submit_settles_minus4_and_late_row_is_rejected() {
        let _guard = serial();
        let r = current_reactor();
        let slot = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_reactor_bind_dns(slot, 977_502) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_502) }, 0);
        assert_eq!(unsafe { __rnx_dns_submit(slot, alloc_str("127.0.0.1")) }, 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let landed = {
                let conn = r.inner.conn.lock().unwrap();
                conn.dns.get(&slot).is_some_and(|e| e.ip.is_some())
            };
            if landed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "cancelled dns_submit job never landed its ip"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(dns_lookup_wait(slot), -4);
        assert_eq!(dns_lookup_get(slot), "127.0.0.1");
        let slot2 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(dns_lookup_get(slot2), "");
        assert_eq!(unsafe { __rnx_dns_submit(slot2, alloc_str("127.0.0.1")) }, -1);
    }

    fn reactor_count() -> usize {
        REACTORS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[cfg(unix)]
    fn fd_count() -> usize {
        std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count())
    }

    fn pending_row(r: &Reactor, handle: i64) -> Option<Option<String>> {
        let conn = r.inner.conn.lock().unwrap();
        conn.pending_dns.get(&handle).cloned()
    }

    fn wait_pending_settled(r: &Reactor, handle: i64) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !matches!(pending_row(r, handle), Some(Some(_))) {
            assert!(
                Instant::now() < deadline,
                "perform job never settled pending row"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn submit_dns_blocker() -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let job: Box<dyn FnOnce() + Send> = Box::new(move || {
            let _ = rx.recv();
        });
        dns_submit(job).unwrap();
        tx
    }

    #[test]
    fn dns_submit_creates_no_extra_reactor_on_worker() {
        let _guard = serial();
        let r = current_reactor();
        let reactors_before = reactor_count();
        #[cfg(unix)]
        let fds_before = fd_count();
        let slot = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_dns_submit(slot, alloc_str("127.0.0.1")) }, 0);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !dns_entry_done(r, slot) {
            assert!(Instant::now() < deadline, "dns_submit job never completed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(dns_lookup_wait(slot), 0);
        assert_eq!(dns_lookup_get(slot), "127.0.0.1");
        let slot2 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(
            unsafe { __rnx_dns_submit(slot2, alloc_str("nonexistent.invalid")) },
            0
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !dns_entry_done(r, slot2) {
            assert!(Instant::now() < deadline, "dns_submit fail job never completed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(dns_lookup_wait(slot2), -1);
        assert_eq!(reactor_count(), reactors_before);
        #[cfg(unix)]
        assert_eq!(fd_count(), fds_before);
    }

    #[test]
    fn perform_pending_connect_resolve_fail_transient_then_text() {
        let _guard = serial();
        let r = current_reactor();
        let release = submit_dns_blocker();
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert!(handle > 0);
        assert_eq!(
            unsafe {
                __rnx_reactor_perform_pending_connect(
                    handle,
                    alloc_str("nonexistent.invalid"),
                    80,
                )
            },
            0
        );
        assert!(matches!(pending_row(r, handle), Some(None)));
        assert_eq!(net_take_error(handle), -1);
        assert_eq!(net_error_text(handle), "");
        assert!(matches!(pending_row(r, handle), Some(None)));
        let _ = release.send(());
        wait_pending_settled(r, handle);
        let text = net_error_text(handle);
        assert!(
            text.starts_with("cannot resolve `nonexistent.invalid`"),
            "text={text:?}"
        );
        assert_eq!(net_error_text(handle), "");
        assert_eq!(net_take_error(handle), -1);
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("127.0.0.1"), 80) },
            -1
        );
    }

    #[cfg(unix)]
    #[test]
    fn perform_pending_connect_succeeds_after_transient() {
        let _guard = serial();
        let r = current_reactor();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i64;
        let release = submit_dns_blocker();
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("localhost"), port) },
            0
        );
        assert!(matches!(pending_row(r, handle), Some(None)));
        assert_eq!(net_take_error(handle), -1);
        assert_eq!(net_error_text(handle), "");
        assert!(matches!(pending_row(r, handle), Some(None)));
        let _ = release.send(());
        assert_eq!(bounded_connect_wait(handle), 0);
        assert_eq!(net_take_error(handle), 0);
        assert!(!pending_row(r, handle).is_some());
        let (mut server, _) = listener.accept().unwrap();
        assert_eq!(net_send_or_wait(handle, 65), 1);
        let mut one = [0u8; 1];
        server.read_exact(&mut one).unwrap();
        assert_eq!(one, [65]);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn perform_pending_connect_refused_settles_111() {
        let _guard = serial();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i64;
        drop(listener);
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("localhost"), port) },
            0
        );
        assert_eq!(bounded_connect_wait(handle), 111);
        assert_eq!(
            net_error_text(handle),
            "connect failed: Connection refused (os error 111)"
        );
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn perform_pending_connect_bad_port_and_invalid_inputs() {
        let _guard = serial();
        let r = current_reactor();
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, std::ptr::null(), 80) },
            -1
        );
        assert!(matches!(pending_row(r, handle), Some(None)));
        let bogus = pack_ref(r.id, 999_999);
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(bogus, alloc_str("127.0.0.1"), 80) },
            -1
        );
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("localhost"), -1) },
            0
        );
        wait_pending_settled(r, handle);
        assert_eq!(net_error_text(handle), "invalid port `-1`");
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("127.0.0.1"), 80) },
            -1
        );
        let handle2 = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle2, alloc_str("localhost"), 70_000) },
            0
        );
        wait_pending_settled(r, handle2);
        assert_eq!(net_error_text(handle2), "invalid port `70000`");
    }

    #[cfg(unix)]
    #[test]
    fn perform_pending_connect_cancel_before_job_settles_minus4() {
        let _guard = serial();
        let r = current_reactor();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i64;
        let handle = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(unsafe { __rnx_reactor_bind_connect(handle, 977_601) }, 0);
        let queued_slot = {
            let queue = r.inner.queue.lock().unwrap();
            queue
                .by_handle
                .get(&handle)
                .and_then(|q| q.front())
                .map(|req| req.slot.clone())
                .expect("connect request was not queued")
        };
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_601) }, 0);
        assert_eq!(queued_slot.result_peek(), -4);
        assert!(matches!(pending_row(r, handle), Some(None)));
        assert_eq!(
            unsafe { __rnx_reactor_perform_pending_connect(handle, alloc_str("localhost"), port) },
            0
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let landed = {
                let conn = r.inner.conn.lock().unwrap();
                conn.table.contains_key(&handle)
            };
            if landed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "perform job never landed its socket after cancel"
            );
            poll_inline(Some(Duration::ZERO));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(queued_slot.result_peek(), -4);
        assert_eq!(bounded_connect_wait(handle), 0);
        assert_eq!(net_take_error(handle), 0);
        let (_server, _) = listener.accept().unwrap();
        assert_eq!(net_close(handle), 0);
    }

    fn queued_slot_for(r: &Reactor, handle: i64) -> Option<std::sync::Arc<OpSlot>> {
        let queue = r.inner.queue.lock().unwrap();
        if let Some(front) = queue.by_handle.get(&handle).and_then(|q| q.front()) {
            return Some(front.slot.clone());
        }
        queue
            .waiting
            .get(&handle)
            .and_then(|q| q.first())
            .map(|req| req.slot.clone())
    }

    fn grab_queued_slot(r: &Reactor, handle: i64) -> std::sync::Arc<OpSlot> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(slot) = queued_slot_for(r, handle) {
                return slot;
            }
            assert!(Instant::now() < deadline, "queued slot never appeared");
            std::thread::yield_now();
        }
    }

    fn queued_total(r: &Reactor) -> usize {
        let queue = r.inner.queue.lock().unwrap();
        queue.by_handle.values().map(|q| q.len()).sum::<usize>()
            + queue.waiting.values().map(|q| q.len()).sum::<usize>()
            + queue.parked_accepts.values().map(|q| q.len()).sum::<usize>()
    }

    fn wait_queue_empty(r: &Reactor) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while queued_total(r) > 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn bounded_park<F>(f: F) -> i64
    where
        F: FnOnce() -> i64 + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(15))
            .expect("parked submit exceeded bounded wait")
    }

    #[test]
    fn enqueue_bound_recv_buf_lands_in_caller_buffer() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        let buf_addr = buf as usize as i64;
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                1,
                handle,
                8,
                std::ptr::null(),
                0,
                buf_addr,
                4,
                8,
                -1,
                977_701,
            )
        };
        assert_eq!(rc, 0);
        let slot = grab_queued_slot(reactor_for_ref(handle), handle);
        server.write_all(b"hello").unwrap();
        assert!(wait_done(&slot, Duration::from_secs(10)), "recv_buf op did not complete");
        assert_eq!(slot.result_peek(), 5);
        assert_eq!(&bytes_state(buf).data[4..9], b"hello");
        assert_eq!(&bytes_state(buf).data[0..4], &[0, 0, 0, 0]);
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                1,
                handle,
                99,
                std::ptr::null(),
                0,
                buf_addr,
                12,
                99,
                -1,
                0,
            )
        };
        assert_eq!(rc, 0);
        server.write_all(b"x").unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if net_error_text(handle) == "recv failed: byte buffer out of bounds" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(net_error_text(handle), "");
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn enqueue_bound_payload_copied_at_submit() {
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        server.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut payload = vec![65u8, 66, 67];
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                2,
                handle,
                0,
                payload.as_ptr(),
                3,
                0,
                0,
                0,
                -1,
                977_702,
            )
        };
        assert_eq!(rc, 0);
        payload[0] = 88;
        payload[1] = 89;
        payload[2] = 90;
        let mut got = [0u8; 3];
        server.read_exact(&mut got).unwrap();
        assert_eq!(got, [65, 66, 67]);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn enqueue_bound_read_and_connect_settle() {
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                0,
                handle,
                0,
                std::ptr::null(),
                0,
                0,
                0,
                0,
                -1,
                977_703,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(bounded_connect_wait(handle), 0);
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                1,
                handle,
                16,
                std::ptr::null(),
                0,
                0,
                0,
                0,
                -1,
                977_704,
            )
        };
        assert_eq!(rc, 0);
        let slot = grab_queued_slot(reactor_for_ref(handle), handle);
        server.write_all(b"hi").unwrap();
        assert!(wait_done(&slot, Duration::from_secs(10)), "plain read never settled");
        assert_eq!(slot.result_peek(), 2);
        assert_eq!(net_recv_get(handle, 0), 104);
        assert_eq!(net_recv_get(handle, 1), 105);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn enqueue_bound_cancel_settles_minus4_and_skips_read() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        for b in bytes_state(buf).data.iter_mut() {
            *b = 0xAA;
        }
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                1,
                handle,
                8,
                std::ptr::null(),
                0,
                buf as usize as i64,
                0,
                8,
                -1,
                977_705,
            )
        };
        assert_eq!(rc, 0);
        let slot = grab_queued_slot(reactor_for_ref(handle), handle);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_705) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(0) }, -1);
        assert_eq!(slot.result_peek(), -4);
        assert!(slot.is_cancelled());
        server.write_all(b"hello").unwrap();
        assert!(wait_queue_empty(reactor_for_ref(handle)), "cancelled op never drained");
        assert_eq!(&bytes_state(buf).data[0..8], &[0xAA; 8]);
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn enqueue_bound_deadline_expires_minus3() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl};
        let _guard = serial();
        let (_server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let buf = bytes_alloc_impl(16);
        let rc = unsafe {
            __rnx_reactor_enqueue_bound(
                1,
                handle,
                8,
                std::ptr::null(),
                0,
                buf as usize as i64,
                0,
                8,
                50,
                977_706,
            )
        };
        assert_eq!(rc, 0);
        let slot = queued_slot_for(reactor_for_ref(handle), handle);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if net_error_text(handle) == "recv failed: timed out" {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(net_error_text(handle), "");
        if let Some(slot) = slot {
            assert!(wait_done(&slot, Duration::from_secs(10)));
            assert_eq!(slot.result_peek(), -3);
        }
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn enqueue_exports_reject_invalid_inputs_without_allocating() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl};
        let _guard = serial();
        let (_server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        let r = reactor_for_ref(handle);
        assert!(wait_queue_empty(r), "queue not empty at matrix start");
        let handles_before = r.inner.next_handle.load(Ordering::Relaxed);
        let slots_before = r.inner.next_slot.load(Ordering::Relaxed);
        let one = [7u8; 1];
        for op in [99i64, 3, 5, 7, -1] {
            assert_eq!(
                unsafe {
                    __rnx_reactor_enqueue_bound(
                        op,
                        handle,
                        0,
                        std::ptr::null(),
                        0,
                        0,
                        0,
                        0,
                        -1,
                        977_707,
                    )
                },
                -1,
                "op {op}"
            );
            assert_eq!(
                unsafe { __rnx_reactor_submit_park(op, handle, 0, std::ptr::null(), 0) },
                -1,
                "park op {op}"
            );
        }
        assert_eq!(
            unsafe {
                __rnx_reactor_enqueue_bound(2, handle, 0, std::ptr::null(), 3, 0, 0, 0, -1, 0)
            },
            -1
        );
        assert_eq!(
            unsafe {
                __rnx_reactor_enqueue_bound(2, handle, 0, one.as_ptr(), -1, 0, 0, 0, -1, 0)
            },
            -1
        );
        assert_eq!(
            unsafe { __rnx_reactor_submit_park(2, handle, 0, std::ptr::null(), 1) },
            -1
        );
        assert_eq!(
            unsafe { __rnx_reactor_submit_park(2, handle, 0, one.as_ptr(), -2) },
            -1
        );
        assert_eq!(unsafe { __rnx_reactor_bind_existing(2, handle, 977_707) }, -1);
        assert_eq!(unsafe { __rnx_reactor_bind_existing(-1, handle, 977_707) }, -1);
        let bogus_slot = pack_ref(r.id, 999_999);
        assert_eq!(unsafe { __rnx_reactor_bind_existing(0, bogus_slot, 977_707) }, -1);
        assert_eq!(unsafe { __rnx_reactor_bind_existing(1, bogus_slot, 977_707) }, -1);
        let buf = bytes_alloc_impl(4);
        let buf_addr = buf as usize as i64;
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, 0, 0, 1) }, -1);
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, -1, 1) }, -1);
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 0, -1) }, -1);
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 3, 2) }, -1);
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 9, 0) }, -1);
        assert_eq!(net_error_text(-1), "send failed: byte buffer out of bounds");
        assert_eq!(net_error_text(-1), "");
        assert_eq!(r.inner.next_handle.load(Ordering::Relaxed), handles_before);
        assert_eq!(r.inner.next_slot.load(Ordering::Relaxed), slots_before);
        assert_eq!(queued_total(r), 0);
        {
            let conn = r.inner.conn.lock().unwrap();
            assert!(conn.deadline_ops.is_empty());
        }
        let bogus = pack_ref(r.id, 999_998);
        assert_eq!(
            unsafe {
                __rnx_reactor_enqueue_bound(1, bogus, 8, std::ptr::null(), 0, 0, 0, 0, -1, 0)
            },
            0
        );
        assert!(wait_queue_empty(r), "bogus-handle op never drained");
        assert_eq!(r.inner.next_handle.load(Ordering::Relaxed), handles_before);
        assert_eq!(r.inner.next_slot.load(Ordering::Relaxed), slots_before);
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn submit_park_settles_via_readiness_and_write() {
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(bounded_park(move || net_connect_wait(handle)), 0);
        let parked_handle = handle;
        let server_handle = handle;
        let reader = std::thread::spawn(move || {
            unsafe { __rnx_reactor_submit_park(1, parked_handle, 16, std::ptr::null(), 0) }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(reader.join().unwrap_or(-99));
        });
        server.write_all(b"ok").unwrap();
        let read_result = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("parked read exceeded bounded wait");
        assert_eq!(read_result, 2);
        assert_eq!(net_recv_get(server_handle, 0), 111);
        assert_eq!(net_recv_get(server_handle, 1), 107);
        server.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let payload = vec![90u8];
        let write_result = bounded_park(move || unsafe {
            __rnx_reactor_submit_park(2, handle, 0, payload.as_ptr(), 1)
        });
        assert_eq!(write_result, 1);
        let mut got = [0u8; 1];
        server.read_exact(&mut got).unwrap();
        assert_eq!(got, [90]);
        let zero_result = bounded_park(move || unsafe {
            __rnx_reactor_submit_park(2, handle, 0, std::ptr::null(), 0)
        });
        assert_eq!(zero_result, 0);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn direct_send_buf_writes_bounds_and_would_block() {
        use crate::native::collections::{bytes_alloc_impl, bytes_free_impl, bytes_state};
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        server.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let buf = bytes_alloc_impl(8);
        bytes_state(buf).data[..5].copy_from_slice(b"hello");
        let buf_addr = buf as usize as i64;
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 0, 5) }, 5);
        let mut got = [0u8; 5];
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 8, 0) }, 0);
        assert_eq!(unsafe { __rnx_reactor_direct_send_buf(handle, buf_addr, 0, 0) }, 0);
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let r = reactor_for_ref(handle);
            let entry_arc = table_entry(&r.inner, handle).unwrap();
            let entry = entry_arc.lock().unwrap();
            let stream = lock_stream(&entry);
            let value: libc::c_int = 4096;
            let rc = unsafe {
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    &value as *const libc::c_int as *const libc::c_void,
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
            assert_eq!(rc, 0);
            drop(stream);
            drop(entry);
            let big = bytes_alloc_impl(1400);
            for (i, b) in bytes_state(big).data.iter_mut().enumerate() {
                *b = (i % 251) as u8;
            }
            let big_addr = big as usize as i64;
            let mut segments: Vec<usize> = Vec::new();
            let mut blocked = false;
            for _ in 0..5000 {
                let n = unsafe { __rnx_reactor_direct_send_buf(handle, big_addr, 0, 1400) };
                if n == -2 {
                    blocked = true;
                    break;
                }
                assert!(n > 0 && n <= 1400, "written={n}");
                segments.push(n as usize);
            }
            assert!(blocked, "direct send never returned WouldBlock");
            assert!(!segments.is_empty());
            let total: usize = segments.iter().sum();
            let mut drained = vec![0u8; total];
            server.read_exact(&mut drained).unwrap();
            let mut pos = 0usize;
            for seg in &segments {
                for j in 0..*seg {
                    assert_eq!(drained[pos + j], (j % 251) as u8, "byte {} mismatch", pos + j);
                }
                pos += seg;
            }
            bytes_free_impl(big);
        }
        bytes_free_impl(buf);
        assert_eq!(net_close(handle), 0);
    }

    #[test]
    fn bind_existing_dns_and_parked_slot_settle_and_cancel() {
        let _guard = serial();
        let slot = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_reactor_bind_existing(0, slot, 977_801) }, 0);
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_wait(slot), 0);
        assert_eq!(dns_lookup_get(slot), "127.0.0.1");
        let slot2 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_reactor_bind_existing(0, slot2, 977_802) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_802) }, 0);
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot2, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_wait(slot2), -4);
        assert_eq!(dns_lookup_get(slot2), "127.0.0.1");
        let slot3 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(bind_dns_impl(slot3, 977_805), 0);
        assert_eq!(bind_dns_impl(-1, 977_805), -1);
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot3, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_wait(slot3), 0);
        assert_eq!(dns_lookup_get(slot3), "127.0.0.1");
        let lh = net_listener_bind("127.0.0.1", 0);
        assert!(lh > 0);
        let port = net_listener_port(lh);
        let first = net_listener_accept_start(lh);
        assert!(first < 0, "expected parked accept, got {first}");
        let parked_slot = -first;
        assert_eq!(unsafe { __rnx_reactor_bind_existing(1, parked_slot, 977_803) }, 0);
        let ch = net_connect_start("127.0.0.1", port);
        assert!(ch > 0);
        assert_eq!(net_connect_wait(ch), 0);
        let accepted = net_listener_accept_wait(parked_slot);
        assert!(accepted > 0, "accepted={accepted}");
        assert_eq!(net_close(ch), 0);
        assert_eq!(net_close(accepted), 0);
        assert_eq!(net_listener_close(lh), 0);
        let lh2 = net_listener_bind("127.0.0.1", 0);
        assert!(lh2 > 0);
        let first2 = net_listener_accept_start(lh2);
        assert!(first2 < 0, "expected parked accept, got {first2}");
        let parked_slot2 = -first2;
        assert_eq!(unsafe { __rnx_reactor_bind_existing(1, parked_slot2, 977_804) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_804) }, 0);
        assert_eq!(net_listener_accept_wait(parked_slot2), -4);
        assert_eq!(net_listener_close(lh2), 0);
    }

    #[test]
    fn table_getters_preserve_peek_take_and_row_removal() {
        use crate::native::collections::{arr_data, arr_len};
        use std::io::Write as _;
        let _guard = serial();
        let (mut server, handle) = loopback_pair();
        assert_eq!(net_connect_wait(handle), 0);
        assert_eq!(unsafe { __rnx_reactor_table_take_error(handle) }, 0);
        server.write_all(b"hi").unwrap();
        assert_eq!(net_recv_or_wait(handle, 2), 2);
        assert_eq!(unsafe { __rnx_reactor_table_recv_get(handle, 0) }, b'h' as i64);
        assert_eq!(unsafe { __rnx_reactor_table_recv_get(handle, 1) }, b'i' as i64);
        assert_eq!(unsafe { __rnx_reactor_table_recv_get(handle, 2) }, -1);
        assert_eq!(unsafe { __rnx_reactor_table_recv_get(handle, -1) }, -1);
        for n in [2i64, 2, 0, -3] {
            let arr = unsafe { __rnx_reactor_table_recv_array(handle, n) };
            assert!(!arr.is_null());
            let want = if n <= 0 { 0 } else { 2 };
            assert_eq!(arr_len(arr), want);
            if want == 2 {
                let data = arr_data(arr);
                assert_eq!(unsafe { (data as *const i64).read_unaligned() }, b'h' as i64);
                assert_eq!(unsafe { (data.add(8) as *const i64).read_unaligned() }, b'i' as i64);
            }
        }
        let pending = unsafe { __rnx_reactor_pending_start() };
        assert_eq!(
            unsafe { __rnx_reactor_pending_fail(pending, alloc_str("pending boom")) },
            0
        );
        assert_eq!(
            native_str(unsafe { __rnx_reactor_table_error_text(pending) }),
            "pending boom"
        );
        assert_eq!(native_str(unsafe { __rnx_reactor_table_error_text(pending) }), "");
        assert_eq!(unsafe { __rnx_reactor_note_error(alloc_str("last boom")) }, 0);
        assert_eq!(native_str(unsafe { __rnx_reactor_table_error_text(-1) }), "last boom");
        assert_eq!(native_str(unsafe { __rnx_reactor_table_error_text(-1) }), "");
        let lh = net_listener_bind("127.0.0.1", 0);
        assert!(lh > 0);
        let port = unsafe { __rnx_reactor_table_listener_port(lh) };
        assert!(port > 0);
        assert_eq!(port, net_listener_port(lh));
        assert_eq!(unsafe { __rnx_reactor_table_close(handle) }, 0);
        assert_eq!(unsafe { __rnx_reactor_table_close(handle) }, -1);
        assert_eq!(unsafe { __rnx_reactor_table_recv_get(handle, 0) }, -1);
        assert_eq!(unsafe { __rnx_reactor_table_listener_close(lh) }, 0);
        assert_eq!(unsafe { __rnx_reactor_table_listener_close(lh) }, -1);
        assert_eq!(unsafe { __rnx_reactor_table_listener_port(lh) }, -1);
        let slot = dns_lookup_start("127.0.0.1");
        assert_eq!(native_str(unsafe { __rnx_reactor_table_dns_get(slot) }), "127.0.0.1");
        assert_eq!(native_str(unsafe { __rnx_reactor_table_dns_get(slot) }), "");
        let slot2 = dns_lookup_start("127.0.0.1");
        assert_eq!(
            native_str(unsafe { __rnx_reactor_table_dns_error(slot2) }),
            "DNS resolution failed"
        );
        assert_eq!(
            native_str(unsafe { __rnx_reactor_table_dns_error(slot2) }),
            "DNS resolution failed"
        );
        let slot3 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot3, std::ptr::null(), alloc_str("dns boom")) },
            0
        );
        assert_eq!(native_str(unsafe { __rnx_reactor_table_dns_error(slot3) }), "dns boom");
        assert_eq!(
            native_str(unsafe { __rnx_reactor_table_dns_error(slot3) }),
            "DNS resolution failed"
        );
    }

    #[test]
    fn park_existing_accept_and_dns_settle_and_cancel() {
        let _guard = serial();
        for bad in [0i64, 1, -1, -7] {
            assert_eq!(unsafe { __rnx_reactor_park_accept(bad) }, -1, "accept {bad}");
        }
        assert_eq!(unsafe { __rnx_reactor_park_dns(-1) }, -1);
        let r = current_reactor();
        let bogus = pack_ref(r.id, 999_997);
        assert_eq!(unsafe { __rnx_reactor_park_accept(bogus) }, -1);
        assert_eq!(unsafe { __rnx_reactor_park_dns(bogus) }, -1);
        let slot = dns_lookup_start("127.0.0.1");
        assert_eq!(unsafe { __rnx_reactor_park_dns(slot) }, 0);
        assert_eq!(dns_lookup_get(slot), "127.0.0.1");
        let slot2 = unsafe { __rnx_dns_entry_start() };
        let parked_dns = std::thread::spawn(move || unsafe { __rnx_reactor_park_dns(slot2) });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot2, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(parked_dns.join().unwrap(), 0);
        assert_eq!(dns_lookup_get(slot2), "127.0.0.1");
        let slot3 = unsafe { __rnx_dns_entry_start() };
        assert_eq!(unsafe { __rnx_reactor_bind_existing(0, slot3, 977_901) }, 0);
        let cancelled_dns = std::thread::spawn(move || unsafe { __rnx_reactor_park_dns(slot3) });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_901) }, 0);
        assert_eq!(cancelled_dns.join().unwrap(), -4);
        assert_eq!(
            unsafe { __rnx_dns_entry_complete(slot3, alloc_str("127.0.0.1"), std::ptr::null()) },
            0
        );
        assert_eq!(dns_lookup_get(slot3), "127.0.0.1");
        let lh = net_listener_bind("127.0.0.1", 0);
        assert!(lh > 0);
        let port = net_listener_port(lh);
        let first = net_listener_accept_start(lh);
        assert!(first < 0, "expected parked accept, got {first}");
        let parked_slot = -first;
        let parked_accept = std::thread::spawn(move || unsafe { __rnx_reactor_park_accept(parked_slot) });
        std::thread::sleep(Duration::from_millis(100));
        let ch = net_connect_start("127.0.0.1", port);
        assert!(ch > 0);
        assert_eq!(net_connect_wait(ch), 0);
        let accepted = parked_accept.join().unwrap();
        assert!(accepted > 0, "accepted={accepted}");
        assert_eq!(unsafe { __rnx_reactor_park_accept(parked_slot) }, -1);
        assert_eq!(net_close(ch), 0);
        assert_eq!(net_close(accepted), 0);
        assert_eq!(net_listener_close(lh), 0);
        let lh2 = net_listener_bind("127.0.0.1", 0);
        assert!(lh2 > 0);
        let first2 = net_listener_accept_start(lh2);
        assert!(first2 < 0, "expected parked accept, got {first2}");
        let parked_slot2 = -first2;
        assert_eq!(unsafe { __rnx_reactor_bind_existing(1, parked_slot2, 977_902) }, 0);
        assert_eq!(unsafe { __rnx_reactor_cancel_task(977_902) }, 0);
        assert_eq!(unsafe { __rnx_reactor_park_accept(parked_slot2) }, -4);
        assert_eq!(net_listener_close(lh2), 0);
        let lh3 = net_listener_bind("127.0.0.1", 0);
        assert!(lh3 > 0);
        let first3 = net_listener_accept_start(lh3);
        assert!(first3 < 0, "expected parked accept, got {first3}");
        let parked_slot3 = -first3;
        let closed_accept = std::thread::spawn(move || unsafe { __rnx_reactor_park_accept(parked_slot3) });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(net_listener_close(lh3), 0);
        assert_eq!(closed_accept.join().unwrap(), -1);
    }
}
