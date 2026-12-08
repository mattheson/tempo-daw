//! Native macOS AppKit + CoreAnimation (`CAMetalLayer`) window shell.
//!
//! # Responsibility & Boundaries
//! Owns `NSApplication` startup, menu-bar wiring, the borderless-titlebar dark `NSWindow`,
//! `CAMetalLayer` backing, `CADisplayLink` frame pacing, and Finder drag-and-drop plumbing.
//! Translates AppKit events into [`controller::Controller`] calls and intentionally knows nothing
//! about audio DSP or arrangement layout.
//!
//! # Thread Contract
//! **Main thread only.** All AppKit (`NSApplication`, `NSWindow`, `NSView`), CoreAnimation
//! (`CAMetalLayer`, `CADisplayLink`), and [`GpuState`] interactions run on the macOS main thread,
//! enforced by `MainThreadMarker` and `MainThreadOnly`. Background worker completions marshal back
//! onto the main thread via GCD (`DispatchQueue::main`) in [`controller`].
//!
//! # Frame & Resize Lifecycle
//! ```text
//! Steady playback / UI interaction:
//!   CADisplayLink (onDisplayLink:) ─▶ Controller::render_frame(false) ─▶ async Metal present
//!
//! Live window resize:
//!   NSWindow resize ─▶ TempoView::setFrameSize: ─▶ update_drawable_size (CATransaction)
//!                   ─▶ CALayerDelegate::displayLayer: ─▶ Controller::render_frame(true)
//!                                                       └─ presentsWithTransaction = true
//!
//! Finder file drop:
//!   NSDraggingDestination (draggingEntered/Updated/performDragOperation) ─▶ Controller
//! ```
//!
//! # Key Entrypoints
//! [`run`], [`controller::Controller`], [`view::TempoView`].

mod controller;
mod view;

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSMenu, NSMenuItem, NSWindow,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, ns_string,
};
use objc2_quartz_core::CAMetalLayer;

use crate::gpu::GpuState;

use controller::{Controller, register_main_controller};
use view::TempoView;

// Initial and minimum window dimensions in AppKit logical points.
const INITIAL_WINDOW_W: f64 = 1280.0;
const INITIAL_WINDOW_H: f64 = 760.0;
const MIN_WINDOW_W: f64 = 720.0;
const MIN_WINDOW_H: f64 = 420.0;

/// Create a responder-chain `NSMenuItem` targeting `action` (must be a valid 1-arg AppKit selector).
fn menu_item(
    mtm: MainThreadMarker,
    title: &NSString,
    action: Sel,
    key: &NSString,
) -> Retained<NSMenuItem> {
    // SAFETY: `mtm` proves main-thread execution; all callers pass standard single-argument
    // AppKit responder-chain action selectors (`hide:`, `terminate:`, `performMiniaturize:`,
    // `performZoom:`, `performClose:`).
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), key)
    }
}

/// Install the native macOS menu bar (`Tempo` and `Window`) so standard system shortcuts work.
fn setup_menu_bar(mtm: MainThreadMarker, app: &NSApplication) {
    let menubar = NSMenu::new(mtm);

    let app_menu_item = NSMenuItem::new(mtm);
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
    app_menu_item.setSubmenu(Some(&app_menu));
    menubar.addItem(&app_menu_item);

    let window_menu_item = NSMenuItem::new(mtm);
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
    window_menu_item.setSubmenu(Some(&window_menu));
    menubar.addItem(&window_menu_item);

    app.setMainMenu(Some(&menubar));
    app.setWindowsMenu(Some(&window_menu));
}

/// Initialize the macOS AppKit shell, create the Metal-backed main window, and run the event loop.
///
/// **Main thread only:** panics if called from a non-main thread. Blocks until the application
/// terminates, then detaches AppKit delegates before tearing down the view and GPU state.
pub fn run() {
    let mtm = MainThreadMarker::new().expect("macOS UI must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    setup_menu_bar(mtm, &app);

    let content_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(INITIAL_WINDOW_W, INITIAL_WINDOW_H),
    );
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    // SAFETY: `mtm` proves main-thread execution; `setReleasedWhenClosed(false)` disables
    // AppKit's extra release on close so Rust's `Retained<NSWindow>` owns the sole release.
    let window = unsafe {
        let win = NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            content_rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        win.setReleasedWhenClosed(false);
        win
    };
    window.setTitle(ns_string!("Tempo"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMinSize(NSSize::new(MIN_WINDOW_W, MIN_WINDOW_H));
    window.setAcceptsMouseMovedEvents(true);
    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable AppKit extern static `NSString` valid for
    // the lifetime of the process.
    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        window.setAppearance(Some(&dark));
    }
    let bg_color = NSColor::colorWithSRGBRed_green_blue_alpha(
        11.0 / 255.0,
        12.0 / 255.0,
        14.0 / 255.0,
        1.0,
    );
    window.setBackgroundColor(Some(&bg_color));
    window.center();

    let scale = window.backingScaleFactor().max(1.0);
    let phys_w = (INITIAL_WINDOW_W * scale).round().max(1.0) as u32;
    let phys_h = (INITIAL_WINDOW_H * scale).round().max(1.0) as u32;

    let metal_layer = CAMetalLayer::new();
    metal_layer.setOpaque(true);
    metal_layer.setContentsScale(scale);
    metal_layer.setDrawableSize(CGSize::new(phys_w as f64, phys_h as f64));
    let bg_cg = CGColor::new_srgb(11.0 / 255.0, 12.0 / 255.0, 14.0 / 255.0, 1.0);
    metal_layer.setBackgroundColor(Some(&bg_cg));

    // SAFETY: Running on the main thread (`mtm`), and `metal_layer` is declared before
    // `controller` (and also retained by `view`), so `metal_layer` strictly outlives `GpuState`.
    let gpu = unsafe {
        GpuState::from_metal_layer(
            Retained::as_ptr(&metal_layer) as *mut c_void,
            phys_w,
            phys_h,
            scale as f32,
        )
    };
    let controller = Rc::new(RefCell::new(Controller::new(gpu)));
    register_main_controller(&controller);

    let content_view = window.contentView().expect("NSWindow has a contentView");
    let content_bounds = content_view.bounds();
    let view = TempoView::new(mtm, content_bounds, metal_layer.clone(), controller.clone());
    content_view.addSubview(&view);
    window.makeFirstResponder(Some(&view));
    window.setDelegate(Some(ProtocolObject::from_ref(&*view)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*view)));

    // SAFETY: Running on the main thread (`mtm`), `TempoView` implements `onDisplayLink:` with
    // `CADisplayLink`'s `(id) -> void` target-action signature, and `Controller::shutdown`
    // invalidates the link before `view` is dropped.
    let display_link = unsafe { view.displayLinkWithTarget_selector(&view, sel!(onDisplayLink:)) };
    // SAFETY: `NSRunLoopCommonModes` is an immutable Foundation extern static constant; adding to
    // `mainRunLoop` ensures callbacks fire on the main thread including during modal live resize.
    unsafe {
        display_link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
    }
    display_link.setPaused(true);
    controller.borrow_mut().set_display_link(display_link);

    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    // Draw the initial frame immediately before entering the run loop so the window never flashes blank.
    metal_layer.setNeedsDisplay();
    app.run();

    // Detach non-retaining AppKit delegate references before releasing `view`.
    window.setDelegate(None);
    app.setDelegate(None);
    drop(view);
}
