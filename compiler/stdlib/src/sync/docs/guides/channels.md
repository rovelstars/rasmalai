---
title: Channels
description: Pass values between threads with an unbounded FIFO queue.
section: Channels
order: 40
---

# Channels

`Channel` is an unbounded first-in-first-out queue shared through a registry id, for when one thread produces work and another consumes it in order.

## `send`, `recv`, and `tryRecv`

`send` never blocks, whatever the queue length. `recv` parks while the queue is empty. `tryRecv` is the polling form and returns `-1` when nothing is queued, so it suits integer messages; use `recv` for strings, objects, and arrays:

```rnx
import { Channel } from "@std/sync";

let jobs = Channel.byId(9);
jobs.send(7);
jobs.send(8);
println!("queued:", jobs.len());
println!("took:", jobs.tryRecv());
println!("next:", jobs.recv());
println!("empty:", jobs.tryRecv());
```

This prints `queued: 2`, `took: 7`, `next: 8`, and `empty: -1`. Values come out in the order they went in. The `len()` count is advisory: another thread may enqueue or dequeue right after the read.

## Sending heap values across threads

`send` takes an `Any` and `recv` hands it back as an `Any`; narrow the result with an `is` check before using it. Heap payloads are retained for the receiver, so a string sent across threads stays valid:

```rnx
import { Channel, Thread } from "@std/sync";

fn produce(): Int {
    let outbox = Channel.byId(31);
    outbox.send("payload");
    return 1;
}

let inbox = Channel.byId(31);
let worker = Thread.spawn(produce);
let message = inbox.recv();
if message is String {
    println!("message:", message);
}
let result = worker.join();
println!("worker:", result.unwrapOr(0));
```

This prints `message: payload`, then `worker: 1`. Start the worker before receiving: a `recv` with nothing queued parks until a send arrives, and a worker that never sends leaves it parked.

## `close` and backpressure

`close` releases whatever is queued and leaves the id registered, so a later `send` on the same handle works again. It does not wake a thread parked in `recv`, so treat it as freeing buffered values, not as a shutdown signal. The queue also grows without bound, so a fast producer can use memory until drained: size the work or add backpressure when the producer can run far ahead.
