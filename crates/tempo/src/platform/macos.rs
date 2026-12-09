//! Native macOS AppKit + CoreAnimation (`CAMetalLayer`) window shell.
//!
//! # Thread Contract
//! **Main thread only.** All AppKit and CoreAnimation calls require [`MainThreadMarker`].

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSMenu, NSMenuItem, NSWindow,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, ns_string};
use objc2_quartz_core::CAMetalLayer;

use crate::gpu::GpuState;

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("on the main thread");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    setup_menu(mtm, &app);

    let r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800., 600.));

    // SAFETY: `mtm` proves main-thread execution; `setReleasedWhenClosed(false)` disables
    // AppKit's self-release on close so Rust's `Retained<NSWindow>` owns the sole release.
    let w = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            r,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };

    w.setTitle(ns_string!("Tempo"));
    w.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    w.setTitlebarAppearsTransparent(true);
    w.setMinSize(NSSize::new(720.0, 420.0));
    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable static AppKit `NSString`.
    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        w.setAppearance(Some(&dark));
    }
    w.center();
    w.makeKeyAndOrderFront(None);

    let scale = w.backingScaleFactor().max(1.0);
    let s = |f: f64| (f * scale).round();

    let phys_w = s(800.);
    let phys_h = s(600.);

    let l = CAMetalLayer::new();
    l.setContentsScale(scale);
    l.setDrawableSize(CGSize::new(phys_w, phys_h));

    let v = w.contentView().expect("has content view");

    v.setLayer(Some(&l));
    v.setWantsLayer(true);

    // SAFETY: `l` is a valid, initialized `CAMetalLayer` declared before `gpu` (and also retained
    // by `v`), so it outlives `GpuState` on the main thread.
    let mut gpu = unsafe {
        GpuState::from_metal_layer(
            Retained::as_ptr(&l) as *mut c_void,
            phys_w as u32,
            phys_h as u32,
        )
    };
    gpu.render();

    app.activate();
    app.run();
}

fn setup_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let menubar = NSMenu::new(mtm);

    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Tempo"));
    app_menu.addItem(&menu_item(
        mtm,
        ns_string!("Hide Tempo"),
        sel!(hide:),
        ns_string!("h"),
    ));
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    app_menu.addItem(&menu_item(
        mtm,
        ns_string!("Quit Tempo"),
        sel!(terminate:),
        ns_string!("q"),
    ));
    app_item.setSubmenu(Some(&app_menu));
    menubar.addItem(&app_item);

    let window_item = NSMenuItem::new(mtm);
    let window_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Window"));
    window_menu.addItem(&menu_item(
        mtm,
        ns_string!("Minimize"),
        sel!(performMiniaturize:),
        ns_string!("m"),
    ));
    window_menu.addItem(&menu_item(
        mtm,
        ns_string!("Zoom"),
        sel!(performZoom:),
        ns_string!(""),
    ));
    window_menu.addItem(&NSMenuItem::separatorItem(mtm));
    window_menu.addItem(&menu_item(
        mtm,
        ns_string!("Close Window"),
        sel!(performClose:),
        ns_string!("w"),
    ));
    window_item.setSubmenu(Some(&window_menu));
    menubar.addItem(&window_item);

    app.setMainMenu(Some(&menubar));
    app.setWindowsMenu(Some(&window_menu));
}

#[inline]
fn menu_item(
    mtm: MainThreadMarker,
    title: &NSString,
    action: Sel,
    key: &NSString,
) -> Retained<NSMenuItem> {
    // SAFETY: we are on the main thread based on `mtm`
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), key) }
}
