# GiraffePath

A web-based file browser and WebDAV server over SSH/SFTP, with OIDC authentication. No server-side installation required on the remote host — only SSH access.

## Features

### Core

- [x] Browse files over SSH/SFTP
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
- [ ] SSH keys stored encrypted
- [ ] Multiple SSH key support with host picker

### WebDAV

- [x] PROPFIND (directory listing)
- [x] GET / HEAD
- [x] PUT
- [x] DELETE (sends to Trash)
- [x] MKCOL
- [x] MOVE
- [x] COPY
- [x] Per-credential ACL rules (read/write/block per path)
- [ ] WebDAV credential management UI (create, regenerate, delete)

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

- [x] SSH connection pool
- [x] Atomic file writes (temp file + rename pattern)
- [x] Cross-filesystem move (SSH exec `cp` fallback)
- [x] `.env` file support
- [x] ACL enforcement in file browser

Set `GIRAFFEPATH_MAX_UPLOAD_BYTES` to configure the maximum size of browser and WebDAV uploads, in bytes. It defaults to `1000000000` (1 GB); the value is read once when the first upload is handled.

## Fuzzy file search

Search reads the newline-delimited `~/.cache/giraffepath/files.v1` index over SFTP. GiraffePath does not create or update the index and does not scan directories; the administrator controls which files are searchable by maintaining this file. The index itself is not subject to ACL rules, but each line (a path relative to the remote user's home directory) is checked against the user's ACL before it is shown.

For example, from the remote user's home directory:

```sh
mkdir -p ~/.cache/giraffepath
cd ~
fdfind -tf | LC_ALL=C sort > ~/.cache/giraffepath/files.v1
```

`fdfind` applies its own ignore rules and defaults. Use `fdfind --hidden -tf` if hidden files should be included. Sorted indexes let directory-scoped queries seek to the directory's range; unsorted indexes still work but require scanning the entries to find that range. The search form has separate Directory and Fuzzy query fields. Opening search from a directory pre-fills Directory with that location; matching includes its descendants. The fuzzy query is matched against each path relative to the selected directory. The index can be refreshed by the administrator at any time and must be smaller than 64 MiB and readable over SFTP.
