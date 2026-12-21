# Settings example

A runnable Settings screen built from the `@std/ui` showcase layout. Every
control is wired to a `SettingsState` in `settings.rnx`: the Brightness slider
updates its percent readout and the progress bar, typing in the name field
updates the greeting line, Reduce motion zeroes the theme motion scale used by
the Saved transition, and the System/Light/Dark checkboxes act as a radio
group that switches the app theme live (System follows dark for now). Save
shows a Saved status line. Cancel restores the initial values.

Run the window from this directory:

```sh
RNX_VENDOR_DIR="<repo>/compiler/stdlib/src" <repo>/target/ci-test/rnx build
RNX_VENDOR_DIR="<repo>/compiler/stdlib/src" <repo>/target/ci-test/rnx run
```

`rnx run` needs a display. The headless interaction test in `tests/` drives
the same view through `Driver` with no window and writes screenshots to
`/tmp/opencode/settings-dark.png` and `/tmp/opencode/settings-light.png`:

```sh
RNX_VENDOR_DIR="<repo>/compiler/stdlib/src" <repo>/target/ci-test/rnx run tests/src/interactive.rnx
```
