mod controller;
mod delegates;
mod view;

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSMenu, NSMenuItem, NSWindow,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, ns_string};
use objc2_quartz_core::CAMetalLayer;

use crate::gpu::GpuState;

use controller::{Controller, register_main_controller};
use delegates::{TempoAppDelegate, TempoWindowDelegate};
use view::TempoView;

const INITIAL_WINDOW_W: f64 = 1280.0;
const INITIAL_WINDOW_H: f64 = 760.0;
const MIN_WINDOW_W: f64 = 720.0;
const MIN_WINDOW_H: f64 = 420.0;

fn setup_menu_bar(mtm: MainThreadMarker, app: &NSApplication) {
    let menubar = NSMenu::new(mtm);

    // Application menu (Quit, Hide).
    let app_menu_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Tempo"));
    let hide_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Hide Tempo"),
            Some(sel!(hide:)),
            ns_string!("h"),
        )
    };
    let quit_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Quit Tempo"),
            Some(sel!(terminate:)),
            ns_string!("q"),
        )
    };
    app_menu.addItem(&hide_item);
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    app_menu.addItem(&quit_item);
    app_menu_item.setSubmenu(Some(&app_menu));
    menubar.addItem(&app_menu_item);

    // Window menu (Minimize, Zoom, Close).
    let window_menu_item = NSMenuItem::new(mtm);
    let window_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Window"));
    let min_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Minimize"),
            Some(sel!(performMiniaturize:)),
            ns_string!("m"),
        )
    };
    let zoom_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Zoom"),
            Some(sel!(performZoom:)),
            ns_string!(""),
        )
    };
    let close_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Close Window"),
            Some(sel!(performClose:)),
            ns_string!("w"),
        )
    };
    window_menu.addItem(&min_item);
    window_menu.addItem(&zoom_item);
    window_menu.addItem(&NSMenuItem::separatorItem(mtm));
    window_menu.addItem(&close_item);
    window_menu_item.setSubmenu(Some(&window_menu));
    menubar.addItem(&window_menu_item);

    app.setMainMenu(Some(&menubar));
    app.setWindowsMenu(Some(&window_menu));
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("macOS UI must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let app_delegate = TempoAppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*app_delegate)));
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
    let window = unsafe {
        let win = NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            content_rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // Rust owns `Retained<NSWindow>`; disable AppKit's extra release on close.
        win.setReleasedWhenClosed(false);
        win
    };
    window.setTitle(ns_string!("Tempo"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMinSize(NSSize::new(MIN_WINDOW_W, MIN_WINDOW_H));
    window.setAcceptsMouseMovedEvents(true);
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
    app_delegate.set_controller(&controller);

    let content_view = window.contentView().expect("NSWindow has a contentView");
    let content_bounds = content_view.bounds();
    let view = TempoView::new(mtm, content_bounds, metal_layer.clone(), controller.clone());
    content_view.addSubview(&view);
    window.makeFirstResponder(Some(&view));

    let display_link = unsafe { view.displayLinkWithTarget_selector(&view, sel!(onDisplayLink:)) };
    unsafe {
        display_link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
    }
    display_link.setPaused(true);
    controller.borrow_mut().set_display_link(display_link);

    let win_delegate = TempoWindowDelegate::new(mtm, controller.clone());
    window.setDelegate(Some(ProtocolObject::from_ref(&*win_delegate)));

    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    // Draw the initial frame immediately before entering the run loop.
    metal_layer.setNeedsDisplay();
    app.run();

    // Keep delegates alive until `app.run()` exits.
    drop(win_delegate);
    drop(app_delegate);
}
