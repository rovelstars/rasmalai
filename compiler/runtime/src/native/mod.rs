#![cfg_attr(feature = "freestanding", no_std)]
#[cfg(feature = "freestanding")]
extern crate alloc;
#[cfg(feature = "freestanding")]
pub mod freestanding_stub;
#[cfg(feature = "freestanding")]
pub use freestanding_stub::{
    dev, error, export, fs, futures, guard, io, json_scanner, json_tape, math,
    net, pretty, reactor, regex, scheduler, sync,
};
#[cfg(all(
    not(target_arch = "wasm32"),
    not(reactor_stub),
    not(feature = "freestanding")
))]
#[path = "../reactor.rs"]
pub mod reactor;
#[cfg(all(
    any(target_arch = "wasm32", reactor_stub),
    not(feature = "freestanding")
))]
#[path = "../reactor_wasm.rs"]
pub mod reactor;
#[cfg(any(
    target_arch = "wasm32",
    reactor_stub,
    feature = "freestanding"
))]
pub use reactor::{
    __rnx_future_cancel, __rnx_future_poll, __rnx_future_start, __rnx_sched_after,
    __rnx_sched_cancel, __rnx_sched_drain, __rnx_sched_poke, __rnx_sched_register,
    __rnx_sched_register3, __rnx_sched_signal, __rnx_sched_wait_activity,
    __rnx_sched_signal_error, rnx_async_reject, rnx_error_backtrace, rnx_error_frame_count,
    rnx_error_ingest, rnx_error_kind, rnx_error_location, rnx_error_message, rnx_error_origin,
    rnx_error_record_release, rnx_error_take_last,
};
#[cfg(not(feature = "freestanding"))]
#[path = "../scheduler.rs"]
pub mod scheduler;
#[cfg(all(
    not(target_arch = "wasm32"),
    not(reactor_stub),
    not(feature = "freestanding")
))]
pub mod futures;
#[cfg(all(
    not(target_arch = "wasm32"),
    not(reactor_stub),
    not(feature = "freestanding")
))]
pub mod error;
#[cfg(not(feature = "freestanding"))]
#[path = "../json_scanner.rs"]
pub mod json_scanner;
#[cfg(not(feature = "freestanding"))]
#[path = "../json_tape.rs"]
pub mod json_tape;
#[cfg(not(feature = "freestanding"))]
#[path = "../guard.rs"]
pub mod guard;
#[macro_use]
mod common;
pub mod string;
#[cfg(not(feature = "freestanding"))]
pub mod sync;
pub mod collections;
pub mod interrupt;
#[cfg(not(feature = "freestanding"))]
pub mod pretty;
#[cfg(not(feature = "freestanding"))]
pub mod io;
#[cfg(not(feature = "freestanding"))]
pub mod fs;
#[cfg(not(feature = "freestanding"))]
pub mod net;
#[cfg(not(feature = "freestanding"))]
pub mod math;
pub mod crypto;
#[cfg(all(not(reactor_stub), not(feature = "freestanding")))]
pub mod regex;
#[cfg(not(feature = "freestanding"))]
pub mod export;
#[cfg(not(feature = "freestanding"))]
pub mod dev;

pub use common::*;
pub use string::*;
pub use sync::*;
pub use collections::*;
pub use pretty::*;
pub use io::*;
pub use fs::*;
pub use net::*;
pub use math::*;
pub use crypto::*;
#[cfg(not(reactor_stub))]
pub use regex::*;
pub use export::*;
pub use dev::*;
pub use scheduler::*;
#[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
pub use futures::*;
#[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
pub use error::*;
