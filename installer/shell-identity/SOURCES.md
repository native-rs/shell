# Shell installer component glyph (QA)

- Source: `vendor/native-ui/icons/desktop.svg` (Microsoft Fluent UI, [MIT](../../vendor/native-ui/icons/LICENSE)), already used by the Shell row in Hub. No new brand and no change to the native. Start glyph.
- Neutral transparent 12-frame ICO for Setup/Shell Win32 resources; exactly sized body masks include 52×52 (96 DPI) and 78×78 (144 DPI). Render offline via `scripts/render-shell-identity.py`.
- SDK frame source: [c4f2f3a](https://github.com/native-rs/sdk/commit/c4f2f3a00281db3d3b2c9724faeaada6d8b7f43a). The custom drawing of the real Win32 checkbox is adopted from [52ce4ff](https://github.com/native-rs/sdk/commit/52ce4ffde90170a72133e15d8b8c9ea291d740c9); the original Button and Tab, Space and UI Automation states are kept.
- Shell retains its scoped installer ownership patch. No app behavior, registry policy, login replacement, auto-launch default or release/tag change.
