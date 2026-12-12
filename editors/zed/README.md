# Rasmalai in Zed

The extension in this directory provides the Rasmalai language, the
tree-sitter grammar, and an icon theme. The language config in
`languages/rasmalai/config.toml` matches `.rnx` files plus the
`Project.config` and `Project.deplock` filenames, so all three get
Rasmalai highlighting and the `rnx lsp` language server.

## Icons

`icon_themes/rasmalai.json` follows the schema at
`https://zed.dev/schema/icon_themes/v0.3.0.json`. Zed picks up icon
themes from the `icon_themes/` directory of an extension automatically;
`extension.toml` needs no icon entry for this. The two SVG files in
`icons/` are copies of the VS Code ones in `../vscode/icons/`, because
each extension ships its own assets.

Mappings:

- extension `rnx` goes to `icons/rasmalai.svg`
- filenames `Project.config` and `Project.deplock` (the `file_stems`
  table) go to `icons/rasmalai-config.svg`

An icon theme is opt-in in Zed. After installing the extension, run the
`icon theme selector: toggle` action and pick `Rasmalai` (dark) or
`Rasmalai Light`. Files the theme does not map keep using the default
Zed icons, so selecting this theme does not blank out other file types.

Until the theme is selected, `.rnx`, `Project.config`, and
`Project.deplock` files show the default Zed file icon. Highlighting
and the language server work either way.
