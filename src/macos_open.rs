// macos_open.rs
//
// Catches the file(s) macOS opened this app with -- both on a cold launch
// (Finder "Open With" when the app wasn't already running) and while the
// app is already running (a later "Open With").
//
// Why this approach, and why the previous one (raw AEInstallEventHandler)
// didn't work for cold launch:
//
// macOS delivers "open this document" requests as an Apple Event
// ('aevt'/'odoc'), not as argv, regardless of whether the app was already
// running. AppKit's own framework code installs *its own* internal handler
// for that event extremely early -- as part of NSApplication's own static
// setup, before our Rust `main()` even starts running. On a cold launch,
// the very first open-document event is delivered to *that* handler. Since
// nothing had set an NSApplicationDelegate implementing the open-file
// delegate method (winit deliberately never installs one -- see
// https://docs.rs/winit/latest/winit/platform/macos/index.html), AppKit's
// handler finds nowhere to forward it and falls back to a generic "can't
// open this format" dialog. By the time our own Rust code runs and installs
// a handler of its own, that one-shot cold-launch event has already been
// received and replied to -- there's no way to register fast enough to
// win that race.
//
// The fix (and this is exactly what winit's own docs recommend for this
// kind of "niche" AppKit functionality): don't try to intercept the Apple
// Event ourselves at all. Just set a normal NSApplicationDelegate
// implementing `application(_:openURLs:)`. AppKit's own pre-installed
// handler is *designed* to forward to that -- it doesn't need to win any
// race, it just needs a delegate to exist by the time the event is
// processed (i.e. once our event loop starts running), which it does,
// since we set the delegate synchronously before calling `ui.run()`.

#![cfg(target_os = "macos")]

use std::io::Write;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{NSApplication, NSApplicationDelegate};
use objc2_foundation::{MainThreadMarker, NSArray, NSObjectProtocol, NSURL};

/// Logs both to stderr AND to a plain log file at
/// ~/Library/Logs/video-open-template.log. When Finder cold-launches the
/// app, the new process has no terminal attached at all, so stderr from
/// that instance won't show up anywhere you're watching -- tail the log
/// file instead:
///   tail -f ~/Library/Logs/video-open-template.log
pub fn log_line(msg: &str) {
    eprintln!("{msg}");
    let _ = (|| -> std::io::Result<()> {
        let home = std::env::var("HOME").map_err(|_| std::io::ErrorKind::NotFound)?;
        let log_dir = std::path::Path::new(&home).join("Library/Logs");
        std::fs::create_dir_all(&log_dir)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("video-open-template.log"))?;
        writeln!(file, "{msg}")
    })();
}

static FILE_OPENED_SENDER: OnceLock<Sender<String>> = OnceLock::new();

declare_class!(
    struct AppDelegate;

    unsafe impl ClassType for AppDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "VideoOpenTemplateAppDelegate";
    }

    impl DeclaredClass for AppDelegate {}

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[method(application:openURLs:)]
        fn application_open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            log_line(&format!(
                "[macos_open] application:openURLs: called with {} url(s)",
                urls.len()
            ));

            let mut paths = Vec::new();
            for url in urls.iter() {
                // absoluteString() is non-optional (every NSURL has one),
                // unlike path() which is nullable for non-file URLs, so this
                // is the more defensive way to pull a string out.
                let s = unsafe { url.absoluteString() };
                let path = s
                    .map(|s| file_url_to_path(&s.to_string()))
                    .unwrap_or_default();
                log_line(&format!("[macos_open] url -> {path}"));
                paths.push(path);
            }

            if !paths.is_empty() {
                if let Some(tx) = FILE_OPENED_SENDER.get() {
                    let _ = tx.send(paths.join(", "));
                }
            }
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send_id![super(mtm.alloc().set_ivars(())), init] }
    }
}

/// Sets up the result channel and installs our NSApplicationDelegate.
///
/// Call this once, on the main thread, AFTER `AppWindow::new()` (i.e. after
/// winit's window/backend creation) and BEFORE `ui.run()`. This ordering
/// matches winit's own documented guidance: "Important: Call
/// sharedApplication after EventLoop::new, doing it before is not yet
/// supported."
///
/// Returns a `Receiver<String>` you should read from a background thread;
/// forward results to the UI via `slint::invoke_from_event_loop`, since the
/// delegate method fires on the main thread and you don't want to touch
/// Slint state directly from inside it (also true in general for
/// NSApplicationDelegate callbacks).
pub fn install() -> Receiver<String> {
    let (tx, rx) = channel();
    FILE_OPENED_SENDER
        .set(tx)
        .expect("install must only be called once");

    let mtm =
        MainThreadMarker::new().expect("macos_open::install must be called on the main thread");
    let delegate = AppDelegate::new(mtm);
    let app = NSApplication::sharedApplication(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    // The delegate must live for the whole process; NSApplication only
    // holds a weak/unretained reference to its delegate in some
    // configurations, so we intentionally leak our strong reference here
    // rather than letting it drop at the end of this function.
    std::mem::forget(delegate);

    log_line("[macos_open] NSApplicationDelegate installed");

    rx
}

/// Converts a `file:///...` URL string into a plain filesystem path,
/// decoding percent-escapes.
fn file_url_to_path(url: &str) -> String {
    let stripped = url.strip_prefix("file://").unwrap_or(url);
    percent_decode(stripped)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
