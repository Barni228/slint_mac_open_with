// macos_open.rs
//
// Catches the file(s) macOS opened this app with, both when the app is
// already running (warm) and on a fresh Finder "Open With" launch (cold).
//
// Two separate mechanisms are used, because neither one alone covers both
// cases on this version of Slint/winit:
//
// 1. WARM (app already running): a plain Apple Event handler for 'odoc'
//    (AEInstallEventHandler). This is reliable and doesn't touch AppKit's
//    delegate machinery at all.
//
// 2. COLD (fresh launch via Finder): empirically, the classic Apple Event
//    route above never catches this, no matter how early it's registered.
//    Only NSApplicationDelegate's `application:openURLs:` reliably receives
//    it. The obvious fix -- installing our own NSApplicationDelegate via
//    `app.setDelegate(...)` -- crashes, because winit 0.30.13 (what Slint
//    currently pulls in) registers its own internal delegate and swizzles
//    NSApplication's `sendEvent:` in a way that assumes its own delegate
//    object is still in place; replacing it panics deep in winit's event
//    dispatch on the very next event (confirmed, currently-open upstream
//    bug: https://github.com/rust-windowing/winit/issues/4458).
//
//    So instead of replacing the delegate object, we leave winit's own
//    delegate object in place (satisfying whatever internal checks it
//    does) and use the Objective-C runtime to add an `application:openURLs:`
//    method directly onto *its* class at runtime ("method swizzling" /
//    dynamic patching -- a standard, decades-old ObjC technique for
//    exactly this "I need to teach an existing delegate a new trick"
//    situation). `class_addMethod` is well-defined for adding a method to
//    an already-registered class; it doesn't require the class to be
//    freshly declared.
//
// Everything here is done via raw C FFI against libobjc and
// ApplicationServices, deliberately avoiding the objc2 crate family, to
// avoid a repeat of the winit-delegate situation and keep this on the same
// "stable, decades-old C API" footing as the Apple Event code, which is the
// part of this file that's actually been verified working on real hardware.
//
// Logging: every step below is logged both to stderr AND to a plain log
// file at ~/Library/Logs/video-open-template.log. When Finder/Launch
// Services cold-launches the app, the new process has no terminal attached
// at all -- stderr from that instance won't show up anywhere you're
// watching unless you tail the log file instead:
//   tail -f ~/Library/Logs/video-open-template.log

#![cfg(target_os = "macos")]

use std::ffi::{c_char, c_void, CStr, CString};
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

static FILE_OPENED_SENDER: OnceLock<Sender<String>> = OnceLock::new();

fn report_paths(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    if let Some(tx) = FILE_OPENED_SENDER.get() {
        let _ = tx.send(paths.join(", "));
    }
}

// =========================================================================
// Part 1: warm-launch path via the classic Apple Event Manager.
// =========================================================================

type OsErr = i16;
type OsType = u32;
type AeEventClass = OsType;
type AeEventId = OsType;
type AeKeyword = OsType;
type DescType = OsType;
type CarbonSize = isize;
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

/// Sets up the result channel. Call once, before anything else.
pub fn take_receiver() -> Receiver<String> {
    let (tx, rx) = channel();
    FILE_OPENED_SENDER
        .set(tx)
        .expect("take_receiver must only be called once");
    rx
}

/// (Re-)registers the Apple Event handler for 'odoc'. Safe to call more
/// than once. Handles the WARM (already running) case.
pub fn register_ae_handler() {
    let err = unsafe {
        AEInstallEventHandler(
            K_CORE_EVENT_CLASS,
            K_AE_OPEN_DOCUMENTS,
            handle_open_documents,
            0,
            0,
        )
    };
    log_line(&format!(
        "[macos_open] AEInstallEventHandler for 'odoc' returned {err}"
    ));
}

extern "C" fn handle_open_documents(
    the_apple_event: *const AeDesc,
    _reply: *mut AeDesc,
    _handler_refcon: SRefCon,
) -> OsErr {
    let the_apple_event = the_apple_event as usize;
    let result = std::panic::catch_unwind(|| unsafe {
        handle_open_documents_inner(the_apple_event as *const AeDesc)
    });
    match result {
        Ok(err) => err,
        Err(_) => {
            log_line("[macos_open] handle_open_documents panicked - see above for details");
            -50
        }
    }
}

unsafe fn handle_open_documents_inner(the_apple_event: *const AeDesc) -> OsErr {
    log_line("[macos_open] (AE) received an 'odoc' Apple Event");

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
    AECountItems(&list_desc, &mut count);

    let mut paths = Vec::new();
    for i in 1..=count {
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
        if let Ok(url_str) = std::str::from_utf8(&buf[..len]) {
            let path = file_url_to_path(url_str);
            log_line(&format!("[macos_open] (AE) item {i}: {path}"));
            paths.push(path);
        }
    }

    AEDisposeDesc(&mut list_desc);
    report_paths(paths);
    0
}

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

// =========================================================================
// Part 2: cold-launch path via method swizzling onto winit's existing
// NSApplicationDelegate class (raw libobjc runtime FFI).
// =========================================================================

type Id = *mut c_void;
type Sel = *mut c_void;
type Class = *mut c_void;
// The generic function-pointer type expected by class_addMethod. Real IMPs
// are cast to/from this via transmute at the call site.
type Imp = unsafe extern "C" fn();

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn object_getClass(obj: Id) -> Class;
    fn class_addMethod(cls: Class, name: Sel, imp: Imp, types: *const c_char) -> Boolean;

    // objc_msgSend is polymorphic in its real C signature; we transmute this
    // declaration to the specific signature needed at each call site below.
    fn objc_msgSend();
}

unsafe fn sel(name: &str) -> Sel {
    let c = CString::new(name).unwrap();
    let s = sel_registerName(c.as_ptr());
    // Leak the CString: selectors are interned/permanent for the process
    // lifetime, and sel_registerName does not copy the pointer's storage
    // duration requirements beyond the call, but we keep this simple and
    // deliberately leak rather than risk a dangling pointer.
    std::mem::forget(c);
    s
}

unsafe fn msg_send_id_noargs(receiver: Id, selector: Sel) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
    f(receiver, selector)
}

unsafe fn msg_send_u64_noargs(receiver: Id, selector: Sel) -> u64 {
    let f: unsafe extern "C" fn(Id, Sel) -> u64 = std::mem::transmute(objc_msgSend as *const ());
    f(receiver, selector)
}

unsafe fn msg_send_id_u64(receiver: Id, selector: Sel, arg: u64) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, u64) -> Id =
        std::mem::transmute(objc_msgSend as *const ());
    f(receiver, selector, arg)
}

unsafe fn msg_send_charptr_noargs(receiver: Id, selector: Sel) -> *const c_char {
    let f: unsafe extern "C" fn(Id, Sel) -> *const c_char =
        std::mem::transmute(objc_msgSend as *const ());
    f(receiver, selector)
}

unsafe fn ns_string_to_rust(ns_string: Id) -> Option<String> {
    if ns_string.is_null() {
        return None;
    }
    let ptr = msg_send_charptr_noargs(ns_string, sel("UTF8String"));
    if ptr.is_null() {
        return None;
    }
    Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
}

/// Adds an `application:openURLs:` method to whatever class `NSApp`'s
/// *current* delegate is (installed by winit itself), without changing
/// which object is the delegate. Call this after `AppWindow::new()` (i.e.
/// after winit has created NSApplication and set its own delegate).
pub fn install_open_urls_swizzle() {
    unsafe {
        let ns_application_class_name = CString::new("NSApplication").unwrap();
        let ns_app_class = objc_getClass(ns_application_class_name.as_ptr());
        if ns_app_class.is_null() {
            log_line("[macos_open] (swizzle) could not find NSApplication class");
            return;
        }

        let shared_app = msg_send_id_noargs(ns_app_class, sel("sharedApplication"));
        if shared_app.is_null() {
            log_line("[macos_open] (swizzle) sharedApplication returned nil");
            return;
        }

        let delegate = msg_send_id_noargs(shared_app, sel("delegate"));
        if delegate.is_null() {
            log_line("[macos_open] (swizzle) NSApp has no delegate yet - call this after AppWindow::new()");
            return;
        }

        let delegate_class = object_getClass(delegate);
        if delegate_class.is_null() {
            log_line("[macos_open] (swizzle) could not get delegate's class");
            return;
        }

        let selector = sel("application:openURLs:");
        // "v@:@@" = void return; self, _cmd, and two object args.
        let types = CString::new("v@:@@").unwrap();
        let imp: Imp = std::mem::transmute(application_open_urls as *const ());
        let added = class_addMethod(delegate_class, selector, imp, types.as_ptr());
        std::mem::forget(types);

        log_line(&format!(
            "[macos_open] (swizzle) class_addMethod application:openURLs: -> added={added}"
        ));
    }
}

/// The IMP for `application:openURLs:`, matching the ObjC method signature
/// `- (void)application:(NSApplication *)application openURLs:(NSArray<NSURL *> *)urls;`
/// i.e. C signature `void fn(id self, SEL _cmd, id application, id urls)`.
extern "C" fn application_open_urls(_this: Id, _cmd: Sel, _application: Id, urls: Id) {
    let result = std::panic::catch_unwind(|| unsafe { application_open_urls_inner(urls) });
    if result.is_err() {
        log_line("[macos_open] application_open_urls panicked - see above for details");
    }
}

unsafe fn application_open_urls_inner(urls: Id) {
    if urls.is_null() {
        log_line("[macos_open] (swizzle) application:openURLs: called with nil array");
        return;
    }

    let count = msg_send_u64_noargs(urls, sel("count"));
    log_line(&format!(
        "[macos_open] (swizzle) application:openURLs: called with {count} url(s)"
    ));

    let mut paths = Vec::new();
    for i in 0..count {
        let url = msg_send_id_u64(urls, sel("objectAtIndex:"), i);
        if url.is_null() {
            continue;
        }
        let abs_string = msg_send_id_noargs(url, sel("absoluteString"));
        if let Some(s) = ns_string_to_rust(abs_string) {
            let path = file_url_to_path(&s);
            log_line(&format!("[macos_open] (swizzle) url {i} -> {path}"));
            paths.push(path);
        }
    }

    report_paths(paths);
}
