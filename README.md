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
- [x] Preview HEIC, TIFF and camera raw images, and scale down large ones (with an [imagor](#image-previews) server)
- [x] [Budget overviews](#budget-overviews) of CSV files from banks

### Authentication & Security

- [x] OIDC login (Google, etc.)
- [x] CSRF protection + PKCE in OAuth2 flow
- [x] Changes are only accepted from GiraffePath's own pages, not from other websites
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
- [x] ETag, If-Match and If-None-Match, so clients do not overwrite changed files
- [x] Per-credential ACL rules (read/write/block per path)
- [x] Account page with WebDAV credential management (create, regenerate and delete)

### File Browser UI

- [x] Breadcrumb navigation
- [ ] Click-to-edit breadcrumb navigation
- [ ] File detail preview pane
- [ ] Lazy-load file entries via SSE
- [x] Fuzzy file name search and full-text search in documents
- [x] Keyboard shortcuts (j/k/h/l vim navigation, Enter to open, Backspace or Esc to go to the parent directory; h/j/k/l move like the arrow keys in the grid)
- [x] Go to the next or previous image in the preview (j/k or the left and right arrows)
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

## Budget overviews

A file named `<anything>.budget.ini`, such as `household.budget.ini`, opens as an overview of the transactions in all `.csv` files in the same directory and below. Create one with "Budget" in the create dialog. The CSV files are read each time the page is opened and never changed.

```ini
; name to show = accounts in the CSV files
[accounts]
Anna = M1234, 見本 花子 様

; category = texts to find in the description
[categories]
Eating out = Uber Eats, Starbucks
Shopping = Amazon
Transport = Uber
Travel = Hotels.com, Airbnb

; names of the columns in the CSV files
[columns]
account = account, konto, 利用者
```

- `[accounts]` gives accounts other names. The accounts in the CSV files must be written in full, and those with the same name are joined.
- `[categories]` lists texts to find in the descriptions. The longest text that is found gives the category, also instead of a category in the CSV file, so `Uber Eats` is used before `Uber`.
- Names in `[accounts]` and `[categories]` can be used on several lines, to split long lists. The texts cannot contain commas.
- `[columns]` lists names that columns are found by: `account`, `amount` (spending and income in one column), `billing`, `category`, `date`, `description`, `expense` and `income`. A part of the name is enough, unless it has three letters or less, and the first name that is found is used. Each line replaces the [built-in names](src/models/budget/example.budget.ini) of that column, which new budget files start with. Without a match, `date` is the first column with dates, and `description` the one with the longest text.
- Negative numbers in an `income` column are spending, and the other way around for `expense`. A column found by `amount` is read as `income` if it has any negative numbers, and otherwise as `expense`.
- Transactions without an account in the CSV file get the name of the file, without numbers, hyphens and underscores, so `01 foo_bar.csv` and `2026-02-03-foo bar-1.csv` are both `foo bar`. If nothing is left, the name of the directory is used.
- A transaction found in several files counts once, so overlapping exports are fine. Identical lines in the same file are all counted.
- Lines starting with `;` or `#` are comments. Sections and names that are not listed here are ignored.

## Configuration

GiraffePath reads its settings from the environment and from a `.env` file in the working directory.

| Variable | Default | Description |
| --- | --- | --- |
| `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | required | OAuth2 client credentials. The `OIDC_*` settings are not used in [offline builds](#running-offline). |
| `OIDC_DISCOVERY_URL` | required | The IdP's `/.well-known/openid-configuration` URL. |
| `OIDC_REDIRECT_URL` | required | `https://<host>/auth/callback`, shared by all instances on that host. |
| `GIRAFFEPATH_ROOT` | `/home` | Directory holding the home directories; set it to `/Users` on macOS. See [User mapping](#user-mapping). |
| `GIRAFFEPATH_DATA_DIR` | `~/.local/share/giraffepath` | Session files. |
| `HOST`, `PORT` | `127.0.0.1`, `3000` | Listen address. |
| `SECURE_SESSION` | `true` | Send the session cookie only over HTTPS. Defaults to `false` in [offline builds](#running-offline). |
| `GIRAFFEPATH_ALLOW_HIDDEN` | `false` | Let ACLs give access to hidden files and directories directly in the home, such as `~/.bashrc`. See [WebDAV credentials](#webdav-credentials). |
| `GIRAFFEPATH_IMAGOR_CONCURRENCY` | `2` | How many images imagor converts at the same time. The others wait. See [Image previews](#image-previews). |
| `GIRAFFEPATH_IMAGOR_URL` | | URL of an imagor server that makes previews of large images, and of HEIC, TIFF and camera raw images. See [Image previews](#image-previews). |
| `GIRAFFEPATH_INDEX_INTERVAL` | `900` | Seconds between scans for files changed by other programs; `0` disables indexing. See [Search](#search). |
| `GIRAFFEPATH_MAX_UPLOAD_BYTES` | `1000000000` | Maximum size of browser and WebDAV uploads. |
| `GIRAFFEPATH_THUMBNAIL_MAX_BYTES` | `1000000000` | Space for the stored thumbnails of each user. The least recently used ones above it are removed once an hour. See [Image previews](#image-previews). |
| `GIRAFFEPATH_THUMBNAIL_MAX_DAYS` | `30` | Days to keep stored thumbnails that are not used, such as those of changed and deleted images. |

The served directory is `$GIRAFFEPATH_ROOT/<username>`, including symlinks out of it, so GiraffePath can reach anything the Unix user can. ACLs then limit what the browser and each WebDAV credential can do.

When a symlink leads to another place in the same home directory, the ACL must allow both the link and its target. A link to something denied or read-only can therefore not be changed, moved or trashed either. For a symlink out of the home directory, only the path of the link counts.

### Running offline

To use GiraffePath on your own machine without an identity provider or a network, build it with the Cargo feature `offline`:

```sh
# On macOS. Leave out GIRAFFEPATH_ROOT on Linux.
GIRAFFEPATH_ROOT=/Users cargo run --release --features offline
```

Then open <http://localhost:3000>. You are signed in as `$USER`, and `$GIRAFFEPATH_ROOT/$USER` must be a home directory you own. There is no password: every program and every user on the machine can connect and get the same access, so do not use it on a shared machine. An offline build only starts when `HOST` is a loopback address, and it refuses requests for other hostnames than `localhost`, `127.0.0.1` and `[::1]`, so it does not work in a container or behind a reverse proxy with its own hostname. WebDAV still needs [credentials](#webdav-credentials), and editing office files still needs a document server.

### User mapping

Every request names its user in the URL (`/{username}/...`). The browser session, the WebDAV credential or the office grant must belong to that user, and the user's home directory is looked up for each request:

An IdP user can sign in when `$GIRAFFEPATH_ROOT/<preferred_username>` is a directory owned by the Unix user running GiraffePath. Everyone else is refused with 403 Forbidden. Symlinks are followed, so when IdP usernames differ from Unix account names you can point `GIRAFFEPATH_ROOT` at a directory of links, for example `/srv/giraffepath/alice@example.com -> /home/alice`.

### Data directory

`GIRAFFEPATH_DATA_DIR` holds the session files and is created with mode `0700` at startup. It must be private to one instance: never point several instances at the same directory. Each served home also has `~/.config/giraffepath`, holding that user's WebDAV credential hashes (`app_credentials`) and ACLs (`acl/`), and `~/.cache/giraffepath`, holding the search database and thumbnails. None of these directories are ever served. The browser and WebDAV cannot read, list or change anything in them, even through symlinks, and their parent directories cannot be moved, copied or trashed. A downloaded archive of a parent directory leaves them out.

### Running one instance per user

[`contrib/systemd/giraffepath@.service`](contrib/systemd/giraffepath@.service) is a template unit that runs `giraffepath` as the user named by the instance:

```sh
sudo install -m 0755 target/release/giraffepath /usr/local/bin/
sudo install -m 0644 contrib/systemd/giraffepath@.service /etc/systemd/system/
sudo install -d -m 0755 /etc/giraffepath
# Shared settings: OIDC_CLIENT_ID, OIDC_CLIENT_SECRET, OIDC_DISCOVERY_URL, ...
sudoedit /etc/giraffepath/giraffepath.env
# Per user: at least PORT=, and GIRAFFEPATH_ROOT= if the home is not in /home
sudoedit /etc/giraffepath/alice.env
sudo systemctl daemon-reload
sudo systemctl enable --now giraffepath@alice
```

Keep both files readable only by root (`chmod 600`); systemd reads them before switching to the user. `giraffepath@alice` runs as `alice`, so it serves `/home/alice`, the only home directory `alice` owns, and only lets `alice` sign in.

All instances can share one hostname behind a TLS-terminating reverse proxy that passes `/<username>/` on to that user's instance. Any instance can handle the remaining paths, such as `/`, `/auth/callback` and `/static/`. With Caddy, where `alice` has `PORT=3001` and `bob` has `PORT=3002`:

```
files.example.com {
	@bob path /bob /bob/*
	reverse_proxy @bob 127.0.0.1:3002
	reverse_proxy 127.0.0.1:3001
}
```

The instances use the same `OIDC_*` settings, so `https://files.example.com/auth/callback` is the only redirect URL to register with the IdP. A sign-in is passed on to the instance of the user it was started for, and signing in from `/` ends up at the user's own instance.

The instances also share a session cookie, so a browser can only be signed in as one user at a time. To the browser they are the same site: a script injected through one instance could act on another one the browser is signed in to. Give users who do not trust each other separate hostnames, each with its own `OIDC_REDIRECT_URL`.

If you use the office integration, set `GIRAFFEPATH_INTERNAL_URL` to a URL that reaches each instance directly, since `/office/file` and `/office/callback` do not name the user in the path.

Directory downloads need Info-ZIP's `zip` command on the `PATH`. The archive only contains what the ACL lets the browser read; other files are left out without a warning. Symlinks and names with line breaks are also left out.

### Running in a container

Outside a container, GiraffePath can reach everything its Unix user can, and only the ACLs hold it back. In a container it only sees the directories you mount. The image serves `/home/<username>`, where `<username>` is your username at the IdP (`preferred_username`).

Put the `OIDC_*` settings in a file, here `giraffepath.env`, with one `NAME=value` per line and no quotes, and run `chmod 600` on it. Leave out `HOST`, `PORT` and `GIRAFFEPATH_ROOT`, which the image sets. For the user `alice`:

```sh
install -d -m 0700 ~/.cache/giraffepath ~/.config/{giraffepath,gtk-3.0} ~/.local/share/{giraffepath,Trash}
touch ~/.config/gtk-3.0/settings.ini
podman run -d --name giraffepath \
  --userns=keep-id --user "$(id -u):$(id -g)" \
  --read-only --cap-drop=all --security-opt=no-new-privileges \
  --env-file giraffepath.env -e HOME=/home/alice \
  -p 127.0.0.1:3000:3000 \
  --mount type=tmpfs,destination=/home/alice,chown=true,tmpfs-mode=0700 \
  -v ~/.cache/giraffepath:/home/alice/.cache/giraffepath \
  -v ~/.config/giraffepath:/home/alice/.config/giraffepath \
  -v ~/.config/gtk-3.0:/home/alice/.config/gtk-3.0 \
  -v /dev/null:/home/alice/.config/gtk-3.0/settings.ini:ro \
  -v ~/.local/share/giraffepath:/home/alice/.local/share/giraffepath \
  -v ~/.local/share/Trash:/home/alice/.local/share/Trash \
  -v ~/Documents:/home/alice/Documents \
  -v ~/Downloads:/home/alice/Downloads \
  -v ~/Pictures:/home/alice/Pictures:ro \
  ghcr.io/jhthorsen/giraffepath:latest
```

- The process must have the same UID as the owner of the files; otherwise signing in is refused. `--user` sets it, and `--userns=keep-id` makes rootless Podman use the same UID outside the container. With Docker, leave out `--userns=keep-id`.
- The home directory itself is in memory, so anything written outside the mounts is lost when the container stops. `chown=true` gives it to the user in `--user`, and only works in Podman. With Docker, replace the whole `--mount` option with `--tmpfs /home/alice:uid=1000,gid=1000,mode=0700`, using your own UID and GID.
- These are the directories GiraffePath keeps its own files in. Create them first, or they may be created with the wrong owner:

  | Directory | Content |
  | --- | --- |
  | `~/.cache/giraffepath` | The [search](#search) index and [thumbnails](#image-previews) |
  | `~/.config/giraffepath` | ACLs and [WebDAV credentials](#webdav-credentials) |
  | `~/.config/gtk-3.0` | Bookmarks, shared with the desktop |
  | `~/.local/share/giraffepath` | Sessions |
  | `~/.local/share/Trash` | The [trash](#trash), shared with the desktop |

  They are the same as outside a container, so do not run another GiraffePath for the same user at the same time.
- Bookmarks and the trash hold absolute paths. They are only shared correctly with the desktop when the home directory has the same path inside and outside the container. Bookmarks to places outside the home directory are not shown, and items trashed from another path cannot be restored.
- GTK programs also read `~/.config/gtk-3.0/settings.ini`, which can make them load a library. The `/dev/null` mount stops somebody who breaks into GiraffePath from using it to run code outside the container. Do not mount only the file `bookmarks`: saving replaces it, which fails for a mounted file.
- Add one `-v` for each directory to serve, with `:ro` to make it read-only. The ACL applies as well, so a directory that is not in the [default rules](#webdav-credentials) also needs a rule in `~/.config/giraffepath/acl/base.acl`.
- Every mount is a filesystem of its own. Moving something to another mount or to the trash copies it and then deletes the original, which takes time for large files.
- Symlinks to places that are not mounted, and absolute symlinks into your home directory, do not work.
- On systems with SELinux, such as Fedora, add `--security-opt label=disable`. Avoid the `:z` and `:Z` mount options, which relabel your files.
- With the office integration, the document server must be able to reach the container at `GIRAFFEPATH_INTERNAL_URL`, which publishing the port on `127.0.0.1` may prevent.

To keep a long list of directories in a file and start GiraffePath with systemd, use [`contrib/podman/home-giraffepath.service`](contrib/podman/home-giraffepath.service), which has instructions at the top. It is a system service, so Podman runs as root while GiraffePath runs with the UID given by `--user`.

To build the image yourself, run `podman build -t giraffepath .` and use `localhost/giraffepath` as the image, or `docker build -t giraffepath .` and `giraffepath`.

#### Publishing images

[`.github/workflows/container.yml`](.github/workflows/container.yml) builds the image for `linux/amd64` on GitHub and pushes it to `ghcr.io/<owner>/<repository>`. It needs no secrets. The compiled dependencies are kept in the tag `build-cache`, which is not an image to run, and are only rebuilt when `Cargo.toml` (other than the version), `Cargo.lock` or the Rust image changes.

| Push | Image tags |
| --- | --- |
| Branch `edge` | `edge` |
| Tag `v1.2.3` | `latest`, `v1` and `v1.2.3` |
| Tag `v1.2.3-rc1` | `v1.2.3-rc1` |

The branch `edge` is for trying out changes before a release, and its history may be rewritten. Publish the current commit with `git push --force origin HEAD:edge`.

A new package on ghcr.io is private. Make it public in the package settings on GitHub, or run `podman login ghcr.io` with a token that has the `read:packages` scope before pulling.

### Uploads

`GIRAFFEPATH_MAX_UPLOAD_BYTES` configures the maximum size of browser and WebDAV uploads, in bytes. It defaults to `1000000000` (1 GB); the value is read once when the first upload is handled.

## Text editor

Text files up to 2 MiB open in an editor (Markdown has a **Preview** link). Save with **Save** or Ctrl/Cmd+S. Files
are decoded as UTF-8, otherwise Shift_JIS, EUC-JP, ISO-2022-JP or Windows-1252 is detected; another encoding can be
chosen in the options menu, or on the download page if the text cannot be decoded. Saves keep the BOM, consistent
line endings and the final newline; mixed line endings become LF. If the file has changed since you
opened it, saving asks whether to overwrite it or reload. Binary, oversized and unknown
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

A client that sends `If-Match` with the ETag it last saw gets status 412 instead of overwriting, moving or deleting a file that has changed since. Clients that do not send it, and rely on locks instead, are not protected: locking is not supported yet.

ACLs are stored in `~/.config/giraffepath/acl/` of the served home. Browser access uses `base.acl`, and each credential uses `app_{connection_id}.acl`, which can only narrow `base.acl`. App ACLs can be edited from the account page; `base.acl` is view-only there. A missing ACL is created on first use with the default rules: read and write for `/Desktop`, `/Downloads` and `/Public`, read-only for `/Documents`, `/Music`, `/Pictures` and `/Videos`, and no access to anything else. Hidden files and directories directly in the home directory, such as `~/.bashrc`, `~/.ssh` and `~/.config`, are always denied, whatever the rules say: being able to change them often means being able to run commands as the user. Set `GIRAFFEPATH_ALLOW_HIDDEN=true` to let the rules decide about them as well. Hidden files in other directories follow the rules.

Common places for secrets (`.ssh`, `.gnupg`, `.aws`, `.env` and `.env.*`) are denied at any depth, also inside those directories. The default rules also keep caches, dependencies and build output out of [search](#search). A directory containing something that is denied or read-only cannot be moved, copied or trashed, and nothing can be moved or copied to where the rules do not allow writing. Patterns start with `/`, or with `**/` to match at any depth. Files and directories that the rules do not give read access to are left out of directory listings, both in the browser and over WebDAV, and the browser marks read-only ones with a padlock. A directory without read access also hides everything in it: with `- /work`, a rule such as `rw /work/public` has no effect. To give access to `/work/public`, also allow `/work`. A pattern such as `/work/**` does not match `/work` itself, so write `/work` instead. ACL changes apply to the next request. Deleting a credential revokes its password for new requests and removes its ACL file; a request already in progress may finish. To replace a password without downtime, create another credential, configure its ACL and update your client before deleting the old credential.

Credential metadata and hashes are stored in `~/.config/giraffepath/app_credentials` of the served home, one `created_at:connection_id:password_hash` record per line (dates use `YYYY-MM-DD`), with mode `0600` and atomic replacement. Credentials are loaded into memory on first access, not at startup. Manage credentials through the Account page; do not edit these files by hand or run multiple application processes against the same credential store.

## Image previews

Photos can be many times larger than what the screen can show, which makes them slow to open over the internet. Most browsers cannot show HEIC photos and TIFF images, and none can show camera raw files, such as DNG, NEF, ARW, CR3 and RAF. Set `GIRAFFEPATH_IMAGOR_URL` to let an [imagor](https://github.com/cshum/imagor) server make smaller previews in WebP format, which all browsers can show:

```sh
podman run -d --name imagor -p 127.0.0.1:8000:8000 \
  -e IMAGOR_UNSAFE=1 -e UPLOAD_LOADER_ENABLE=1 \
  -e UPLOAD_LOADER_MAX_ALLOWED_SIZE=268435456 \
  -e HTTP_LOADER_DISABLE=1 \
  -e IMAGOR_PROCESS_CONCURRENCY=2 -e IMAGOR_PROCESS_QUEUE_SIZE=20 \
  -e VIPS_MAX_RESOLUTION=150000000 \
  docker.io/shumc/imagor:1.11.1
```

With this example, the setting is `GIRAFFEPATH_IMAGOR_URL=http://127.0.0.1:8000`.

- imagor only accepts uploads in its "unsafe" mode, which has no authentication. Anyone who can connect to it can use it, so keep it on a loopback address or a private container network.
- GiraffePath sends the content of the image, without its name or the user. The browser keeps the preview, and only thumbnails are stored on the server.
- Previews are at most 1600 pixels wide or high on phones, 2560 on most other screens, and 4096 on the largest ones and after clicking the image to view it in full size. They are only made of files up to 256 MiB. The next image in the directory is loaded in advance, once the current one is shown. Downloading always gives the original file.
- JPEG, PNG and WebP images up to 512 KiB are shown as they are, and so are all GIF and SVG images. The original is also shown if imagor cannot scale it.
- GiraffePath sends two images at a time, since large photos need much memory. Set `GIRAFFEPATH_IMAGOR_CONCURRENCY` to change that, and start imagor with the same `IMAGOR_PROCESS_CONCURRENCY`.
- Raw files are developed by imagor, so the colors can differ from the JPEG made by the camera. imagor reads Canon CR2 files in another way than the others, which may give a small preview.

The button next to the copy, move and trash buttons shows files as a grid with thumbnails instead of a list, until you sign out or switch back. Thumbnails are loaded when they are about to be scrolled into view. imagor makes them, and GiraffePath stores them in `~/.cache/giraffepath/thumbnails` of the served home, so each is only made once. Those not used for 30 days are removed, which includes those of changed and deleted images, and so are the least recently used ones above 1 GB. Set `GIRAFFEPATH_THUMBNAIL_MAX_DAYS` and `GIRAFFEPATH_THUMBNAIL_MAX_BYTES` to change that. The directory can be deleted at any time. Without imagor, only images up to 512 KiB have a thumbnail.

Without the setting, images are never scaled, HEIC and TIFF images are only shown in Safari, and raw files can only be downloaded.

Videos are sent to the browser as they are. H.264 plays everywhere, but HEVC, which iPhones record by default, needs Safari or a browser and system with support for it. If a file cannot be shown, GiraffePath offers to download it instead.

## Search

Search finds files by name (fuzzy) and by content: the text, title and author of plain text, PDF, Office, OpenDocument, EPUB, email and other formats supported by [omniparse](https://crates.io/crates/omniparse). Text in images and scanned documents is not recognized. Opening search from a directory limits it to that directory and its descendants.

GiraffePath maintains the index itself, in the SQLite database `~/.cache/giraffepath/search.db` of each served home. Files changed through GiraffePath are indexed right away; other changes are found by a scan at startup and every `GIRAFFEPATH_INDEX_INTERVAL` seconds. Until then, search may list files that no longer exist. The database can be deleted while GiraffePath is stopped, and is then built again. Expect it to take two to three times the size of the extracted text.

- Only files that `base.acl` lets the browser read are indexed, and every result is checked against the current ACL. With the default ACL, that is the directories listed under [WebDAV credentials](#webdav-credentials).
- Hidden files, files ignored by `.gitignore` or `.ignore`, and symlinks are not indexed.
- Rules in `base.acl` control what else to leave out, see below.
- Contents are indexed for documents: the formats above, Markdown, and `.txt`, `.rst`, `.org`, `.csv` and `.tsv` files. Source code and other text files are only searchable by content inside a git repository, and otherwise by name. A repository in the home directory itself does not count.
- Text files over 2 MiB and other files over 64 MiB are found by name only. At most 1 MiB of text is indexed per file.
- Every word in the query must occur in the file. Words are matched anywhere in the text, also inside other words, which makes Japanese work.
- Words of one or two characters work too, such as 東京 or 茶, but the results are not ranked.

`-i` and `i` rules in `base.acl` change what is indexed, without changing who can read or write it. The last matching one wins:

```
# Leave out every directory with this name, and everything in it
-i **/node_modules/
# Include this one after all, even if it is hidden or ignored by git
i /Documents/website/node_modules
```

A new `base.acl` leaves out common names such as `cache`, `node_modules`, `target`, `pkg`, `build`, `dist`, `vendor`, `obj` and `coverage`. Names are case-sensitive. Remove a rule, or add an `i` rule below it, if you use such a name for something else; Go projects, for example, keep source code in `pkg`. An existing `base.acl` is never changed, so add the rules you want to it. A new `-i` rule hides files from search immediately, and other changes apply at the next scan. These rules have no effect in the ACL of a WebDAV credential.

Documents are parsed one at a time in a separate low-priority process with a 30 second limit and, on Linux, a 1 GiB memory limit, so a damaged file cannot take down the server.
