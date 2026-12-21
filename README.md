# GiraffePath

A web-based file browser and WebDAV server for your own home directory, with OIDC authentication.

A GiraffePath process runs as a Unix user and serves `/home/<username>` (see [`GIRAFFEPATH_ROOT`](#user-mapping)) for every directory there owned by that user, so normally just the user's own home. The operating system enforces file permissions, and GiraffePath needs no SSH keys or account passwords. To serve several users, run one instance per user, for example with the [systemd template unit](#running-one-instance-per-user).

## Features

### Core

- [x] Browse files in your home directory
- [x] Upload files
- [x] Delete files (via FreeDesktop Trash)
- [x] Restore files from Trash
- [x] Create directories
- [x] Create text, CSV and Office files from embedded starters
- [x] Rename / move files and directories (with cross-filesystem support)
- [x] Download files
- [x] Download directories
- [x] Preview text files

### Authentication & Security

- [x] OIDC login (Google, etc.)
- [x] CSRF protection + PKCE in OAuth2 flow
- [x] Session fixation prevention
- [x] Safe post-login redirect
- [x] WebDAV Basic Auth with app tokens (argon2id hashed, stored per-user)

### WebDAV

- [x] PROPFIND (directory listing)
- [x] GET / HEAD
- [x] PUT
- [x] DELETE (sends to Trash)
- [x] MKCOL
- [x] MOVE
- [x] COPY
- [x] Per-credential ACL rules (read/write/block per path)
- [x] Account page with WebDAV credential management (create, regenerate and delete)

### File Browser UI

- [x] Breadcrumb navigation
- [ ] Click-to-edit breadcrumb navigation
- [ ] File detail preview pane
- [ ] Lazy-load file entries via SSE
- [x] Fuzzy file search (admin-provided index)
- [x] Keyboard shortcuts (j/k/h/l vim navigation)
- [x] Remember selected row when navigating back
- [x] Multi-select with bulk delete and move
- [x] Bookmarks (GTK/Freedesktop `~/.config/gtk-3.0/bookmarks`)
- [ ] Mobile-responsive layout (off-canvas sidebar, touch-friendly)

### File Sharing

- [ ] Share files/directories with expiry dates
- [ ] Allow upload to shared folders
- [ ] Rename files in shared folders

### Infrastructure

- [x] Atomic file writes (temp file + rename pattern)
- [x] Cross-filesystem move (copy fallback)
- [x] `.env` file support
- [x] ACL enforcement in file browser

## Configuration

GiraffePath reads its settings from the environment and from a `.env` file in the working directory.

| Variable | Default | Description |
| --- | --- | --- |
| `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | required | OAuth2 client credentials. |
| `OIDC_DISCOVERY_URL` | required | The IdP's `/.well-known/openid-configuration` URL. |
| `OIDC_REDIRECT_URL` | required | `https://<this instance>/auth/callback`. |
| `GIRAFFEPATH_ROOT` | `/home` | Directory holding the home directories; set it to `/Users` on macOS. See [User mapping](#user-mapping). |
| `GIRAFFEPATH_DATA_DIR` | `~/.local/share/giraffepath` | Session files. |
| `HOST`, `PORT` | `127.0.0.1`, `3000` | Listen address. |
| `SECURE_SESSION` | `true` | Send the session cookie only over HTTPS. |
| `GIRAFFEPATH_MAX_UPLOAD_BYTES` | `1000000000` | Maximum size of browser and WebDAV uploads. |

The served directory is `$GIRAFFEPATH_ROOT/<username>`, including symlinks out of it, so GiraffePath can reach anything the Unix user can. ACLs then limit what the browser and each WebDAV credential can do.

### User mapping

Every request names its user in the URL (`/{username}/...`). The browser session, the WebDAV credential or the office grant must belong to that user, and the user's home directory is looked up for each request:

An IdP user can sign in when `$GIRAFFEPATH_ROOT/<preferred_username>` is a directory owned by the Unix user running GiraffePath. Everyone else is refused with 403 Forbidden. Symlinks are followed, so when IdP usernames differ from Unix account names you can point `GIRAFFEPATH_ROOT` at a directory of links, for example `/srv/giraffepath/alice@example.com -> /home/alice`.

### Data directory

`GIRAFFEPATH_DATA_DIR` holds the session files and is created with mode `0700` at startup. It must be private to one instance: never point several instances at the same directory. Each served home also has `~/.config/giraffepath`, holding that user's WebDAV credential hashes (`app_credentials`) and ACLs (`acl/`). Neither directory is ever served. The browser and WebDAV cannot read, list or change anything in them, even through symlinks, and their parent directories cannot be moved, copied, trashed or downloaded as an archive.

### Running one instance per user

[`contrib/systemd/giraffepath@.service`](contrib/systemd/giraffepath@.service) is a template unit that runs `giraffepath` as the user named by the instance:

```sh
sudo install -m 0755 target/release/giraffepath /usr/local/bin/
sudo install -m 0644 contrib/systemd/giraffepath@.service /etc/systemd/system/
sudo install -d -m 0755 /etc/giraffepath
# Shared settings: OIDC_CLIENT_ID, OIDC_CLIENT_SECRET, OIDC_DISCOVERY_URL, ...
sudoedit /etc/giraffepath/giraffepath.env
# Per user: at least PORT= and OIDC_REDIRECT_URL=
sudoedit /etc/giraffepath/alice.env
sudo systemctl daemon-reload
sudo systemctl enable --now giraffepath@alice
```

Keep both files readable only by root (`chmod 600`); systemd reads them before switching to the user. `giraffepath@alice` runs as `alice`, so it serves `/home/alice`, the only home directory `alice` owns, and only lets `alice` sign in.

Give each instance its own hostname behind a TLS-terminating reverse proxy, such as `alice.files.example.com` → `127.0.0.1:3001`, and register each `https://<host>/auth/callback` as a redirect URL with the IdP. Browser cookies are scoped to a hostname, not a port, so instances that share a hostname would overwrite each other's session cookie.

Directory downloads need Info-ZIP's `zip` command on the `PATH`.

### Uploads

`GIRAFFEPATH_MAX_UPLOAD_BYTES` configures the maximum size of browser and WebDAV uploads, in bytes. It defaults to `1000000000` (1 GB); the value is read once when the first upload is handled.

## Text editor

Text files up to 2 MiB open in an editor (Markdown has a **Preview** link). Save with **Save** or Ctrl/Cmd+S. Files
are decoded as UTF-8, otherwise Shift_JIS, EUC-JP, ISO-2022-JP or Windows-1252 is detected; another encoding can be
chosen in the options menu, or on the download page if the text cannot be decoded. Saves keep the BOM, consistent
line endings and the final newline; mixed line endings become LF. The last save wins. Binary, oversized and unknown
files show a download page instead. Read-only ACLs give a read-only view. CodeJar and Prism are vendored locally;
see `static/EDITOR-DEPENDENCIES.md`.

## Trash

Deleting a file moves it to the user's home trash, `~/.local/share/Trash`, following the [FreeDesktop.org Trash specification](https://specifications.freedesktop.org/trash-spec/latest/): the file goes to `files/<id>` and its metadata to `info/<id>.trashinfo`, with a percent-encoded `Path=` and a `DeletionDate=` timestamp. Items trashed by other tools using that layout appear in the Trash page and can be restored or deleted permanently, and items trashed here appear in their trash.

This is written to the specification and unit tested, but not yet verified against real file managers. It should work with those that implement the home trash, such as Nautilus (GNOME Files), Thunar, Nemo, PCManFM and Dolphin, and with `trash-cli`. Known limits:

- Only the home trash is used. Per-volume trashes (`$topdir/.Trash-$uid`, for external or other mounted disks) are neither read nor written.
- The `directorysizes` cache is not maintained. Other tools may recompute it.
- `DeletionDate` has no timezone, so GiraffePath reads and writes it as UTC. Times may look shifted when the server is not on UTC.
- Restoring fails if the original parent directory no longer exists, and refuses paths outside the home directory.
- This is a Linux/BSD desktop convention. macOS Finder and Windows use their own trash and will not see these items.

## WebDAV credentials

Open **Account** in the sidebar to create, regenerate or delete WebDAV credentials. Choose a unique connection ID such as `finder` or `phone` (1–64 lowercase letters, digits, underscores or hyphens, starting with a letter or digit). The generated app password is shown only once. Regenerating preserves the connection ID and ACL profile, and immediately invalidates the previous password. If the ID no longer exists, regenerating creates it.

Configure your client with:

- URL: `https://your-site/{username}/webdav/`
- Basic Auth username: the connection ID, **not** the account username
- Basic Auth password: the generated app password

ACLs are stored in `~/.config/giraffepath/acl/` of the served home. Browser access uses `base.acl`, and each credential uses `app_{connection_id}.acl`, which can only narrow `base.acl`. App ACLs can be edited from the account page; `base.acl` is view-only there. A missing ACL is initialized using the existing default rules on first use. ACL changes apply to the next request. Deleting a credential revokes its password for new requests and removes its ACL file; a request already in progress may finish. To replace a password without downtime, create another credential, configure its ACL and update your client before deleting the old credential.

Credential metadata and hashes are stored in `~/.config/giraffepath/app_credentials` of the served home, one `created_at:connection_id:password_hash` record per line (dates use `YYYY-MM-DD`), with mode `0600` and atomic replacement. Credentials are loaded into memory on first access, not at startup. Manage credentials through the Account page; do not edit these files by hand or run multiple application processes against the same credential store.

## Fuzzy file search

Search reads the newline-delimited `~/.cache/giraffepath/files.v1` index. GiraffePath does not create or update the index and does not scan directories; the administrator controls which files are searchable by maintaining this file. The index itself is not subject to ACL rules, but each line (a path relative to the home directory) is checked against the user's ACL before it is shown.

For example, as the user:

```sh
mkdir -p ~/.cache/giraffepath
cd ~
fdfind -tf | LC_ALL=C sort > ~/.cache/giraffepath/files.v1
```

`fdfind` applies its own ignore rules and defaults. Use `fdfind --hidden -tf` if hidden files should be included. Sorted indexes let directory-scoped queries seek to the directory's range; unsorted indexes still work but require scanning the entries to find that range. The search form has separate Directory and Fuzzy query fields. Opening search from a directory pre-fills Directory with that location; matching includes its descendants. The fuzzy query is matched against each path relative to the selected directory. The index can be refreshed by the administrator at any time and must be smaller than 64 MiB and readable by the user.
