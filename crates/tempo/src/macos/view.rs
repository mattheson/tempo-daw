//! Objective-C `NSView` subclass ([`TempoView`]) hosting Tempo's `CAMetalLayer`, implementing
//! AppKit/QuartzCore delegates (`CALayerDelegate`, `NSWindowDelegate`, `NSApplicationDelegate`,
//! `NSDraggingDestination`), and converting AppKit bottom-left Y-up coordinates into top-left
//! logical points.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSAutoresizingMaskOptions, NSDragOperation,
    NSDraggingDestination, NSDraggingInfo, NSEvent, NSPasteboardTypeFileURL, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSViewLayerContentsRedrawPolicy, NSWindow, NSWindowDelegate,
    NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_quartz_core::{CADisplayLink, CALayer, CALayerDelegate, CAMetalLayer, CATransaction};

use super::controller::{SharedController, TitlebarAction, modifiers_from_flags};

/// Objective-C instance variables stored on [`TempoView`].
pub(super) struct TempoViewIvars {
    controller: SharedController,
    metal_layer: Retained<CAMetalLayer>,
    /// Cached `(raw_url, resolved_path)` for the active Finder drag so `draggingUpdated:`
    /// avoids repeatedly resolving Finder file-reference URLs on the main thread.
    drag_path_cache: RefCell<Option<(String, PathBuf)>>,
}

// SAFETY: `TempoView` subclasses `NSView` with `MainThreadOnly` thread affinity matching AppKit;
// every `#[unsafe(method(...))]` selector and parameter/return type matches the corresponding
// AppKit/QuartzCore protocol or `NSView` / `NSResponder` override signature.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TempoViewIvars]
    /// Main-thread-only `NSView` subclass hosting `CAMetalLayer` and forwarding AppKit input,
    /// resize, occlusion, and Finder drag-and-drop callbacks to [`super::controller::Controller`].
    pub(super) struct TempoView;

    unsafe impl NSObjectProtocol for TempoView {}

    unsafe impl CALayerDelegate for TempoView {
        #[unsafe(method(displayLayer:))]
        fn display_layer(&self, _layer: &CALayer) {
            self.render_in_transaction();
        }
    }

    unsafe impl NSWindowDelegate for TempoView {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            self.ivars().controller.borrow_mut().shutdown();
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
            let mut ctrl = self.ivars().controller.borrow_mut();
            ctrl.occluded = !visible;
            if visible {
                ctrl.request_redraw();
            } else {
                ctrl.sync_display_link();
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            let mut ctrl = self.ivars().controller.borrow_mut();
            ctrl.occluded = false;
            ctrl.request_redraw();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            self.ivars().controller.borrow_mut().on_resign_key();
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
            self.ivars().controller.borrow_mut().shutdown();
        }
    }

    unsafe impl NSDraggingDestination for TempoView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.drag_operation(sender)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.drag_operation(sender)
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.ivars().drag_path_cache.borrow_mut().take();
            self.ivars().controller.borrow_mut().on_drag_exit();
        }

        #[unsafe(method(draggingEnded:))]
        fn dragging_ended(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) {
            self.ivars().drag_path_cache.borrow_mut().take();
            self.ivars().controller.borrow_mut().on_drag_ended();
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let path = self.cached_drag_file_path(sender);
            self.ivars().drag_path_cache.borrow_mut().take();
            if let Some(path) = path {
                let pos = self.convert_window_point(sender.draggingLocation());
                self.ivars()
                    .controller
                    .borrow_mut()
                    .on_drop_file(path, pos)
            } else {
                self.ivars().controller.borrow_mut().on_drag_ended();
                false
            }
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
        // on transport controls are never stolen; Tempo triggers `performWindowDragWithEvent:`
        // explicitly when a click misses all controls in the titlebar strip.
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
            // `setFrameSize:` to `NSView` matches its `(NSSize) -> void` signature.
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            self.update_drawable_size(new_size);
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            // SAFETY: `self` is an initialized `NSView` subclass on the main thread; forwarding
            // `viewDidChangeBackingProperties` to `NSView` matches its `() -> void` signature.
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.update_drawable_size(self.bounds().size);
            self.ivars().metal_layer.setNeedsDisplay();
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _event: &NSEvent) {
            self.ivars().controller.borrow_mut().sync_cursor(true);
        }

        #[unsafe(method(onDisplayLink:))]
        fn on_display_link(&self, _link: &CADisplayLink) {
            if self.inLiveResize() {
                // During live resize, route redraws through `CALayerDelegate::displayLayer:` so
                // every resize frame presents with `presentsWithTransaction = true`.
                let active = {
                    let ctrl = self.ivars().controller.borrow();
                    ctrl.needs_redraw || ctrl.state.is_playing() || ctrl.state.is_animating()
                };
                if active {
                    self.ivars().metal_layer.setNeedsDisplay();
                }
                return;
            }
            let mut ctrl = self.ivars().controller.borrow_mut();
            if ctrl.occluded {
                ctrl.sync_display_link();
                return;
            }
            if ctrl.needs_redraw || ctrl.state.is_playing() || ctrl.state.is_animating() {
                ctrl.render_frame(false);
            } else {
                ctrl.sync_display_link();
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.handle_mouse_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().controller.borrow_mut().on_cursor_left();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let mods = modifiers_from_flags(event.modifierFlags());
            let click_count = event.clickCount();

            // Release the mutable borrow before invoking AppKit window operations that
            // synchronously trigger `displayLayer:` on the main thread.
            let action = {
                let mut ctrl = self.ivars().controller.borrow_mut();
                ctrl.on_left_press(pos, mods, click_count)
            };

            if let Some(window) = self.window() {
                match action {
                    TitlebarAction::None => {}
                    TitlebarAction::Drag => window.performWindowDragWithEvent(event),
                    TitlebarAction::Zoom => {
                        if !window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                            window.zoom(None);
                        }
                    }
                    TitlebarAction::Minimize => window.miniaturize(None),
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            self.ivars().controller.borrow_mut().on_left_release();
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                let pos = self.convert_window_point(event.locationInWindow());
                let mods = modifiers_from_flags(event.modifierFlags());
                let mut ctrl = self.ivars().controller.borrow_mut();
                ctrl.on_cursor_moved(pos, mods);
                ctrl.interaction.on_middle_press();
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.ivars()
                    .controller
                    .borrow_mut()
                    .interaction
                    .on_middle_release();
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let mods = modifiers_from_flags(event.modifierFlags());
            // Trackpads report logical points directly; discrete mouse wheels report line clicks,
            // scaled to 40 logical points per detent.
            let (dx, dy) = if event.hasPreciseScrollingDeltas() {
                (event.scrollingDeltaX() as f32, event.scrollingDeltaY() as f32)
            } else {
                (
                    event.scrollingDeltaX() as f32 * 40.0,
                    event.scrollingDeltaY() as f32 * 40.0,
                )
            };
            self.ivars()
                .controller
                .borrow_mut()
                .on_scroll(pos, dx, dy, mods);
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            let pos = self.convert_window_point(event.locationInWindow());
            let delta = event.magnification() as f32;
            self.ivars().controller.borrow_mut().on_pinch(pos, delta);
        }

        // Intercept `Cmd`-modified shortcuts before AppKit routes them to the menu bar so handled
        // DAW shortcuts don't beep while unhandled ones (e.g. `Cmd+Q`, `Cmd+W`) fall through.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let mods = modifiers_from_flags(event.modifierFlags());
            if !mods.super_key || event.isARepeat() {
                false
            } else {
                let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
                self.ivars().controller.borrow_mut().handle_key(
                    event.keyCode(),
                    chars.as_deref(),
                    mods,
                )
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.isARepeat() {
                return;
            }
            let mods = modifiers_from_flags(event.modifierFlags());
            let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
            let _ = self.ivars().controller.borrow_mut().handle_key(
                event.keyCode(),
                chars.as_deref(),
                mods,
            );
        }
    }
);

impl TempoView {
    /// Allocate and configure a `CAMetalLayer`-backed [`TempoView`] filling `frame` (AppKit
    /// logical points) with pointer tracking and Finder file-URL drag registration.
    pub(super) fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        metal_layer: Retained<CAMetalLayer>,
        controller: SharedController,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TempoViewIvars {
            controller,
            metal_layer: metal_layer.clone(),
            drag_path_cache: RefCell::new(None),
        });
        // SAFETY: `this` is freshly allocated on the main thread with initialized ivars; calling
        // `NSView`'s designated initializer `initWithFrame:` returns a retained `TempoView`.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // Set `wantsLayer` before `DuringViewResize` so AppKit wires `makeBackingLayer`
        // and routes resize redraws to `CALayerDelegate::displayLayer:`.
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::DuringViewResize);

        let tracking_opts = NSTrackingAreaOptions::InVisibleRect
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::CursorUpdate
            | NSTrackingAreaOptions::ActiveAlways;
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

        // SAFETY: `NSPasteboardTypeFileURL` is an immutable AppKit extern static `NSString` valid
        // for the lifetime of the process.
        let drag_types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&drag_types);

        view
    }

    /// Update `CAMetalLayer` scale and GPU surface size inside a disabled-actions `CATransaction`
    /// so CoreAnimation never implicitly animates layer geometry during live resize.
    fn update_drawable_size(&self, size: NSSize) {
        let scale = self
            .window()
            .map(|w| w.backingScaleFactor())
            .unwrap_or(2.0)
            .max(1.0);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let layer = &self.ivars().metal_layer;
        if (layer.contentsScale() - scale).abs() > f64::EPSILON {
            layer.setContentsScale(scale);
        }
        self.ivars()
            .controller
            .borrow_mut()
            .resize_if_needed(size.width, size.height, scale);
        CATransaction::commit();
    }

    /// Synchronously resize and render inside `CALayerDelegate::displayLayer:` with
    /// `presentsWithTransaction = true`.
    fn render_in_transaction(&self) {
        let bounds = self.bounds();
        self.update_drawable_size(bounds.size);
        self.ivars().controller.borrow_mut().render_frame(true);
    }

    /// Convert an AppKit window point (bottom-left origin, Y-up, logical points) into Tempo's
    /// view-local logical point coordinates (top-left origin, Y-down).
    fn convert_window_point(&self, window_pt: NSPoint) -> (f32, f32) {
        let pt = self.convertPoint_fromView(window_pt, None);
        let height = self.bounds().size.height;
        (pt.x as f32, (height - pt.y) as f32)
    }

    /// Resolve the dragged Finder file URL once per drag session, caching `(raw_url, path)` across
    /// `draggingUpdated:` callbacks.
    fn cached_drag_file_path(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<PathBuf> {
        let url_ns = pasteboard_single_file_url(sender)?;
        let url_str = url_ns.to_string();
        if let Some((cached_url, cached_path)) = self.ivars().drag_path_cache.borrow().as_ref() {
            if *cached_url == url_str {
                return Some(cached_path.clone());
            }
        }
        let url = NSURL::URLWithString(&url_ns)?;
        let path = PathBuf::from(url.path()?.to_string());
        *self.ivars().drag_path_cache.borrow_mut() = Some((url_str, path.clone()));
        Some(path)
    }

    fn drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        let Some(path) = self.cached_drag_file_path(sender) else {
            self.ivars().drag_path_cache.borrow_mut().take();
            self.ivars().controller.borrow_mut().on_drag_ended();
            return NSDragOperation::None;
        };
        let pos = self.convert_window_point(sender.draggingLocation());
        if self
            .ivars()
            .controller
            .borrow_mut()
            .on_drag_hover(path, pos)
        {
            NSDragOperation::Copy
        } else {
            NSDragOperation::None
        }
    }

    fn handle_mouse_moved(&self, event: &NSEvent) {
        let pos = self.convert_window_point(event.locationInWindow());
        let mods = modifiers_from_flags(event.modifierFlags());
        self.ivars()
            .controller
            .borrow_mut()
            .on_cursor_moved(pos, mods);
    }
}

/// Extract the file URL string when the drag pasteboard contains exactly one item.
// TODO: Support multi-file Finder drops (default to stacking vertically across consecutive
// tracks, auto-creating tracks as needed, with a modifier key to place horizontally end-to-end
// on a single track).
fn pasteboard_single_file_url(
    sender: &ProtocolObject<dyn NSDraggingInfo>,
) -> Option<Retained<NSString>> {
    let items = sender.draggingPasteboard().pasteboardItems()?;
    if items.len() != 1 {
        return None;
    }
    // SAFETY: `NSPasteboardTypeFileURL` is an immutable AppKit extern static `NSString` valid
    // for the lifetime of the process.
    items
        .objectAtIndex(0)
        .stringForType(unsafe { NSPasteboardTypeFileURL })
}
