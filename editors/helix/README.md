# Rasmalai in Helix

Copy the entries from `languages.toml` in this directory into your
Helix language config (`~/.config/helix/languages.toml`, or
`%AppData%\helix\languages.toml` on Windows). The `file-types` list
covers the `rnx` extension plus the `Project.config` and
`Project.deplock` filenames, so all three open as Rasmalai with the
`rnx lsp` language server attached.

## Icons

Stable Helix has no file icon system. The icon configuration pages in
the Helix book (configuration and editor pages, checked against the
master branch docs) have no icon settings, and the two upstream pull
requests that add file icons are still open and unmerged:

- https://github.com/helix-editor/helix/pull/2869
- https://github.com/helix-editor/helix/pull/12369

So there is no verified icon format to ship in this repo, and a
language definition cannot register icons on its own. Until one of
those lands, `.rnx`, `Project.config`, and `Project.deplock` show
without a special icon in Helix. Highlighting and the language server
work either way.
