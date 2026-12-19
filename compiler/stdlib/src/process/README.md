# @std/process

`Process.run` starts a command, waits for it, and captures both output streams with the exit code. Reach for `spawn` when the parent must write, read, poll, or kill while the child runs.

```rnx
import { Process } from "@std/process";

let out = Process.run("echo", ["hello"]);
println!(out.exitCode);
println!(out.stdoutText());
println!(out.stderrText().length());
```

Read the [overview](/docs/@std/process/overview) or open the [API reference](/docs/@std/process/api).
