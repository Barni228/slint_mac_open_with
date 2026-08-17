// macos_open.rs
//
// Installs a low-level Apple Event handler for the "open documents" event
// (kCoreEventClass/kAEOpenDocuments, four-char codes 'aevt'/'odoc'). This is
// the mechanism macOS actually uses when a file is opened via Finder's
// "Open With" menu, or when the app itself is launched by double-clicking a
// file it's registered for. It arrives as an Apple Event -- NOT as a
// command-line argument -- regardless of whether the app was already
// running or was freshly launched by Launch Services.
//
// We hook this directly at the Apple Event Manager level
// (AEInstallEventHandler) rather than via NSApplicationDelegate's
// `application(_:openFile:)`. Note that winit (which Slint uses for
// windowing on macOS) deliberately does NOT install an NSApplicationDelegate
// at all, so there's nothing to conflict with there -- but hooking at the
// Apple Event Manager level is still the right call since it doesn't depend
// on any particular GUI toolkit's delegate setup. It relies on the app's
// main run loop pumping (which winit/Slint's event loop does), so this is
// installed before starting the Slint event loop, and results are routed to
// the UI thread via slint::invoke_from_event_loop.
//
// Logging: every step below is logged both to stderr AND to a plain log
// file at ~/Library/Logs/video-open-template.log. This matters because when
// Finder/Launch Services cold-launches the app (as opposed to you running it
// from a terminal), the new process has no terminal attached at all --
// stderr from that instance won't show up anywhere you're watching unless
// you tail the log file instead. Use:
//   tail -f ~/Library/Logs/video-open-template.log
// while testing a cold "Open With" launch (fully quit the app first).

#![cfg(target_os = "macos")]

use std::ffi::c_void;
use std::io::Write;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;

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

// ---- Minimal Apple Event Manager FFI (AEDataModel.h / AEInteraction.h) ----
// These signatures are part of the stable, decades-old Carbon Apple Event
// Manager API, still shipped in ApplicationServices.framework on modern
// macOS (arm64 + x86_64).

type OsErr = i16;
type OsType = u32;
type AeEventClass = OsType;
type AeEventId = OsType;
type AeKeyword = OsType;
type DescType = OsType;
type CarbonSize = isize; // `Size` is `long`, which is 8 bytes on 64-bit macOS
type Boolean = u8;
type SRefCon = isize;

#[repr(C)]
struct AeDesc {
    descriptor_type: DescType,
    data_handle: *mut c_void,
}

impl AeDesc {
    const fn null() -> Self {
        AeDesc {
            descriptor_type: 0,
            data_handle: std::ptr::null_mut(),
        }
    }
}

const fn four_char_code(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const KEY_DIRECT_OBJECT: AeKeyword = 0x2D2D2D2D; // '----'
const TYPE_AE_LIST: DescType = 0x6C697374; // 'list'
const TYPE_FILE_URL: DescType = 0x6675726C; // 'furl'
const K_CORE_EVENT_CLASS: AeEventClass = 0x61657674; // 'aevt'
const K_AE_OPEN_DOCUMENTS: AeEventId = 0x6F646F63; // 'odoc'

type AeEventHandlerProcPtr = extern "C" fn(
    the_apple_event: *const AeDesc,
    reply: *mut AeDesc,
    handler_refcon: SRefCon,
) -> OsErr;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AEInstallEventHandler(
        the_ae_event_class: AeEventClass,
        the_ae_event_id: AeEventId,
        handler: AeEventHandlerProcPtr,
        handler_refcon: SRefCon,
        is_sys_handler: Boolean,
    ) -> OsErr;

    fn AEGetParamDesc(
        the_apple_event: *const AeDesc,
        the_ae_keyword: AeKeyword,
        desired_type: DescType,
        result: *mut AeDesc,
    ) -> OsErr;

    fn AECountItems(the_ae_desc_list: *const AeDesc, the_count: *mut i64) -> OsErr;

    // AEGetNthPtr reads a list item's raw bytes straight into a
    // caller-supplied fixed buffer (like AEGetNthDesc + AEGetDescDataSize +
    // AEGetDescData combined, but without needing to trust the exact byte
    // width of the classic Carbon `Size` type for a dynamic allocation --
    // we just clamp whatever `actual_size` comes back to our own buffer's
    // known Rust-side length before touching it).
    fn AEGetNthPtr(
        the_ae_desc_list: *const AeDesc,
        index: i64,
        desired_type: DescType,
        the_ae_keyword: *mut AeKeyword,
        type_code: *mut DescType,
        data_ptr: *mut c_void,
        maximum_size: CarbonSize,
        actual_size: *mut CarbonSize,
    ) -> OsErr;

    fn AEDisposeDesc(the_ae_desc: *mut AeDesc) -> OsErr;
}

static FILE_OPENED_SENDER: OnceLock<Sender<String>> = OnceLock::new();

/// Sets up the result channel. Call this once, before starting the Slint
/// event loop. Returns a `Receiver<String>` you should read from a
/// background thread; forward results to the UI via
/// `slint::invoke_from_event_loop`, since the handler fires on the main
/// thread during Apple Event dispatch and you don't want to touch Slint
/// state directly from inside the extern "C" callback.
pub fn take_receiver() -> Receiver<String> {
    let (tx, rx) = channel();
    FILE_OPENED_SENDER
        .set(tx)
        .expect("take_receiver must only be called once");
    rx
}

/// (Re-)registers our Apple Event handler for 'odoc'. Safe/idempotent to
/// call more than once -- AEInstallEventHandler always replaces whatever
/// handler was previously registered for the same event class/id, so the
/// most recent call wins. This matters because AppKit installs its own
/// default 'odoc' handler somewhere during NSApplication's startup (which
/// silently fails, since winit's delegate doesn't implement
/// `application(_:openFile:)`), and if that happens *after* we register,
/// it overrides us. Call this both right before `ui.run()` and again a
/// short time after the event loop is running, to win regardless of
/// exactly when AppKit does its own (re-)registration.
pub fn register_handler() {
    let err = unsafe {
        AEInstallEventHandler(
            K_CORE_EVENT_CLASS,
            K_AE_OPEN_DOCUMENTS,
            handle_open_documents,
            0,
            0, // false -- this is a per-application handler, not a system-wide one
        )
    };
    // Logged to stderr. Run the packaged binary directly from Terminal
    // (Contents/MacOS/<binary>) to see this, or `log stream --predicate
    // 'process == "<binary>"'` in another Terminal tab while you test.
    log_line(&format!(
        "[macos_open] AEInstallEventHandler for 'odoc' returned {err}"
    ));
}

// Any Rust panic unwinding across an `extern "C"` boundary is undefined
// behavior and can silently abort the process without you ever seeing why.
// We wrap the whole body in catch_unwind so a bug in here becomes a logged
// error + a clean "handler failed" reply instead of a mystery crash.
extern "C" fn handle_open_documents(
    the_apple_event: *const AeDesc,
    _reply: *mut AeDesc,
    _handler_refcon: SRefCon,
) -> OsErr {
    let the_apple_event = the_apple_event as usize; // Send-safe to move into the closure
    let result = std::panic::catch_unwind(|| unsafe {
        handle_open_documents_inner(the_apple_event as *const AeDesc)
    });
    match result {
        Ok(err) => err,
        Err(_) => {
            log_line(&format!(
                "[macos_open] handle_open_documents panicked - see above for details"
            ));
            -50 // paramErr, a generic "something was wrong with the arguments" code
        }
    }
}

unsafe fn handle_open_documents_inner(the_apple_event: *const AeDesc) -> OsErr {
    log_line(&format!("[macos_open] received an 'odoc' Apple Event"));

    let mut list_desc = AeDesc::null();
    let err = AEGetParamDesc(
        the_apple_event,
        KEY_DIRECT_OBJECT,
        TYPE_AE_LIST,
        &mut list_desc,
    );
    if err != 0 {
        log_line(&format!(
            "[macos_open] AEGetParamDesc failed with OSErr {err}"
        ));
        return err;
    }

    let mut count: i64 = 0;
    let count_err = AECountItems(&list_desc, &mut count);
    log_line(&format!(
        "[macos_open] AECountItems -> err={count_err}, count={count}"
    ));

    let mut paths = Vec::new();
    for i in 1..=count {
        // PATH_MAX on macOS is 1024; this leaves generous headroom for a
        // percent-encoded file:// URL. Using a fixed buffer (rather than
        // sizing a Vec from AEGetDescDataSize's return value) means we never
        // have to trust the exact byte-width of the classic Carbon `Size`
        // type for an allocation size.
        let mut buf = [0u8; 4096];
        let mut keyword: AeKeyword = 0;
        let mut type_code: DescType = 0;
        let mut actual_size: CarbonSize = 0;

        let item_err = AEGetNthPtr(
            &list_desc,
            i,
            TYPE_FILE_URL,
            &mut keyword,
            &mut type_code,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as CarbonSize,
            &mut actual_size,
        );

        if item_err != 0 {
            log_line(&format!(
                "[macos_open] AEGetNthPtr({i}) failed with OSErr {item_err}"
            ));
            continue;
        }

        let len = (actual_size.max(0) as usize).min(buf.len());
        match std::str::from_utf8(&buf[..len]) {
            Ok(url_str) => {
                let path = file_url_to_path(url_str);
                log_line(&format!("[macos_open] item {i}: {path}"));
                paths.push(path);
            }
            Err(e) => {
                log_line(&format!("[macos_open] item {i}: not valid UTF-8 ({e})"));
            }
        }
    }

    AEDisposeDesc(&mut list_desc);

    if paths.is_empty() {
        log_line(&format!(
            "[macos_open] no file paths extracted from the event"
        ));
    } else if let Some(tx) = FILE_OPENED_SENDER.get() {
        let _ = tx.send(paths.join(", "));
    }

    0 // noErr
}

/// Converts a `file:///...` URL (as delivered for typeFileURL items) into a
/// plain filesystem path, decoding percent-escapes.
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

// Silence "unused" warning for the helper - kept for clarity/documentation
// of how the four-char codes above were derived.
#[allow(dead_code)]
const _CHECK_ODOC: u32 = four_char_code(b"odoc");
