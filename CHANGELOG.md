# Changelog

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the version numbers follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-31

### Added

- Show files as a grid with thumbnails.
- Preview HEIC, TIFF and camera raw images, and scale down large images, with an [imagor](README.md#image-previews) server.
- Go to the next or previous image in the preview.
- Trash button on the preview pages.
- Hold Shift to trash files without being asked.
- Overwrite or skip all existing files when uploading.
- ETag, `If-Match` and `If-None-Match` over WebDAV, so clients do not overwrite changed files.

### Changed

- Backspace goes back and Enter opens the selected file, instead of the left and right arrow keys.
- Ask before overwriting a file that has changed since the editor opened it.
- Ask before restoring files from the trash.
- Return to the same scroll position in the file list, and refresh it after uploads.
- Show errors from file actions as notifications on the same page.

### Removed

- The file name tooltip in the file list.

### Fixed

- Videos that did not play, such as `.mov` files, and media with `#`, `?` or `%` in the name.
- File actions no longer leave URLs in the browser history that cannot be reloaded.
- The download link in search results.

### Security

- Extract text from documents in a Landlock sandbox on Linux.
- Update dependencies with 31 known vulnerabilities, and check for new ones every week.

## [0.1.1] - 2026-12-28

### Changed

- The container serves `/home`, so bookmarks and the trash can be shared with the desktop. Mount the directories at the
  same path as outside the container.

### Security

- Do not pass the environment, which holds secrets, on to `zip` when downloading directories.

## [0.1.0] - 2026-12-28

First release.

### Added

- Browse, upload, download, create, rename, move and trash files in your home directory.
- Text editor, Markdown preview, and editing of Office files with a document server.
- Search by file name, and in the content of documents.
- Bookmarks, multi-select and keyboard shortcuts.
- Login with OIDC, or without it in offline builds.
- WebDAV server, with a password and access rules for each client.
- Container image, and systemd units for running one instance per user.

[0.2.0]: https://github.com/jhthorsen/giraffepath/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/jhthorsen/giraffepath/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/jhthorsen/giraffepath/releases/tag/v0.1.0
