# @std/hardware

Interrupt registration and low-level instruction helpers for freestanding targets.

<!-- rnx-example: host-example freestanding target only; needs a none target with the hardware capability -->
```rnx
import { Interrupts } from "@std/hardware";
import { Irq } from "@std/hardware/asm/x86_64";

fn onTimer(): Void {}

fn Main(): Int {
    if Interrupts.register(Irq.Timer0, onTimer) {
        Interrupts.enable();
    }
    return 0;
}
```

This builds only for a target whose descriptor provides the `hardware` capability, such as `x86_64-unknown-none`. Read the [overview](/docs/@std/hardware/overview) or open the [API reference](/docs/@std/hardware/api).
