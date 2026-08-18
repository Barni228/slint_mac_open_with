# mac-open-with

Example of how to support the MacOS Finder "Open With" button with rust slint app

## Package for macOS

```sh
cargo install cargo-packager --locked   # once
cargo packager --release
```

This produces `Mac Open With.app` (and a `.dmg`) with `CFBundleDocumentTypes`
entries for `mp4`, `mov`, `mkv`, `avi`, `webm`, `wmv`, `flv`, and a few others,
each with `role = "viewer"`. That's what makes it show up in Finder's right-click
**Open With** menu for those file types without becoming the default handler.

## Releasing

```sh
cargo install cargo-release --locked   # once
cargo release patch --execute          # or minor / major
```

This bumps the version, commits, tags (`vX.Y.Z`), and pushes. The tag push
triggers [.github/workflows/release.yml](.github/workflows/release.yml),
which builds macOS and Windows packages with `cargo-packager` and attaches
them to a new GitHub Release for that tag.

## "App is damaged and can't be opened" (downloaded builds)

The `.dmg`/`.app` files on GitHub Releases aren't signed with a paid Apple
Developer ID or notarized by Apple. macOS adds `com.apple.quarantine` to
browser downloads, so Gatekeeper may show "is damaged and can't be opened".
The app isn't actually broken.

To run it anyway:

```sh
xattr -cr "/Applications/Mac Open With.app"
```

(or wherever you moved it), then open it normally.

## Test the "Open With" flow

1. `cargo packager --release`
2. Move/copy `Mac Open With.app` to `/Applications` (or anywhere Finder
   can see it — Launch Services needs to index it at least once).
3. Right-click any `.mp4`/`.mov`/etc. file → **Open With** → your app should
   be listed (not as the bolded default).
4. Click it. The app should launch and show the file's path.
5. With the app already running, right-click another video → **Open With**
   → your app again. The window should update to the new path (same running
   instance, no relaunch).

## How the file-open detection works (the important bit)

macOS delivers opened files to a running (or freshly launched) app via the
`NSApplicationDelegate` method `application:openURLs:`, not via `argv`.

Slint uses `winit` for windowing on macOS, and `winit` installs its own
private `NSApplicationDelegate` object. Replacing that delegate outright
(e.g. via `app.setDelegate(...)`) crashes, because winit's internal event
dispatch assumes its own delegate instance is still in place (see
https://github.com/rust-windowing/winit/issues/4458).

So instead of replacing the delegate object, `src/macos_open.rs` leaves
winit's delegate object in place and uses the Objective-C runtime
(`class_addMethod`, raw FFI against `libobjc` — deliberately avoiding the
`objc2` crate family) to add an `application:openURLs:` method directly onto
_its_ class at runtime ("method swizzling"). When AppKit calls that method
with the opened file URLs, the handler extracts their filesystem paths and
sends them to the UI thread over an `mpsc` channel, which picks them up via
`slint::invoke_from_event_loop` and sets `opened-path` on the Slint window.

The swizzle is installed in `main.rs` **after** `AppWindow::new()` (i.e.
after winit has created `NSApplication` and set its own delegate — the
method is added to that delegate's class, not a freshly declared one) and
before `ui.run()` starts Slint's event loop.

The `std::env::args().nth(1)` check in `main.rs` is only there for local
testing convenience (e.g. `cargo run -- file.mp4`) and for Windows — it is
not used by macOS's "Open With".

### Logging

Every step of the swizzle/handler is logged both to stderr and to a plain
log file, since Finder-launched processes have no attached terminal:

```sh
tail -f ~/Library/Logs/mac-open-with.log
```

If you select many files at once and do Open With, this app will show all of them in comma separated way
But if those files have different file extensions (`mp4` and `mkv`) then this will display one of those files
