# GiraffePath

A web-based file browser and WebDAV server over SSH/SFTP, with OIDC authentication. No server-side installation required on the remote host — only SSH access.

## Features

### Core

- [x] Browse files over SSH/SFTP
- [x] Upload files
- [x] Delete files (via FreeDesktop Trash)
- [x] Restore files from Trash
- [x] Create directories
- [x] Rename / move files and directories (with cross-filesystem support)
- [x] Download files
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
- [ ] Fuzzy file search
- [ ] Keyboard shortcuts (j/k/h/l vim navigation)
- [ ] Remember selected row when navigating back
- [x] Multi-select with bulk delete and move
- [ ] Bookmarks (GTK/Freedesktop `~/.config/gtk-3.0/bookmarks`)
- [ ] Favorites (per-row toggle, shown in sidebar)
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
