//! macOS "open with Haven" support.
//!
//! Finder does not pass double-clicked files as command-line arguments; it sends
//! an Apple Event that AppKit turns into `application:openFiles:` on the app
//! delegate. winit's delegate does not implement that method, so we add it at
//! runtime and hand the paths to the same loopback channel that a second launch
//! uses on Windows (see `spawn_ipc` in app.rs). No extra crates are needed.
//!
//! The handler has to exist before AppKit delivers the open event, which on a
//! cold launch happens before the window is created. So `install_early` hooks
//! `-[NSApplication setDelegate:]` and adds `application:openFiles:` to whatever
//! delegate winit installs, the moment it is installed.

use std::ffi::{c_char, c_void, CStr};
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Once, OnceLock};

use crate::app::{request_window, WindowRequest};
use crate::engine::Engine;
use eframe::egui;
use std::time::Duration;

type Id = *mut c_void;
type Sel = *const c_void;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn object_getClass(obj: Id) -> Id;
    fn class_addMethod(cls: Id, name: Sel, imp: *const c_void, types: *const c_char) -> u8;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
    fn objc_msgSend();
    fn class_getInstanceMethod(cls: Id, name: Sel) -> *mut c_void;
    fn method_setImplementation(m: *mut c_void, imp: *const c_void) -> *const c_void;
    // Large struct returns (NSRect) use the _stret entry point on Intel only.
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
}

/// `NSRect` / `CGRect`: origin then size, all doubles.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NsRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[repr(C)]
struct NsPoint {
    x: f64,
    y: f64,
}

static ORIG_SET_DELEGATE: AtomicUsize = AtomicUsize::new(0);
static STATUS_ITEM: AtomicUsize = AtomicUsize::new(0);
static RESTORE_OBSERVER_WINDOW: AtomicUsize = AtomicUsize::new(0);
static STATUS_MENU: AtomicUsize = AtomicUsize::new(0);
static STATUS_TARGET: AtomicUsize = AtomicUsize::new(0);
static MENU_BAR_ONLY: AtomicBool = AtomicBool::new(false);
static OUTSIDE_CLICKS: AtomicUsize = AtomicUsize::new(0);
static STATUS_ACTIONS: OnceLock<(Engine, egui::Context)> = OnceLock::new();
static MENU_READY: Once = Once::new();
static HOOK: Once = Once::new();

unsafe fn sel(name: &CStr) -> Sel {
    sel_registerName(name.as_ptr())
}

unsafe fn msg_id(obj: Id, name: &CStr) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name))
}

unsafe fn msg_usize(obj: Id, name: &CStr) -> usize {
    let f: unsafe extern "C" fn(Id, Sel) -> usize =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name))
}

unsafe fn msg_id_usize(obj: Id, name: &CStr, arg: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, usize) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name), arg)
}

unsafe fn msg_cstr(obj: Id, name: &CStr) -> *const c_char {
    let f: unsafe extern "C" fn(Id, Sel) -> *const c_char =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name))
}

unsafe fn msg_void_isize(obj: Id, name: &CStr, arg: isize) {
    let f: unsafe extern "C" fn(Id, Sel, isize) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name), arg)
}

unsafe fn msg_void_bool(obj: Id, name: &CStr, arg: i8) {
    let f: unsafe extern "C" fn(Id, Sel, i8) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name), arg)
}

unsafe fn msg_void_id(obj: Id, name: &CStr, arg: Id) {
    let f: unsafe extern "C" fn(Id, Sel, Id) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name), arg)
}



#[cfg(target_arch = "aarch64")]
unsafe fn msg_rect(obj: Id, name: &CStr) -> NsRect {
    let f: unsafe extern "C" fn(Id, Sel) -> NsRect =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name))
}

#[cfg(target_arch = "x86_64")]
unsafe fn msg_rect(obj: Id, name: &CStr) -> NsRect {
    let f: unsafe extern "C" fn(*mut NsRect, Id, Sel) =
        std::mem::transmute(objc_msgSend_stret as unsafe extern "C" fn());
    let mut out = NsRect::default();
    f(&mut out, obj, sel(name));
    out
}

unsafe fn msg_id_id_id(obj: Id, name: &CStr, a: Id, b: Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id, Id) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(obj, sel(name), a, b)
}

/// SF Symbol image for the status item (macOS 11+); null when unavailable.
unsafe fn status_symbol() -> Id {
    let cls = objc_getClass(c"NSImage".as_ptr());
    if cls.is_null() {
        return std::ptr::null_mut();
    }
    // Older systems do not have the selector; messaging it would crash.
    let responds: unsafe extern "C" fn(Id, Sel, Sel) -> i8 =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    if responds(
        cls,
        sel(c"respondsToSelector:"),
        sel(c"imageWithSystemSymbolName:accessibilityDescription:"),
    ) == 0
    {
        return std::ptr::null_mut();
    }
    msg_id_id_id(
        cls,
        c"imageWithSystemSymbolName:accessibilityDescription:",
        ns_string("waveform"), // static sound-wave glyph, adapts to light/dark menu bars
        ns_string("Haven"),
    )
}

unsafe fn ns_string(text: &str) -> Id {
    let Ok(text) = std::ffi::CString::new(text) else {
        return std::ptr::null_mut();
    };
    let f: unsafe extern "C" fn(Id, Sel, *const c_char) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    f(
        objc_getClass(c"NSString".as_ptr()),
        sel(c"stringWithUTF8String:"),
        text.as_ptr(),
    )
}

extern "C" fn status_play(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((engine, ctx)) = STATUS_ACTIONS.get() {
        engine.toggle();
        ctx.request_repaint_after(Duration::from_millis(40));
    }
}

extern "C" fn status_prev(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((engine, ctx)) = STATUS_ACTIONS.get() {
        engine.prev();
        ctx.request_repaint();
    }
}

extern "C" fn status_next(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((engine, ctx)) = STATUS_ACTIONS.get() {
        engine.next();
        ctx.request_repaint();
    }
}

extern "C" fn status_show(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        show_player_window();
        request_window(ctx, WindowRequest::Restore);
    }
}

extern "C" fn status_mini(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        show_player_window();
        request_window(ctx, WindowRequest::MiniPlayer);
    }
}

extern "C" fn status_quit(_this: Id, _cmd: Sel, _sender: Id) {
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

unsafe fn player_window(app: Id) -> Id {
    let windows = msg_id(app, c"windows");
    for i in 0..msg_usize(windows, c"count") {
        let window = msg_id_usize(windows, c"objectAtIndex:", i);
        let title = msg_cstr(msg_id(window, c"title"), c"UTF8String");
        if !title.is_null() {
            let name = CStr::from_ptr(title).to_bytes();
            if name == b"Haven" || name.starts_with("Haven — ".as_bytes()) {
                return window;
            }
        }
    }
    std::ptr::null_mut()
}

pub fn show_player_window() {
    unsafe {
        let app = msg_id(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication");
        let window = player_window(app);
        if !window.is_null() {
            install_restore_callback(window);
            msg_void_bool(window, c"setIgnoresMouseEvents:", 0);
            msg_void_bool(window, c"setHasShadow:", 0);
            msg_void_bool(app, c"activateIgnoringOtherApps:", 1);
            msg_void_id(window, c"deminiaturize:", std::ptr::null_mut());
            msg_void_id(window, c"makeKeyAndOrderFront:", std::ptr::null_mut());
        }
    }
}

pub fn outside_click_count() -> usize {
    OUTSIDE_CLICKS.load(Ordering::Relaxed)
}

fn record_outside_click() {
    OUTSIDE_CLICKS.fetch_add(1, Ordering::Relaxed);
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        ctx.request_repaint();
    }
}

unsafe fn install_popup_click_monitors() {
    // Observe mouse-down in Haven and in other apps without activating the popup.
    const MOUSE_DOWN: usize = (1 << 1) | (1 << 3) | (1 << 25);
    let events = objc_getClass(c"NSEvent".as_ptr());
    let global = block2::RcBlock::new(|_: Id| {
        let item = STATUS_ITEM.load(Ordering::Relaxed) as Id;
        let window = msg_id(msg_id(item, c"button"), c"window");
        if !window.is_null() {
            let mouse_location: unsafe extern "C" fn(Id, Sel) -> NsPoint =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let NsPoint { x, y } =
                mouse_location(objc_getClass(c"NSEvent".as_ptr()), sel(c"mouseLocation"));
            let frame = msg_rect(window, c"frame");
            if x >= frame.x && x < frame.x + frame.w && y >= frame.y && y < frame.y + frame.h {
                return;
            }
        }
        record_outside_click();
    });
    let local = block2::RcBlock::new(|event: Id| {
        let window = msg_id(event, c"window");
        let status_item = STATUS_ITEM.load(Ordering::Relaxed) as Id;
        let icon_window = msg_id(msg_id(status_item, c"button"), c"window");
        let title = msg_cstr(msg_id(window, c"title"), c"UTF8String");
        let inside = !title.is_null()
            && CStr::from_ptr(title).to_bytes() == crate::app::STATUS_WINDOW_TITLE.as_bytes();
        if !inside && (window.is_null() || window != icon_window) {
            record_outside_click();
        }
        event
    });
    let add: unsafe extern "C" fn(Id, Sel, usize, *const c_void) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    add(events, sel(c"addGlobalMonitorForEventsMatchingMask:handler:"), MOUSE_DOWN,
        std::ptr::from_ref(&*global).cast());
    add(events, sel(c"addLocalMonitorForEventsMatchingMask:handler:"), MOUSE_DOWN,
        std::ptr::from_ref(&*local).cast());
}

pub fn reveal_status_window(title: &str) -> bool {
    unsafe {
        let app = msg_id(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication");
        let windows = msg_id(app, c"windows");
        for index in 0..msg_usize(windows, c"count") {
            let window = msg_id_usize(windows, c"objectAtIndex:", index);
            let name = msg_cstr(msg_id(window, c"title"), c"UTF8String");
            if !name.is_null() && CStr::from_ptr(name).to_bytes() == title.as_bytes() {
                let is_visible: unsafe extern "C" fn(Id, Sel) -> bool =
                    std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
                if !is_visible(window, sel(c"isVisible")) {
                    msg_void_bool(window, c"setHasShadow:", 0);
                    msg_void_isize(window, c"setAnimationBehavior:", 2);
                    // Make the popup key so AppKit reports real focus changes.
                    // Ordering it front alone leaves it non-key even while its
                    // controls receive clicks.
                    msg_void_bool(app, c"activateIgnoringOtherApps:", 1);
                    msg_void_id(window, c"makeKeyAndOrderFront:", std::ptr::null_mut());
                    return true;
                }
                return false;
            }
        }
    }
    false
}

extern "C" fn status_click(_this: Id, _cmd: Sel, button: Id) {
    let Some((_, ctx)) = STATUS_ACTIONS.get() else { return };
    unsafe {
        let app = msg_id(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication");
        let event = msg_id(app, c"currentEvent");
        let menu = STATUS_MENU.load(Ordering::SeqCst) as Id;
        if msg_usize(event, c"type") == 4 && !menu.is_null() {
            let popup: unsafe extern "C" fn(Id, Sel, Id, Id, Id) =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            popup(objc_getClass(c"NSMenu".as_ptr()), sel(c"popUpContextMenu:withEvent:forView:"),
                menu, event, button);
            return;
        }
        let icon_window = msg_id(button, c"window");
        let screen = msg_id(icon_window, c"screen");
        let screen = if screen.is_null() {
            msg_id(objc_getClass(c"NSScreen".as_ptr()), c"mainScreen")
        } else {
            screen
        };
        let screens = msg_id(objc_getClass(c"NSScreen".as_ptr()), c"screens");
        let anchor = if !screen.is_null() && msg_usize(screens, c"count") > 0 {
            let primary = msg_rect(msg_id_usize(screens, c"objectAtIndex:", 0), c"frame");
            let area = msg_rect(screen, c"visibleFrame");
            let width = crate::app::MINI_PLAYER_SIZE[0] as f64;
            let (left, top) = if icon_window.is_null() {
                (area.x + area.w - width, area.y + area.h)
            } else {
                let icon = msg_rect(icon_window, c"frame");
                (icon.x + (icon.w - width) / 2.0, icon.y.min(area.y + area.h))
            };
            let left = left.clamp(area.x, (area.x + area.w - width).max(area.x));
            Some([left as f32, (primary.y + primary.h - top + 2.0) as f32])
        } else {
            None
        };
        if let Some(anchor) = anchor {
            request_window(ctx, WindowRequest::StatusPlayer(anchor));
        }
    }
}

extern "C" fn did_deminiaturize(_this: Id, _cmd: Sel, notification: Id) {
    unsafe {
        let window = msg_id(notification, c"object");
        msg_void_bool(window, c"setIgnoresMouseEvents:", 0);
        msg_void_bool(window, c"setHasShadow:", 0);
        msg_void_id(window, c"makeKeyAndOrderFront:", std::ptr::null_mut());
    }
    WINDOW_RESTORED.store(true, Ordering::Relaxed);
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        ctx.request_repaint();
    }
}

static WINDOW_RESTORED: AtomicBool = AtomicBool::new(false);

pub fn take_window_restored() -> bool {
    WINDOW_RESTORED.swap(false, Ordering::Relaxed)
}

unsafe fn install_restore_callback(window: Id) {
    if window.is_null() || RESTORE_OBSERVER_WINDOW.load(Ordering::Relaxed) == window as usize {
        return;
    }
    let target = status_target();
    if target.is_null() {
        return;
    }
    let center = msg_id(objc_getClass(c"NSNotificationCenter".as_ptr()), c"defaultCenter");
    let add: unsafe extern "C" fn(Id, Sel, Id, Sel, Id, Id) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    add(center, sel(c"addObserver:selector:name:object:"), target, sel(c"didDeminiaturize:"),
        ns_string("NSWindowDidDeminiaturizeNotification"), window);
    RESTORE_OBSERVER_WINDOW.store(window as usize, Ordering::Relaxed);
}

unsafe fn status_target() -> Id {
    MENU_READY.call_once(|| unsafe {
        let superclass = objc_getClass(c"NSObject".as_ptr());
        let cls = objc_allocateClassPair(superclass, c"HavenStatusBarTarget".as_ptr(), 0);
        if cls.is_null() {
            return;
        }
        for (selector, callback) in [
            (c"statusClick:", status_click as *const c_void),
            (c"didDeminiaturize:", did_deminiaturize as *const c_void),
            (c"play:", status_play as *const c_void),
            (c"previous:", status_prev as *const c_void),
            (c"next:", status_next as *const c_void),
            (c"showHaven:", status_show as *const c_void),
            (c"showMini:", status_mini as *const c_void),
            (c"quitHaven:", status_quit as *const c_void),
        ] {
            class_addMethod(cls, sel(selector), callback, c"v@:@".as_ptr());
        }
        objc_registerClassPair(cls);
    });
    let existing = STATUS_TARGET.load(Ordering::SeqCst) as Id;
    if !existing.is_null() {
        return existing;
    }
    let cls = objc_getClass(c"HavenStatusBarTarget".as_ptr());
    if cls.is_null() {
        return std::ptr::null_mut();
    }
    let target = msg_id(cls, c"new");
    STATUS_TARGET.store(target as usize, Ordering::SeqCst);
    target
}

unsafe fn make_status_menu_item(menu: Id, target: Id, title: &str, action: &CStr) {
    let alloc = msg_id(objc_getClass(c"NSMenuItem".as_ptr()), c"alloc");
    let init: unsafe extern "C" fn(Id, Sel, Id, Sel, Id) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    let item = init(
        alloc,
        sel(c"initWithTitle:action:keyEquivalent:"),
        ns_string(title),
        sel(action),
        ns_string(""),
    );
    if item.is_null() {
        return;
    }
    msg_void_id(item, c"setTarget:", target);
    let add: unsafe extern "C" fn(Id, Sel, Id) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    add(menu, sel(c"addItem:"), item);
    msg_id(item, c"release");
}

unsafe fn create_status_item() -> bool {
    if !(STATUS_ITEM.load(Ordering::SeqCst) as Id).is_null() {
        return true;
    }
    let bar = msg_id(objc_getClass(c"NSStatusBar".as_ptr()), c"systemStatusBar");
    if bar.is_null() {
        return false;
    }
    let create: unsafe extern "C" fn(Id, Sel, f64) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    let item = create(bar, sel(c"statusItemWithLength:"), -1.0);
    if item.is_null() {
        return false;
    }
    // The status bar does not keep its items alive and `statusItemWithLength:` returns
    // an autoreleased object: without this retain the item is freed when the current
    // autorelease pool drains and the icon vanishes right after it appears.
    msg_id(item, c"retain");
    STATUS_ITEM.store(item as usize, Ordering::SeqCst);
    let button = msg_id(item, c"button");
    if !button.is_null() {
        let image = status_symbol();
        if image.is_null() {
            // No SF Symbols (macOS < 11): fall back to a text label so the item is visible.
            msg_void_id(button, c"setTitle:", ns_string("Haven"));
        } else {
            msg_void_id(button, c"setImage:", image);
        }
        msg_void_id(button, c"setToolTip:", ns_string("Haven"));
    } else {
        let remove: unsafe extern "C" fn(Id, Sel, Id) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        remove(bar, sel(c"removeStatusItem:"), item);
        msg_id(item, c"release");
        STATUS_ITEM.store(0, Ordering::SeqCst);
        return false;
    }
    let target = status_target();
    if target.is_null() {
        let remove: unsafe extern "C" fn(Id, Sel, Id) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        remove(bar, sel(c"removeStatusItem:"), item);
        msg_id(item, c"release");
        STATUS_ITEM.store(0, Ordering::SeqCst);
        return false;
    }
    let set_action: unsafe extern "C" fn(Id, Sel, Sel) =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    let send_on: unsafe extern "C" fn(Id, Sel, usize) -> usize =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    msg_void_id(button, c"setTarget:", target);
    set_action(button, sel(c"setAction:"), sel(c"statusClick:"));
    send_on(button, sel(c"sendActionOn:"), (1 << 2) | (1 << 4));
    {
        let menu = msg_id(objc_getClass(c"NSMenu".as_ptr()), c"new");
        if !menu.is_null() {
            make_status_menu_item(menu, target, "Play / Pause", c"play:");
            make_status_menu_item(menu, target, "Previous", c"previous:");
            make_status_menu_item(menu, target, "Next", c"next:");
            let separator = msg_id(objc_getClass(c"NSMenuItem".as_ptr()), c"separatorItem");
            let add: unsafe extern "C" fn(Id, Sel, Id) =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            add(menu, sel(c"addItem:"), separator);
            make_status_menu_item(menu, target, "Show Haven", c"showHaven:");
            make_status_menu_item(menu, target, "Mini Player", c"showMini:");
            make_status_menu_item(menu, target, "Quit Haven", c"quitHaven:");
            STATUS_MENU.store(menu as usize, Ordering::SeqCst);
        }
    }
    true
}

/// Return an on-screen replacement if a player's origin no longer fits any display.
pub fn recover_player_origin(x: f32, y: f32, width: f32, height: f32) -> Option<[f32; 2]> {
    unsafe {
        let screens = msg_id(objc_getClass(c"NSScreen".as_ptr()), c"screens");
        let count = msg_usize(screens, c"count");
        if count == 0 {
            return None;
        }
        let primary = msg_id_usize(screens, c"objectAtIndex:", 0);
        let frame = msg_rect(primary, c"frame");
        let screen_top = frame.y + frame.h;
        let visible = (0..count).any(|index| {
            let area = msg_rect(msg_id_usize(screens, c"objectAtIndex:", index), c"visibleFrame");
            let overlap_w = (x as f64 + width as f64).min(area.x + area.w)
                - (x as f64).max(area.x);
            let top = screen_top - area.y - area.h;
            let overlap_h = (y as f64 + height as f64).min(top + area.h)
                - (y as f64).max(top);
            overlap_w >= 64.0 && overlap_h >= 36.0
        });
        if visible {
            return None;
        }
        let area = msg_rect(primary, c"visibleFrame");
        Some([
            (area.x + ((area.w - width as f64) / 2.0).max(0.0)) as f32,
            (screen_top - area.y - area.h + 24.0) as f32,
        ])
    }
}

/// The current display's usable vertical bounds, in winit's screen points.
pub fn screen_vertical_bounds() -> Option<(f32, f32)> {
    unsafe {
        let app = msg_id(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication");
        let window = msg_id(app, c"keyWindow");
        let window = if window.is_null() { msg_id(app, c"mainWindow") } else { window };
        let screen = msg_id(window, c"screen");
        let screens = msg_id(objc_getClass(c"NSScreen".as_ptr()), c"screens");
        if screen.is_null() || msg_usize(screens, c"count") == 0 {
            return None;
        }
        let primary = msg_rect(msg_id_usize(screens, c"objectAtIndex:", 0), c"frame");
        let visible = msg_rect(screen, c"visibleFrame");
        let origin = primary.y + primary.h;
        Some(((origin - visible.y - visible.h) as f32, (origin - visible.y) as f32))
    }
}

unsafe fn set_application_icon(app: Id) {
    // Use the bundled ICNS in a packaged build and embed the artwork for cargo run.
    let bundle = msg_id(objc_getClass(c"NSBundle".as_ptr()), c"mainBundle");
    let icon_path = msg_id_id_id(bundle, c"pathForResource:ofType:", ns_string("Haven"), ns_string("icns"));
    let image_class = objc_getClass(c"NSImage".as_ptr());
    let init: unsafe extern "C" fn(Id, Sel, Id) -> Id =
        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
    let image = if !icon_path.is_null() {
        init(msg_id(image_class, c"alloc"), sel(c"initWithContentsOfFile:"), icon_path)
    } else {
        let png = include_bytes!("../assets/haven.iconset/icon_256x256.png");
        let data_from_bytes: unsafe extern "C" fn(Id, Sel, *const u8, usize) -> Id =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let data = data_from_bytes(
            objc_getClass(c"NSData".as_ptr()), sel(c"dataWithBytes:length:"), png.as_ptr(), png.len(),
        );
        init(msg_id(image_class, c"alloc"), sel(c"initWithData:"), data)
    };
    if !image.is_null() {
        msg_void_id(app, c"setApplicationIconImage:", image);
        msg_id(image, c"release");
    }
}

/// `- (void)application:(NSApplication *)app openFiles:(NSArray<NSString *> *)files`
extern "C" fn open_files(_this: Id, _cmd: Sel, app: Id, files: Id) {
    let mut msg = String::new();
    unsafe {
        if !files.is_null() {
            for i in 0..msg_usize(files, c"count") {
                let s = msg_id_usize(files, c"objectAtIndex:", i);
                let c = msg_cstr(s, c"UTF8String");
                if !c.is_null() {
                    msg.push_str(&CStr::from_ptr(c).to_string_lossy());
                    msg.push('\n');
                }
            }
        }
        // AppKit requires a reply once openFiles: is implemented (0 = success).
        msg_void_isize(app, c"replyToOpenOrPrint:", 0);
    }
    if msg.is_empty() {
        return;
    }
    // Same channel a second launch uses; the listener thread queues and plays.
    std::thread::spawn(move || {
        let addr: SocketAddr = "127.0.0.1:45831".parse().unwrap();
        if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            let _ = s.write_all(msg.as_bytes());
        }
    });
}

pub fn set_menu_bar_only(enabled: bool) {
    MENU_BAR_ONLY.store(enabled, Ordering::Relaxed);
    unsafe {
        let app = msg_id(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication");
        let set_policy: unsafe extern "C" fn(Id, Sel, isize) -> bool =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        set_policy(app, sel(c"setActivationPolicy:"), if enabled { 1 } else { 0 });
    }
}

extern "C" fn reopen(_this: Id, _cmd: Sel, _app: Id, _visible: bool) -> bool {
    if let Some((_, ctx)) = STATUS_ACTIONS.get() {
        if !MENU_BAR_ONLY.load(Ordering::Relaxed) {
            show_player_window();
            ctx.request_repaint();
        }
        return false;
    }
    true
}

unsafe fn add_open_method(cls: Id) {
    if cls.is_null() {
        return;
    }
    // Returns NO (harmlessly) when the class already has the method.
    class_addMethod(
        cls,
        sel(c"application:openFiles:"),
        open_files as *const c_void,
        c"v@:@@".as_ptr(),
    );
    class_addMethod(
        cls,
        sel(c"applicationShouldHandleReopen:hasVisibleWindows:"),
        reopen as *const c_void,
        if cfg!(target_arch = "aarch64") { c"B@:@B" } else { c"c@:@c" }.as_ptr(),
    );
}

/// Replacement for `-[NSApplication setDelegate:]`: run the original, then give
/// the new delegate's class the open-files method.
extern "C" fn set_delegate(this: Id, cmd: Sel, delegate: Id) {
    unsafe {
        let orig = ORIG_SET_DELEGATE.load(Ordering::SeqCst);
        if orig != 0 {
            let f: extern "C" fn(Id, Sel, Id) = std::mem::transmute(orig);
            f(this, cmd, delegate);
        }
        if !delegate.is_null() {
            add_open_method(object_getClass(delegate));
        }
    }
}

/// Call once at the very start of `main`, before the event loop is created.
pub fn install_early() {
    HOOK.call_once(|| unsafe {
        let cls = objc_getClass(c"NSApplication".as_ptr());
        if cls.is_null() {
            return;
        }
        let m = class_getInstanceMethod(cls, sel(c"setDelegate:"));
        if m.is_null() {
            return;
        }
        let old = method_setImplementation(m, set_delegate as *const c_void);
        ORIG_SET_DELEGATE.store(old as usize, Ordering::SeqCst);
    });
}

/// Fallback: adds the method to the current delegate if the early hook missed
/// it (call from the eframe creation callback).
pub fn install(engine: Engine, ctx: egui::Context) {
    let _ = STATUS_ACTIONS.set((engine, ctx));
    unsafe {
        let app = msg_id(
            objc_getClass(c"NSApplication".as_ptr()),
            c"sharedApplication",
        );
        if app.is_null() {
            return;
        }
        let delegate = msg_id(app, c"delegate");
        if !delegate.is_null() {
            add_open_method(object_getClass(delegate));
        }

        install_restore_callback(player_window(app));
        set_application_icon(app);
        if !create_status_item() {
            eprintln!("haven: could not create the macOS status item");
        }
        install_popup_click_monitors();

        // Haven draws its own shadow inside a transparent, borderless window.
        // AppKit's native shadow can leave ghost copies while the animated
        // waveform repaints the window, so disable it for the player window.
        let windows = msg_id(app, c"windows");
        if !windows.is_null() {
            for i in 0..msg_usize(windows, c"count") {
                let window = msg_id_usize(windows, c"objectAtIndex:", i);
                if !window.is_null() {
                    msg_void_bool(window, c"setHasShadow:", 0);
                }
            }
        }
    }
}
