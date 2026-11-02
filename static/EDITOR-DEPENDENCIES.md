# Text editor dependencies

These MIT-licensed files are vendored unchanged and served locally. No Node.js,
package installation, bundler, or runtime CDN access is required.

- CodeJar **5.0.0**: `https://cdn.jsdelivr.net/npm/codejar@5.0.0/dist/codejar.min.js`
  → `codejar@5.0.0.js`. License: `codejar.LICENSE`.
- Prism **1.30.0**: `https://cdn.jsdelivr.net/npm/prismjs@1.30.0/components/prism-NAME.min.js`
  → `prism-NAME@1.30.0.js`. License: `prism.LICENSE`.

Included Prism components: core, markup, css, clike, javascript, rust, markdown,
json, yaml, toml, bash, python, go, sql, typescript, lua, perl.

`templates/blob/editor.js` (`ext2lang`) loads only the selected language and its dependencies.
No Prism plugins or all-language bundle are included. Line numbers come from
`textPainter` in `templates/blob/editor.js`, not a dependency.

To update, download the pinned upstream files, retain their licenses, update the
versioned paths in `templates/blob/editor.js` and `src/handlers/static_files.rs`, and run
`node --test tests/*.test.cjs`, `cargo test`, and `cargo clippy --all-targets`.
