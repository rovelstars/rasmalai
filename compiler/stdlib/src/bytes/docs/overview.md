---
title: Byte buffers
description: Fixed-size byte buffers with explicit byte order for integers, floats, and text.
section: Overview
order: 0
---

# Byte buffers

`ByteBuffer` is a fixed-size block of bytes with typed, endian-aware reads and writes at explicit offsets. Reach for it when binary data moves through a file, a frame, or a C call; text stays in `String`.

## Creating a buffer

`allocate(capacity)` makes zero-filled space, `fromString` sizes a buffer to the UTF-8 bytes of a string, and `fromArray` takes byte values (low 8 bits each). The size never changes afterwards, so `length()` always equals `capacity()` and the address from `address()` stays put.

```rnx
import { ByteBuffer } from "@std/bytes";

println!(ByteBuffer.allocate(4).length());
println!(ByteBuffer.fromString("hi").length());
println!(ByteBuffer.fromArray([0, 127, 255]).length());
```

That prints `4`, `2`, and `3`. Out-of-range access stops the program with `byte buffer out of bounds`; there is no error value to check.

## Lanes and byte order

The accessors cover 8, 16, 32, and 64-bit integers and 32 and 64-bit floats, with an `LE` or `BE` suffix where the width has more than one byte. Signed readers sign-extend, unsigned readers zero-extend, and writes keep only the low bits, so the reader you pick decides how a stored byte is interpreted later.

```rnx
import { ByteBuffer } from "@std/bytes";

let frame = ByteBuffer.allocate(8);
frame.writeUInt16BE(0, 0x1234);
frame.writeInt32LE(2, -2);
println!(frame.readUInt16BE(0), frame.readInt32LE(2));
```

That prints `4660 -2`. See [Byte order](guides/byte-order) for what a mismatched reader does to a field.

## Packed views

`UInt8View`, `UInt16View`, `UInt32View`, `UInt64View`, `Float32View`, and `Float64View` present a buffer as an array of elements, one element per lane width, in little-endian order. `length()` counts elements; `get`/`set` take an element index. A view keeps its buffer alive, which is also how generated Rust wrappers receive slices.

```rnx
import { ByteBuffer, UInt8View } from "@std/bytes";

let buffer = ByteBuffer.fromArray([1, 2, 3]);
let bytes = UInt8View.wrap(buffer);
println!(bytes.length(), bytes.get(1));
bytes.set(2, 9);
println!(buffer.readUInt8(2));
```

That prints `3 2` and then `9`. For lane widths, text, slicing, and copying ranges, see [Reading and writing lanes](guides/reading-and-writing).
