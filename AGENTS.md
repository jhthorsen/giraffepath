# Project instructions

## Project overview

- GiraffePath is a Rust 2024 web application providing a file browser and WebDAV server over SSH/SFTP, with OIDC authentication.
- Rust source lives in `src/`, HTML templates in `templates/`, and static assets in `static/`.

## Setup and validation

- Build with `cargo build --edition 2024` and run tests with `cargo test --edition 2024`.
- After Rust changes, run `cargo fmt --edition 2024` and `cargo clippy --all-targets --edition 2024`.
- The application loads `.env` files. Set `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_DISCOVERY_URL`, and `OIDC_REDIRECT_URL` to run it.
- `HOST` defaults to `127.0.0.1`, `PORT` defaults to `3000`, and `GIRAFFEPATH_DATA_DIR` defaults to `local/giraffepath`.

## SFTP model boundaries

- Keep remote filesystem operations in `src/models/sftp.rs`.
- Keep the resolved remote home directory internal to the SFTP model. Do not expose it through `SshCommander` or use a guessed home path.

## Batsignal.js frontend conventions

- Every element using an `on:*` handler must also have `on:load`; batsignal initializes and binds handlers only for elements with `on:load`.
- Use `on:load="..."` for per-element setup and `on:destroy` to clean up resources not managed by batsignal. Prefer `ctx.listen(target, event, callback)` for listeners outside the element so they are removed with its lifecycle.
- Add custom behavior as an inert `<script type="text/plain" data-batsignal-plugin="name">` containing a plugin object expression. Put plugin scripts before the batsignal script for initial setup; implement `init(el, ctx)` for matching initialized elements. Do not expect a public batsignal `init` method; use `ctx.init(root)` for newly created DOM that needs initialization.
- In attribute handlers, `ctx.fetch(url, options)` is batsignal’s fetch helper. It injects configured fetch headers and dispatches response events; HTML responses patch the document, so use a non-HTML response (such as 204) when the client will update or reload the page itself.

## Rust validation

- Order public functions (including restricted `pub(...)` functions) before private functions, alphabetically by name within each group. Apply the same ordering within `impl` blocks and test modules; keep attributes and documentation attached to their functions.
- After Rust changes, run `cargo fmt --edition 2024` and `cargo clippy --all-targets --edition 2024`.
