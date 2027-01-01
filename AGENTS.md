# Project instructions

## Project overview

- GiraffePath is a Rust 2024 web application providing a file browser and WebDAV server for home directories owned by the Unix user it runs as, with OIDC authentication. A process serves `$GIRAFFEPATH_ROOT/<username>` for every directory there owned by the process user.
- Rust source lives in `src/`, HTML templates in `templates/`, and static assets in `static/`.
- This project is not in production. Backward compatibility is not a concern; change APIs, data formats, routes, and configuration freely without migrations or compatibility shims.
- Commit directly to the `main` branch when asked; do not create a feature branch first. Never push `main` (or any branch) without explicit permission.
- Create git worktrees in `local/worktree/<name>`, which is gitignored, never in `.claude/`: run `git worktree add local/worktree/<name> -b <branch>` and work in that directory. Do not use tools that place worktrees in `.claude/worktrees`, such as Claude Code's `EnterWorktree` with a `name` or agents with `isolation: "worktree"`. Copy `.env` from the main checkout, since it is not in git.

## Setup and validation

- Build with `cargo build --edition 2024` and run tests with `cargo test --edition 2024`.
- After Rust changes, run `cargo fmt --edition 2024` and `cargo clippy --all-targets --edition 2024`.
- Building needs `DATABASE_URL=sqlite:<path>` in `.env` or the environment, for the sqlx macros; create its tables with `contrib/sqlx-schema`.
- The Cargo feature `offline` replaces OIDC (`oidc.rs`, `handlers/auth.rs`) with a sign-in as `$USER` (`offline.rs`, `handlers/auth_offline.rs`). Run the tests and clippy with `--features offline` too after changing authentication, sessions or startup.
- The application loads `.env` files. Set `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_DISCOVERY_URL`, and `OIDC_REDIRECT_URL` to run it.
- `HOST` defaults to `127.0.0.1`, `PORT` defaults to `3000`, `GIRAFFEPATH_DATA_DIR` (sessions) defaults to `~/.local/share/giraffepath`, and `GIRAFFEPATH_ROOT` defaults to `/home`. Each served user's credentials and ACLs live in `$GIRAFFEPATH_ROOT/<username>/.config/giraffepath`.

## Home model boundaries

- Keep filesystem operations on served home directories in `src/models/home/`. Handlers call `app.homes.open(username, connection_id)` with a username from the path that was verified against the session, WebDAV credentials or office grant, then go through `UserHome`, which applies ACLs and protected-path checks before calling `ops.rs` or `streams.rs`.
- Keep the resolved home directory internal to the home model. Do not expose it through `UserHome` or build absolute paths in handlers.
- The data directory (sessions) and each served user's `.config/giraffepath` (credentials, ACLs) and `.cache/giraffepath` (search database and thumbnails, holding the text and images of the user's files) must stay unreachable through the browser and WebDAV, including through symlinks.
- Hidden entries directly in a home (`~/.*`) are denied whatever the ACL says, unless `GIRAFFEPATH_ALLOW_HIDDEN` is set. Check access with `UserHome::can_access`, which also applies the ACL to symlink targets; `Acl::check` alone does not.
- `UserHome` methods that change files must call `notify`, so the search index is updated. Increase `VERSION` in `index.rs` when the schema or text extraction changes; the database is then rebuilt.
- The search database uses sqlx. Use the checked macros (`sqlx::query!` and friends) for fixed SQL; they are checked at build time against the SQLite database of `DATABASE_URL` in `.env`. Its schema is `src/models/home/schema.sql`. After changing it, run `contrib/sqlx-schema` (needs `sqlite3`) to update the tables in that database.
- Only parse documents in the `giraffepath extract` child process, never in the server process.
- Never parse images in the server process. `handlers/preview.rs` sends large images, HEIC, TIFF and camera raw files to an imagor server (`GIRAFFEPATH_IMAGOR_URL`), without the name of the file or the user.

## Request forgery

- `same_origin_middleware` refuses requests from other origins for every route, unless the method is GET, HEAD, OPTIONS or TRACE. Never change files or settings in a GET handler. New forms do not need a CSRF token.

## Testing conventions

- Avoid tests coupled to exact HTML markup, layout, or handler strings; markup changes frequently. Test observable behavior and security properties instead.

## Batsignal.js frontend conventions
- Page-specific styles may remain in inline `<style>` blocks in HTML templates, including `index.html`.
- Put JavaScript implementations in separate files alongside their HTML template, such as `index.js` or `batsignal-plugin-name.js` in the same directory as `index.html`. Short `on:*` attribute handlers may remain inline.
- Include those JavaScript files using `{% include "directory/file.js" %}` inside the template's `<script>` tags, preserving CSP nonces and inert plugin script types where applicable.
- Use underscores in application-defined HTML `id` and form-control `name` values; use hyphens in CSS class names. Preserve names required by external protocols.
- Prefer nested CSS selectors over repeating parent selectors in separate rules.
- Every element using an `on:*` handler must also have `on:load`; batsignal initializes and binds handlers only for elements with `on:load`.
- Use `on:load="..."` for per-element setup and `on:destroy` to clean up resources not managed by batsignal. Prefer `ctx.listen(target, event, callback)` for listeners outside the element so they are removed with its lifecycle.
- Add custom behavior as an inert `<script type="text/plain" data-batsignal-plugin="name">` containing a plugin object expression. Put plugin scripts before the batsignal script for initial setup; implement `init(el, ctx)` for matching initialized elements. Do not expect a public batsignal `init` method; use `ctx.init(root)` for newly created DOM that needs initialization.
- In attribute handlers, `ctx.fetch(url, options)` is batsignal’s fetch helper. It injects configured fetch headers and dispatches response events; HTML responses patch the document, so use a non-HTML response (such as 204) when the client will update or reload the page itself.

## Static files
- Link to static files in templates with `{{ crate::handlers::static_files::url("pico.css") }}`. The URL holds a hash of the content, so browsers can cache it forever.
- Run `contrib/icon-font` after using a new icon. The served font holds only the icons found in `templates/`.

## HTML validation
- Use aria attributes where it makes sense.
- Use data attributes where it makes sense, but prefer standard attributes.
- Use `title` for tooltips; the tooltip plugin shows it and names elements that have no other name for screen readers. Write an `aria-label` only when the name should differ from the `title`. Add `data-title-keep` where the browser needs the `title` itself, such as on an `iframe`.

## JavaScript validation
- These rules apply to application-authored JavaScript, not vendored or minified files.
- Define JSDoc types where needed for function parameters, return values, state, DOM elements, and plugin contexts. Reuse existing shared types rather than duplicating definitions.
- Do not load JavaScript from external hosts. Download and bundle JavaScript dependencies locally; dependencies must use the MIT license.
- Do not use const or let in the global scope of a template <script>; use them inside functions or other scopes.
- Avoid adding state to window or document. Global functions needed by template event handlers are fine.
- Do not insert untrusted values with innerHTML; use textContent or create DOM nodes instead. Exception: HTML from a vendored library that escapes its input, such as `Prism.highlight()`, may be assigned to innerHTML.
- Keep functions to 100 lines or fewer, including callbacks and plugin init functions. Refactor functions longer than 100 lines; functions must never exceed 200 lines.
- Order JavaScript function declarations alphabetically by name, with functions whose names start with `on` first.

## Rust validation

- Order public functions (including restricted `pub(...)` functions) before private functions, alphabetically by name within each group. Apply the same ordering within `impl` blocks and test modules; keep attributes and documentation attached to their functions.
- After Rust changes, run `cargo fmt --edition 2024` and `cargo clippy --all-targets --edition 2024`.
