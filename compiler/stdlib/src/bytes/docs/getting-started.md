---
title: Getting started with @std/bytes
description: Allocate a ByteBuffer and read and write typed lanes at explicit offsets.
section: Getting started
order: 10
---

# Getting started with @std/bytes

`ByteBuffer` is a fixed-size block of bytes with typed reads and writes at explicit offsets. Reach for it when a file, a network frame, or a C call carries binary data and the byte order matters.

Create a buffer with `allocate` for raw space, `fromString` for text, or `fromArray` for a list of byte values. The size is fixed at creation, so `length()` and `capacity()` always report the same number.

```rnx
import { ByteBuffer } from "@std/bytes";

let header = ByteBuffer.allocate(16);
header.writeUInt32BE(0, 0x89504e47);
println!(header.readUInt32BE(0));
```

Run with `rnx run src/main.rnx`; this prints `2303741511`. The `BE` suffix stores the most significant byte first, and reading with the same order returns the value.

## Text in a buffer

`writeString` writes UTF-8 bytes at an offset and returns the byte count, which is what `readString` takes back. The count is bytes, not characters.

```rnx
import { ByteBuffer } from "@std/bytes";

let header = ByteBuffer.allocate(16);
let n = header.writeString(4, "Rasmalai");
println!(n);
println!(header.readString(4, n));
```

That prints `8` and `Rasmalai`. An offset or lane that does not fit stops the program with `byte buffer out of bounds` (see the `@throws`-style notes on each accessor in the API reference).
