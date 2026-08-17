# video-open-template

Rust + Slint app that shows the path of whatever video file it was opened
with, packaged via `cargo-packager` and registered as an *optional* Finder
"Open With" handler for common video extensions (not the default app).

## Build & run locally

```sh
cargo run
```

You should see a window with a placeholder message.

To simulate a file being opened (dev-only convenience, see caveat below):

```sh
cargo run -- /path/to/some/video.mp4
```

## Package for macOS

```sh
cargo install cargo-packager --locked   # once
cargo build --release
cargo packager --release
```

This produces `Video Path Viewer.app` (and a `.dmg`) with `CFBundleDocumentTypes`
entries for `mp4`, `mov`, `mkv`, `avi`, `webm`, `wmv`, `flv`, and a few others,
each with `role = "viewer"`. That's what makes it show up in Finder's right-click
**Open With** menu for those file types without becoming the default handler.

### Codesigning (Apple Silicon)

Same issue you hit before: after `cargo packager` runs, Launch Services can
reject the bundle until it's fully re-signed:

```sh
codesign --force --deep --sign - "path/to/Video Path Viewer.app"
```

Run that after every `cargo packager` invocation (or fold it into
`beforeEachPackageCommand`/a post-build script if you want it automatic).

## Test the "Open With" flow

1. `cargo packager --release`, then codesign as above.
2. Move/copy `Video Path Viewer.app` to `/Applications` (or anywhere Finder
   can see it — Launch Services needs to index it at least once).
3. Right-click any `.mp4`/`.mov`/etc. file → **Open With** → your app should
   be listed (not as the bolded default).
4. Click it. The app should launch and show the file's path.
5. With the app already running, right-click another video → **Open With**
   → your app again. The window should update to the new path (same running
   instance, no relaunch).

## How the file-open detection works (the important bit)

macOS does **not** pass the opened file as `argv` when Launch Services starts
your app from Finder — it delivers an Apple Event
(`kCoreEventClass`/`kAEOpenDocuments`, four-char codes `'aevt'`/`'odoc'`).
This is true whether the app was just launched or was already running.

Slint uses `winit` for windowing on macOS, and `winit` installs its own
private `NSApplicationDelegate` that doesn't expose
`application(_:openFile:)`. So instead of fighting over the delegate, this
template hooks the Apple Event Manager directly
(`AEInstallEventHandler` in `src/macos_open.rs`), which sits *below*
`NSApplication`'s delegate dispatch and works regardless of what toolkit
owns the window. It's the same mechanism SDL2/GLFW-style Cocoa apps have
used for decades to get file-open support without a full document-based
app architecture.

The handler is installed in `main.rs` **before** `ui.run()` starts Slint's
event loop, and results are shipped to the UI thread through a channel +
`slint::invoke_from_event_loop`.

The `std::env::args().nth(1)` check in `main.rs` is only there for local
testing convenience (e.g. `cargo run -- file.mp4`, or `open -a` invocations
in some edge cases) — don't rely on it as the real mechanism.

## Known caveats / things to verify on real hardware

I don't have a Mac to test this on, so please verify these when you run it:

- **The Apple Event handler itself.** The FFI bindings in `macos_open.rs`
  are hand-written against the stable, decades-old Apple Event Manager API
  (`ApplicationServices.framework`), which I'm fairly confident about
  structurally — but I could not compile or run this against a real macOS
  target in this sandbox (no Mac available, and this environment's Rust
  toolchain is too old to even resolve modern Slint's dependency tree, let
  alone cross-compile for Apple targets). Treat it as a strong first draft,
  not a guaranteed-correct binary.
- **Multiple files at once.** If someone selects several videos and does
  "Open With" on all of them, the handler collects all paths and joins them
  with `, ` for display — you may want different behavior (e.g. a list).
- **cargo-packager's `file-associations` role.** `role = "viewer"` is what
  keeps this from being treated as the type's owner/editor. cargo-packager
  doesn't expose `LSHandlerRank` directly; if it still gets offered as the
  *default* on some systems (e.g. if it's literally the only app registered
  for that extension), you may want to inspect the generated
  `Info.plist` inside the `.app` bundle and adjust by hand, or pass a
  custom `info-plist-path` in `[package.metadata.packager.macos]`.
