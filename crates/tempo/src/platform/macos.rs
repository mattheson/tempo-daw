//! Native macOS AppKit + CoreAnimation (`CAMetalLayer`) window shell.
//!
//! # Thread Contract
//! **Main thread only.** All AppKit and CoreAnimation calls require [`MainThreadMarker`].

use std::cell::RefCell;
use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSColor, NSMenu, NSMenuItem, NSView, NSViewLayerContentsRedrawPolicy,
    NSWindow, NSWindowDelegate, NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, ns_string,
};
use objc2_quartz_core::{CALayer, CALayerDelegate, CAMetalLayer, CATransaction};

use crate::gpu::{GpuState, RenderOutcome};
use crate::quad::{ClipRect, Direction, QuadInstance};
use crate::theme::Theme;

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
    let (bg_r, bg_g, bg_b) = Theme::WELL.to_f64();
    let bg_color = NSColor::colorWithSRGBRed_green_blue_alpha(bg_r, bg_g, bg_b, 1.0);
    w.setBackgroundColor(Some(&bg_color));
    w.center();

    let scale = w.backingScaleFactor().max(1.0);
    let phys_w = (r.size.width * scale).round().max(1.0);
    let phys_h = (r.size.height * scale).round().max(1.0);

    let l = CAMetalLayer::new();
    l.setOpaque(true);
    l.setContentsScale(scale);
    l.setDrawableSize(CGSize::new(phys_w, phys_h));
    let bg_cg = CGColor::new_srgb(bg_r, bg_g, bg_b, 1.0);
    l.setBackgroundColor(Some(&bg_cg));

    // SAFETY: `l` is a valid, initialized `CAMetalLayer` moved into `TempoViewIvars` after `gpu`
    // (so `gpu` drops before `l`) on the main thread.
    let gpu = unsafe {
        GpuState::from_metal_layer(
            Retained::as_ptr(&l) as *mut c_void,
            phys_w as u32,
            phys_h as u32,
            scale as f32,
        )
    };

    let view = TempoView::new(mtm, r, l, gpu);
    w.setContentView(Some(&view));
    w.setDelegate(Some(ProtocolObject::from_ref(&*view)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*view)));

    w.makeKeyAndOrderFront(None);
    view.ivars().metal_layer.setNeedsDisplay();

    app.activate();
    app.run();
    w.setDelegate(None);
    app.setDelegate(None);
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

struct TempoViewIvars {
    // Declared before `metal_layer` so `GpuState` (and its `'static` surface) drops first.
    gpu: RefCell<GpuState>,
    metal_layer: Retained<CAMetalLayer>,
}

// SAFETY: `TempoView` subclasses `NSView` on the main thread; every `#[unsafe(method(...))]`
// selector and signature matches the corresponding AppKit/QuartzCore override or protocol method.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TempoViewIvars]
    struct TempoView;

    unsafe impl NSObjectProtocol for TempoView {}

    unsafe impl CALayerDelegate for TempoView {
        #[unsafe(method(displayLayer:))]
        fn display_layer(&self, _layer: &CALayer) {
            let bounds = self.bounds().size;
            self.update_drawable_size(bounds);

            let card_clip = ClipRect::new(48.0, 80.0, 260.0, 96.0);
            let quads = [
                // Top transport-bar placeholder spanning full logical width.
                QuadInstance::rect(0.0, 0.0, bounds.width as f32, 44.0, Theme::PANEL.opaque()),
                // Rounded card with a crisp 1pt border.
                QuadInstance::rect(48.0, 80.0, 260.0, 96.0, Theme::RAISED.opaque())
                    .with_radius(8.0)
                    .with_border(1.0, Theme::line3()),
                // Translucent accent overlay clipped to the card's bounds.
                QuadInstance::rect(200.0, 110.0, 180.0, 96.0, Theme::HOT.alpha(0.55))
                    .with_radius(6.0)
                    .with_clip(card_clip),
                // Directional play triangle inside the card.
                QuadInstance::triangle(
                    76.0,
                    114.0,
                    18.0,
                    22.0,
                    Direction::Right,
                    Theme::ACCENT.opaque(),
                ),
            ];

            let layer = &self.ivars().metal_layer;
            // Synchronize Metal presentation with the active `CATransaction` so live-resize
            // frames commit atomically with the window's new bounds.
            layer.setPresentsWithTransaction(true);
            let outcome = self.ivars().gpu.borrow_mut().render(&quads);
            layer.setPresentsWithTransaction(false);
            if outcome == RenderOutcome::Retry {
                layer.setNeedsDisplay();
            }
        }
    }

    unsafe impl NSWindowDelegate for TempoView {
        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_did_change_occlusion_state(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let Ok(window) = obj.downcast::<NSWindow>() else {
                return;
            };
            if window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible)
            {
                self.ivars().metal_layer.setNeedsDisplay();
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            self.ivars().metal_layer.setNeedsDisplay();
        }
    }

    unsafe impl NSApplicationDelegate for TempoView {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn application_should_terminate_after_last_window_closed(
            &self,
            _sender: &NSApplication,
        ) -> bool {
            true
        }
    }

    impl TempoView {
        #[unsafe(method_id(makeBackingLayer))]
        fn make_backing_layer(&self) -> Retained<CALayer> {
            self.ivars().metal_layer.clone().into_super()
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, new_size: NSSize) {
            let old_size = self.frame().size;
            if (old_size.width - new_size.width).abs() < f64::EPSILON
                && (old_size.height - new_size.height).abs() < f64::EPSILON
            {
                return;
            }
            // SAFETY: `self` is an initialized `NSView` subclass on the main thread; forwarding
            // `setFrameSize:` matches `NSView`'s `(NSSize) -> void` signature.
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            self.update_drawable_size(new_size);
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            // SAFETY: `self` is an initialized `NSView` subclass on the main thread; forwarding
            // `viewDidChangeBackingProperties` matches `NSView`'s `() -> void` signature.
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.update_drawable_size(self.bounds().size);
            self.ivars().metal_layer.setNeedsDisplay();
        }
    }
);

impl TempoView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        metal_layer: Retained<CAMetalLayer>,
        gpu: GpuState,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TempoViewIvars {
            gpu: RefCell::new(gpu),
            metal_layer,
        });
        // SAFETY: `this` is freshly allocated on the main thread with initialized ivars;
        // `NSView`'s designated initializer `initWithFrame:` returns a retained `TempoView`.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // Set `wantsLayer` before `DuringViewResize` so AppKit wires `makeBackingLayer` and
        // routes live-resize redraws to `CALayerDelegate::displayLayer:`.
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::DuringViewResize);

        view
    }

    /// Sync `CAMetalLayer` scale and `GpuState` swapchain size inside a disabled-actions
    /// `CATransaction` so CoreAnimation never implicitly animates layer geometry during resize.
    fn update_drawable_size(&self, size: NSSize) {
        let layer = &self.ivars().metal_layer;
        let scale = self
            .window()
            .map(|w| w.backingScaleFactor())
            .unwrap_or_else(|| layer.contentsScale())
            .max(1.0);
        let phys_w = (size.width * scale).round().max(1.0);
        let phys_h = (size.height * scale).round().max(1.0);

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if (layer.contentsScale() - scale).abs() > f64::EPSILON {
            layer.setContentsScale(scale);
        }
        let cur_drawable = layer.drawableSize();
        if (cur_drawable.width - phys_w).abs() > f64::EPSILON
            || (cur_drawable.height - phys_h).abs() > f64::EPSILON
        {
            layer.setDrawableSize(CGSize::new(phys_w, phys_h));
        }
        self.ivars()
            .gpu
            .borrow_mut()
            .resize(phys_w as u32, phys_h as u32, scale as f32);
        CATransaction::commit();
    }
}
