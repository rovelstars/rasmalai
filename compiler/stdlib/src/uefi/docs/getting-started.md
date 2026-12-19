---
title: "Getting started with @std/uefi"
description: Build a first UEFI application, boot it under qemu with OVMF, and read its output.
section: Getting started
order: 10
---

# Getting started with @std/uefi

`@std/uefi` is the prelude for `x86_64-unknown-uefi`: the foundation catalog and `Date` are ambient, and `println!` is already in scope with no import. There is no `@std/io`, `@std/fs`, or `@std/process` underneath: text goes to the firmware console (ConOut) and mirrors to the serial port. An explicit `import { println } from "@std/uefi"` is not accepted on this target.

## Hello from firmware

A UEFI application returns an integer from `Main`. A zero return maps to `EFI_SUCCESS`; any non-zero return maps to `EFI_ABORTED`, and the firmware returns to the boot manager.

```rnx
fn Main(): Int {
    println!("hello from uefi");
    return 0;
}
```

Build with the UEFI target (the pack supplies the runtime archive):

```sh
rnx sysroot add x86_64-unknown-uefi
rnx build --target x86_64-unknown-uefi --release
```

The artifact is a PE32+ image with subsystem 10. Put it at `EFI/BOOT/BOOTX64.EFI` in a FAT image directory named `esp`, then boot it under qemu with OVMF:

```sh
qemu-system-x86_64 -machine q35 -m 256 -bios /usr/share/edk2/x64/OVMF.4m.fd \
  -drive format=raw,file=fat:rw:esp -display none -serial stdio -no-reboot
```

The serial capture prints one line; the same line appears on the firmware console:

```text
hello from uefi
```

## printLine and printText

`println!` joins its arguments with one space and ends the line. For a string you already have, `printLine(s)` adds the newline and `printText(s)` does not:

```rnx
fn Main(): Int {
    let name = "uefi";
    print!("booting ");
    println!("hello " + name);
    println!("bye");
    return 0;
}
```

```text
booting hello uefi
bye
```

`uefi_println!` is `println!` under a distinct name for files shared with host code. `Int`, `Bool`, `Float`, and `String` render as on the host; other values render as a placeholder, so print scalar fields. [Console output](guides/console) covers all four calls.
