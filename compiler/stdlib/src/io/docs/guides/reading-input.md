---
title: Reading input
description: Read a line with a prompt, read all of stdin, and switch the terminal to raw mode.
section: Input
order: 30
---

# Reading input

Reading from stdin comes in three shapes: one line behind a prompt, everything to end of input, and single key presses in raw mode.

```rnx
import io from "@std/io";

let name = io.readLine("name: ");
println!(name.unwrapOr("(no input)"));
```

`readLine(prompt)` writes the prompt to stdout with no newline, reads until a newline or end of input, and strips the trailing newline. A carriage return before it is stripped too, so CRLF input reads cleanly. The prompt defaults to `""`, so `io.readLine()` reads without printing anything. The call reads one byte at a time, which is why a second `readLine` does not lose bytes that arrived after the first newline.

The result is `Result<String, String>`. `Err` means stdin is not available, a read failed, or no bytes were read before end of input.

## Reading everything

`io.read()` reads from stdin to end of input and returns `Ok(text)` or `Err(message)`.

```rnx
import io from "@std/io";

let all = io.read();
println!(all.unwrapOr("").length());
```

That prints the character count of the input. When stdin is a pipe, this waits for the writer to close it.

## Terminal checks

`io.isTTY()` returns true when stdin is a terminal, and `width()`/`height()` report the console size with `80`/`24` fallbacks when it cannot be read. Guard interactive behavior with `isTTY()`: pipes, redirected files, and most CI environments are not terminals.

```rnx
import io from "@std/io";

println!(io.isTTY() == true || io.isTTY() == false);
println!(io.width() > 0, io.height() > 0);
```

The second line prints `true true` either way (the fallbacks are positive), so use it for layout, not as a terminal test.

## Raw mode

Raw mode turns off line buffering and echo so a program can react to single key presses. `setRawMode(true)` returns `Ok(true)` on success and `Err(message)` when stdin is not a terminal or the OS call fails. Always turn it off again; the runtime also restores the saved mode when the process exits.

```rnx
import io from "@std/io";
import { ByteBuffer } from "@std/bytes";

let raw = io.setRawMode(true);
if raw.isOk() {
    let tty = io.stdin();
    let buf = ByteBuffer.allocate(1);
    tty.readBytes(buf, 0, 1);
    tty.close();
    println!(buf.readUInt8(0));
}
io.setRawMode(false);
```

Each `io.stdin()`, `io.stdout()`, or `io.stderr()` call duplicates the descriptor, so closing the handle does not close the process stream. That is why the example can close `tty` and still print afterward.
