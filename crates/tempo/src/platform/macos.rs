//! Native macOS AppKit + CoreAnimation (`CAMetalLayer` + `CADisplayLink`) window shell.
//!
//! # Responsibilities & Boundaries
//! Translates AppKit window, pointer, scroll, pinch, and keyboard events into platform-neutral
//! [`PlatformEvent`]s, drives on-demand `CADisplayLink` frame pacing, and synchronizes live
//! window resizes with `CATransaction` + `presentsWithTransaction`.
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
    NSBackingStoreType, NSColor, NSCursor, NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSViewLayerContentsRedrawPolicy, NSWindow,
    NSWindowDelegate, NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSNotification, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSString, NSUserDefaults, ns_string,
};
use objc2_quartz_core::{CADisplayLink, CALayer, CALayerDelegate, CAMetalLayer, CATransaction};

use crate::app::App;
use crate::color::Srgb;
use crate::geom::Vec2;
use crate::gpu::{GpuState, RenderOutcome};

use super::{
    CursorHint, EventOutcome, Key, Modifiers, MouseButton, PlatformEvent, TitlebarHit,
};

const INITIAL_WINDOW_W: f64 = 1280.0;
const INITIAL_WINDOW_H: f64 = 760.0;
const MIN_WINDOW_W: f64 = 720.0;
const MIN_WINDOW_H: f64 = 420.0;

pub(super) fn run(app: App, window_bg: Srgb) {
    let mtm = MainThreadMarker::new().expect("on the main thread");

    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    setup_menu(mtm, &ns_app);

    let r = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(INITIAL_WINDOW_W, INITIAL_WINDOW_H),
    );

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
    w.setMinSize(NSSize::new(MIN_WINDOW_W, MIN_WINDOW_H));
    w.setAcceptsMouseMovedEvents(true);
    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable static AppKit `NSString`.
    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        w.setAppearance(Some(&dark));
    }
    let (bg_r, bg_g, bg_b) = window_bg.to_f64();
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

    // SAFETY: `l` is a valid, initialized `CAMetalLayer` stored in `TempoViewIvars` after `host`
    // (which owns `GpuState`), so `GpuState` drops strictly before `l` on the main thread.
    let gpu = unsafe {
        GpuState::from_metal_layer(
            Retained::as_ptr(&l) as *mut c_void,
            phys_w as u32,
            phys_h as u32,
            scale as f32,
            window_bg.opaque(),
        )
    };

    let host = HostState::new(
        gpu,
        app,
        window_bg,
        (phys_w as u32, phys_h as u32, scale as f32),
    );
    let view = TempoView::new(mtm, r, l, host);
    w.setContentView(Some(&view));
    w.makeFirstResponder(Some(&view));
    w.setDelegate(Some(ProtocolObject::from_ref(&*view)));
    ns_app.setDelegate(Some(ProtocolObject::from_ref(&*view)));

    // SAFETY: Running on the main thread (`mtm`), `TempoView` implements `onDisplayLink:` with
    // `CADisplayLink`'s `(id) -> void` signature, and `shutdown` invalidates the link before drop.
    let display_link = unsafe { view.displayLinkWithTarget_selector(&view, sel!(onDisplayLink:)) };
    // SAFETY: `NSRunLoopCommonModes` is an immutable Foundation extern static constant; adding to
    // `mainRunLoop` ensures callbacks run on the main thread including during modal live resize.
    unsafe {
        display_link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
    }
    display_link.setPaused(true);
    view.ivars().host.borrow_mut().set_display_link(display_link);

    w.makeKeyAndOrderFront(None);
    view.ivars().metal_layer.setNeedsDisplay();

    ns_app.activate();
    ns_app.run();

    // Detach non-retaining AppKit delegate references before releasing `view`.
    w.setDelegate(None);
    ns_app.setDelegate(None);
    view.ivars().host.borrow_mut().shutdown();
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
    // SAFETY: `mtm` proves main-thread execution; action is a standard 1-arg AppKit selector.
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), key) }
}

const MAX_LOST_RETRIES: u8 = 3;

/// Per-window main-thread host pairing [`GpuState`], [`App`], and `CADisplayLink` pacing.
struct HostState {
    // Wrapped in `Option` so `recreate_gpu` can drop the old surface strictly before creating a
    // replacement on the same `CAMetalLayer` (and retry cleanly on transient init errors).
    gpu: Option<GpuState>,
    app: App,
    window_bg: Srgb,
    max_texture_dim: u32,
    last_size: (u32, u32, f32),
    lost_retries: u8,
    display_link: Option<Retained<CADisplayLink>>,
    occluded: bool,
    needs_redraw: bool,
    last_cursor: CursorHint,
}

impl HostState {
    fn new(gpu: GpuState, app: App, window_bg: Srgb, initial_size: (u32, u32, f32)) -> Self {
        let max_texture_dim = gpu.max_texture_dim();
        Self {
            gpu: Some(gpu),
            app,
            window_bg,
            max_texture_dim,
            last_size: initial_size,
            lost_retries: 0,
            display_link: None,
            occluded: false,
            needs_redraw: true,
            last_cursor: CursorHint::Default,
        }
    }

    fn max_texture_dim(&self) -> u32 {
        self.max_texture_dim
    }

    fn set_display_link(&mut self, link: Retained<CADisplayLink>) {
        self.display_link = Some(link);
        self.sync_display_link();
    }

    fn wants_frame(&self) -> bool {
        self.needs_redraw || self.app.wants_animation()
    }

    fn sync_display_link(&self) {
        if let Some(link) = &self.display_link {
            let active = !self.occluded && self.wants_frame();
            link.setPaused(!active);
        }
    }

    fn request_redraw(&mut self) {
        self.needs_redraw = true;
        self.sync_display_link();
    }

    fn set_occluded(&mut self, occluded: bool) {
        self.occluded = occluded;
        if !occluded {
            self.needs_redraw = true;
        }
        self.sync_display_link();
    }

    fn resize(&mut self, phys_w: u32, phys_h: u32, scale: f64) {
        let scale = (scale as f32).max(1.0);
        self.last_size = (phys_w, phys_h, scale);
        if let Some(gpu) = &mut self.gpu {
            gpu.resize(phys_w, phys_h, scale);
        }
    }

    fn sync_cursor(&mut self, force: bool) {
        let hint = self.app.cursor_hint();
        if !force && hint == self.last_cursor {
            return;
        }
        self.last_cursor = hint;
        #[allow(deprecated)]
        let cursor = match hint {
            CursorHint::Default => NSCursor::arrowCursor(),
            CursorHint::Pointer => NSCursor::pointingHandCursor(),
            CursorHint::IBeam => NSCursor::IBeamCursor(),
            CursorHint::EwResize => NSCursor::resizeLeftRightCursor(),
            CursorHint::NsResize => NSCursor::resizeUpDownCursor(),
        };
        cursor.set();
    }

    fn dispatch(&mut self, event: PlatformEvent) -> EventOutcome {
        let outcome = self.app.on_event(event);
        self.sync_cursor(false);
        if outcome.redraw {
            self.request_redraw();
        }
        outcome
    }

    fn render(&mut self, layer: &CAMetalLayer) -> RenderOutcome {
        self.needs_redraw = false;
        let outcome = if let Some(gpu) = &mut self.gpu {
            let app = &mut self.app;
            gpu.render_frame(|logical_size, scale, scene| app.draw(logical_size, scale, scene))
        } else {
            RenderOutcome::Lost
        };
        let final_outcome = match outcome {
            RenderOutcome::Presented => {
                self.occluded = false;
                self.lost_retries = 0;
                RenderOutcome::Presented
            }
            RenderOutcome::Occluded => {
                self.occluded = true;
                RenderOutcome::Occluded
            }
            RenderOutcome::Retry => {
                self.needs_redraw = true;
                RenderOutcome::Retry
            }
            RenderOutcome::Lost => {
                assert!(
                    self.lost_retries < MAX_LOST_RETRIES,
                    "wgpu surface/device lost {MAX_LOST_RETRIES} times consecutively"
                );
                self.lost_retries += 1;
                if let Err(err) = self.recreate_gpu(layer) {
                    assert!(
                        self.lost_retries < MAX_LOST_RETRIES,
                        "wgpu recovery failed after {MAX_LOST_RETRIES} attempts: {err}"
                    );
                }
                self.needs_redraw = true;
                RenderOutcome::Retry
            }
        };
        self.sync_cursor(false);
        self.sync_display_link();
        final_outcome
    }

    fn recreate_gpu(&mut self, layer: &CAMetalLayer) -> Result<(), String> {
        // Drop the old `wgpu::Surface` and device strictly before creating a replacement on `layer`.
        self.gpu = None;
        let (w, h, scale) = self.last_size;
        // SAFETY: `layer` is `TempoViewIvars::metal_layer`, which outlives `HostState` on the main
        // thread because `host` is declared before `metal_layer`.
        let gpu = unsafe {
            GpuState::try_from_metal_layer(
                (layer as *const CAMetalLayer) as *mut c_void,
                w,
                h,
                scale,
                self.window_bg.opaque(),
            )?
        };
        self.max_texture_dim = gpu.max_texture_dim();
        self.gpu = Some(gpu);
        Ok(())
    }

    fn shutdown(&mut self) {
        if let Some(link) = self.display_link.take() {
            link.invalidate();
        }
    }
}

struct TempoViewIvars {
    // Declared before `metal_layer` so `HostState` (and `GpuState`'s `'static` surface) drops first.
    host: RefCell<HostState>,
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
            self.update_drawable_size(self.bounds().size);
            let layer = &self.ivars().metal_layer;
            // Synchronize Metal presentation with the active `CATransaction` so live-resize
            // frames commit atomically with the window's new bounds.
            layer.setPresentsWithTransaction(true);
            let outcome = self.ivars().host.borrow_mut().render(layer);
            layer.setPresentsWithTransaction(false);
            if outcome == RenderOutcome::Retry {
                layer.setNeedsDisplay();
            }
        }
    }

    unsafe impl NSWindowDelegate for TempoView {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            self.ivars().host.borrow_mut().shutdown();
            true
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_did_change_occlusion_state(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let Ok(window) = obj.downcast::<NSWindow>() else {
                return;
            };
            let visible = window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible);
            self.ivars().host.borrow_mut().set_occluded(!visible);
            if visible {
                self.ivars().metal_layer.setNeedsDisplay();
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            self.ivars().host.borrow_mut().set_occluded(false);
            self.ivars().metal_layer.setNeedsDisplay();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            let _ = self
                .ivars()
                .host
                .borrow_mut()
                .dispatch(PlatformEvent::FocusLost);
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

        #[unsafe(method(applicationWillTerminate:))]
        fn application_will_terminate(&self, _notification: &NSNotification) {
            self.ivars().host.borrow_mut().shutdown();
        }
    }

    impl TempoView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        // Claim the entire bounds as opaque to AppKit's private titlebar-move hit test so clicks
        // on titlebar controls are never stolen; window drags are triggered explicitly when a click
        // misses all interactive controls.
        #[unsafe(method(_opaqueRectForWindowMoveWhenInTitlebar))]
        fn opaque_rect_for_window_move_when_in_titlebar(&self) -> NSRect {
            self.bounds()
        }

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

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _event: &NSEvent) {
            self.ivars().host.borrow_mut().sync_cursor(true);
        }

        #[unsafe(method(onDisplayLink:))]
        fn on_display_link(&self, _link: &CADisplayLink) {
            if self.inLiveResize() {
                // During live resize, route redraws through `CALayerDelegate::displayLayer:` so
                // every resize frame presents with `presentsWithTransaction = true`.
                if self.ivars().host.borrow().wants_frame() {
                    self.ivars().metal_layer.setNeedsDisplay();
                }
                return;
            }
            let mut host = self.ivars().host.borrow_mut();
            if host.occluded {
                host.sync_display_link();
                return;
            }
            if host.wants_frame() {
                let _ = host.render(&self.ivars().metal_layer);
            } else {
                host.sync_display_link();
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.dispatch_mouse_moved(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.dispatch_mouse_moved(event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.dispatch_mouse_moved(event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.dispatch_mouse_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let _ = self
                .ivars()
                .host
                .borrow_mut()
                .dispatch(PlatformEvent::MouseExited);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let modifiers = modifiers_from_flags(event.modifierFlags());
            let click_count = event.clickCount().max(1) as u32;

            // Release the mutable borrow before invoking AppKit window operations that
            // synchronously trigger `displayLayer:` on the main thread.
            let titlebar = {
                self.ivars()
                    .host
                    .borrow_mut()
                    .dispatch(PlatformEvent::MouseDown {
                        pos,
                        button: MouseButton::Left,
                        click_count,
                        modifiers,
                    })
                    .titlebar
            };

            if let Some(window) = self.window() {
                match titlebar {
                    TitlebarHit::None => {}
                    TitlebarHit::Drag => window.performWindowDragWithEvent(event),
                    TitlebarHit::DoubleClick => handle_titlebar_double_click(&window),
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.dispatch_mouse_button(event, MouseButton::Left, false);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.dispatch_mouse_button(event, MouseButton::Right, true);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.dispatch_mouse_button(event, MouseButton::Right, false);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.dispatch_mouse_button(event, MouseButton::Middle, true);
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.dispatch_mouse_button(event, MouseButton::Middle, false);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let modifiers = modifiers_from_flags(event.modifierFlags());
            // Trackpads report logical points directly; discrete mouse wheels report line detents,
            // scaled to 40 logical points per detent.
            let delta = if event.hasPreciseScrollingDeltas() {
                Vec2::new(event.scrollingDeltaX() as f32, event.scrollingDeltaY() as f32)
            } else {
                Vec2::new(
                    event.scrollingDeltaX() as f32 * 40.0,
                    event.scrollingDeltaY() as f32 * 40.0,
                )
            };
            let _ = self
                .ivars()
                .host
                .borrow_mut()
                .dispatch(PlatformEvent::Scroll {
                    pos,
                    delta,
                    modifiers,
                });
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let modifiers = modifiers_from_flags(event.modifierFlags());
            let delta = event.magnification() as f32;
            let _ = self
                .ivars()
                .host
                .borrow_mut()
                .dispatch(PlatformEvent::Pinch {
                    pos,
                    delta,
                    modifiers,
                });
        }

        // Intercept `Cmd`-modified shortcuts before AppKit routes them to the menu bar so handled
        // shortcuts don't beep while unhandled ones (e.g. `Cmd+Q`, `Cmd+W`) fall through.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let modifiers = modifiers_from_flags(event.modifierFlags());
            if !modifiers.super_key || event.isARepeat() {
                false
            } else if let Some(key) = key_from_event(event) {
                self.ivars()
                    .host
                    .borrow_mut()
                    .dispatch(PlatformEvent::KeyDown { key, modifiers })
                    .handled
            } else {
                false
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.isARepeat() {
                return;
            }
            let modifiers = modifiers_from_flags(event.modifierFlags());
            if let Some(key) = key_from_event(event) {
                let _ = self
                    .ivars()
                    .host
                    .borrow_mut()
                    .dispatch(PlatformEvent::KeyDown { key, modifiers });
            }
        }
    }
);

impl TempoView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        metal_layer: Retained<CAMetalLayer>,
        host: HostState,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TempoViewIvars {
            host: RefCell::new(host),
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

        // AppKit does not deliver `cursorUpdate:` when `CursorUpdate` is combined with
        // `ActiveAlways`; use `ActiveInKeyWindow` so cursor updates remain active.
        let tracking_opts = NSTrackingAreaOptions::InVisibleRect
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::CursorUpdate
            | NSTrackingAreaOptions::ActiveInKeyWindow;
        // SAFETY: `mtm` proves main-thread execution; `view` owns the tracking area via
        // `addTrackingArea:`, so `owner` remains valid for the tracking area's lifetime.
        let tracking = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                NSRect::ZERO,
                tracking_opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&tracking);

        view
    }

    fn dispatch_mouse_button(&self, event: &NSEvent, button: MouseButton, down: bool) {
        let pos = self.convert_window_point(event.locationInWindow());
        let modifiers = modifiers_from_flags(event.modifierFlags());
        let ev = if down {
            PlatformEvent::MouseDown {
                pos,
                button,
                click_count: event.clickCount().max(1) as u32,
                modifiers,
            }
        } else {
            PlatformEvent::MouseUp {
                pos,
                button,
                modifiers,
            }
        };
        let _ = self.ivars().host.borrow_mut().dispatch(ev);
    }

    fn dispatch_mouse_moved(&self, event: &NSEvent) {
        let pos = self.convert_window_point(event.locationInWindow());
        let modifiers = modifiers_from_flags(event.modifierFlags());
        let _ = self
            .ivars()
            .host
            .borrow_mut()
            .dispatch(PlatformEvent::MouseMoved { pos, modifiers });
    }

    /// Convert AppKit window coordinates (bottom-left origin, Y-up, logical points) into
    /// view-local top-left Y-down logical points.
    fn convert_window_point(&self, window_pt: NSPoint) -> Vec2 {
        let pt = self.convertPoint_fromView(window_pt, None);
        let height = self.bounds().size.height;
        Vec2::new(pt.x as f32, (height - pt.y) as f32)
    }

    /// Sync `CAMetalLayer` scale/drawable size and `GpuState` swapchain size inside a
    /// disabled-actions `CATransaction` so CoreAnimation never implicitly animates resize geometry.
    fn update_drawable_size(&self, size: NSSize) {
        let layer = &self.ivars().metal_layer;
        let scale = self
            .window()
            .map(|w| w.backingScaleFactor())
            .unwrap_or_else(|| layer.contentsScale())
            .max(1.0);
        // Clamp once against device limits so `CAMetalLayer` and `GpuState` share one extent.
        let max_dim = self.ivars().host.borrow().max_texture_dim() as f64;
        let phys_w = (size.width * scale).round().clamp(1.0, max_dim);
        let phys_h = (size.height * scale).round().clamp(1.0, max_dim);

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
            .host
            .borrow_mut()
            .resize(phys_w as u32, phys_h as u32, scale);
        CATransaction::commit();
    }
}

fn modifiers_from_flags(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        alt: flags.contains(NSEventModifierFlags::Option),
        ctrl: flags.contains(NSEventModifierFlags::Control),
        super_key: flags.contains(NSEventModifierFlags::Command),
    }
}

/// Map a macOS `NSEvent` key press (Carbon virtual keycode + characters) into a platform-neutral [`Key`].
fn key_from_event(event: &NSEvent) -> Option<Key> {
    // Carbon virtual keycodes for non-printable navigation/control keys.
    match event.keyCode() {
        36 | 76 => return Some(Key::Enter),
        48 => return Some(Key::Tab),
        49 => return Some(Key::Space),
        51 => return Some(Key::Backspace),
        53 => return Some(Key::Escape),
        117 => return Some(Key::Delete),
        123 => return Some(Key::Left),
        124 => return Some(Key::Right),
        125 => return Some(Key::Down),
        126 => return Some(Key::Up),
        _ => {}
    }

    let chars = event.charactersIgnoringModifiers()?.to_string();
    let ch = chars.chars().next()?;
    if ch.is_control() {
        return None;
    }
    Some(Key::Char(ch.to_ascii_lowercase()))
}

/// Honor macOS's `AppleActionOnDoubleClick` user preference for titlebar double-clicks.
fn handle_titlebar_double_click(window: &NSWindow) {
    let pref = NSUserDefaults::standardUserDefaults()
        .stringForKey(ns_string!("AppleActionOnDoubleClick"))
        .map(|s| s.to_string());
    match pref.as_deref() {
        Some("Minimize") => window.miniaturize(None),
        Some("None") => {}
        _ => {
            if !window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                window.zoom(None);
            }
        }
    }
}
