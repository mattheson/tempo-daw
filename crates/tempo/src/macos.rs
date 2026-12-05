use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSColor, NSCursor, NSDragOperation, NSDraggingDestination, NSDraggingInfo,
    NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem, NSPasteboardTypeFileURL, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSViewLayerContentsRedrawPolicy, NSWindow, NSWindowDelegate,
    NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSURL, NSUserDefaults, ns_string,
};
use objc2_quartz_core::{CADisplayLink, CALayer, CALayerDelegate, CAMetalLayer, CATransaction};

use crate::app::AppState;
use crate::arrangement::{STATUS_BAR_HEIGHT, build_arrangement_ui, timeline_id};
use crate::gpu::{GpuState, RenderOutcome};
use crate::transport::TRANSPORT_BAR_HEIGHT;
use crate::ui::{CursorHint, InteractionState, Modifiers, PinchEvent, Rect, ScrollEvent};

const INITIAL_WINDOW_W: f64 = 1280.0;
const INITIAL_WINDOW_H: f64 = 760.0;
const MIN_WINDOW_W: f64 = 720.0;
const MIN_WINDOW_H: f64 = 420.0;

// macOS virtual key codes for non-printable navigation/editing keys.
const KEY_RETURN: u16 = 36;
const KEY_SPACE: u16 = 49;
const KEY_BACKSPACE: u16 = 51;
const KEY_ESCAPE: u16 = 53;
const KEY_KEYPAD_ENTER: u16 = 76;
const KEY_FORWARD_DELETE: u16 = 117;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TitlebarAction {
    None,
    Drag,
    Zoom,
    Minimize,
}

struct Controller {
    gpu: GpuState,
    interaction: InteractionState<AppState>,
    state: AppState,
    last_cursor: CursorHint,
    occluded: bool,
    needs_redraw: bool,
    display_link: Option<Retained<CADisplayLink>>,
}

impl Controller {
    fn new(gpu: GpuState) -> Self {
        Self {
            gpu,
            interaction: InteractionState::default(),
            state: AppState::demo(),
            last_cursor: CursorHint::Default,
            occluded: false,
            needs_redraw: true,
            display_link: None,
        }
    }

    fn set_display_link(&mut self, link: Retained<CADisplayLink>) {
        self.display_link = Some(link);
    }

    fn sync_display_link(&self) {
        if let Some(link) = &self.display_link {
            let active =
                !self.occluded && (self.needs_redraw || self.state.is_playing() || self.state.is_animating());
            link.setPaused(!active);
        }
    }

    fn request_redraw(&mut self) {
        self.needs_redraw = true;
        self.sync_display_link();
    }

    fn sync_cursor(&mut self, force: bool) {
        let hint = self.interaction.cursor_hint();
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

    fn update_timeline_height(&mut self, logical_h: f32, scale: f32) {
        let timeline_h = self
            .interaction
            .bounds_of(timeline_id())
            .map(|r| (logical_h - r.y - STATUS_BAR_HEIGHT - 1.0 / scale).max(0.0))
            .unwrap_or_else(|| {
                (logical_h
                    - TRANSPORT_BAR_HEIGHT
                    - self.state.viewport.ruler_height
                    - STATUS_BAR_HEIGHT
                    - 3.0 / scale)
                    .max(0.0)
            });
        self.state.on_resize(timeline_h);
    }

    fn resize_if_needed(&mut self, logical_w: f64, logical_h: f64, scale: f64) -> bool {
        let scale_f32 = (scale as f32).max(1.0);
        let phys_w = (logical_w * scale).round().max(1.0) as u32;
        let phys_h = (logical_h * scale).round().max(1.0) as u32;
        let resized = self.gpu.resize(phys_w, phys_h, scale_f32);
        if resized {
            self.update_timeline_height(phys_h as f32 / scale_f32, scale_f32);
        }
        resized
    }

    fn render_frame(&mut self, sync_with_transaction: bool) {
        self.needs_redraw = false;
        self.state.flush_audio_sync();
        self.state.sync_from_audio();
        let outcome = {
            let project = self.state.project();
            self.gpu
                .retain_waveform_assets(|id| project.asset(id).is_some());
            let scale = self.gpu.scale_factor();
            let mut root = build_arrangement_ui(&self.state, scale);
            self.gpu
                .render(&mut root, &mut self.interaction, sync_with_transaction)
        };
        match outcome {
            RenderOutcome::Presented => self.occluded = false,
            RenderOutcome::Occluded => self.occluded = true,
            RenderOutcome::Retry => self.needs_redraw = true,
        }
        self.sync_cursor(false);
        self.sync_display_link();
    }

    fn on_left_press(
        &mut self,
        pos: (f32, f32),
        mods: Modifiers,
        click_count: isize,
    ) -> TitlebarAction {
        self.interaction.on_cursor_moved(pos, mods, &mut self.state);
        let hit = self.interaction.on_left_press(mods, &mut self.state);
        self.sync_cursor(false);

        let action = if !hit && pos.1 < TRANSPORT_BAR_HEIGHT {
            if click_count == 2 && modifiers_empty(mods) {
                titlebar_double_click_action()
            } else {
                TitlebarAction::Drag
            }
        } else {
            TitlebarAction::None
        };

        if action == TitlebarAction::None {
            self.request_redraw();
        }
        action
    }

    fn on_left_release(&mut self) {
        self.interaction.on_left_release(&mut self.state);
        self.state.end_drag();
        self.sync_cursor(false);
        self.request_redraw();
    }

    fn on_resign_key(&mut self) {
        self.interaction.on_left_release(&mut self.state);
        self.interaction.on_middle_release();
        self.state.end_drag();
        self.request_redraw();
    }

    fn on_cursor_moved(&mut self, pos: (f32, f32), mods: Modifiers) {
        let dirty = self.interaction.on_cursor_moved(pos, mods, &mut self.state);
        self.sync_cursor(false);
        if dirty {
            self.request_redraw();
        }
    }

    fn on_cursor_left(&mut self) {
        self.interaction.on_cursor_left();
        // Reset cached cursor hint without overwriting AppKit's window-edge resize cursors.
        self.last_cursor = CursorHint::Default;
        self.request_redraw();
    }

    fn on_scroll(&mut self, pos: (f32, f32), dx: f32, dy: f32, mods: Modifiers) {
        let zoom_mod = mods.super_key || mods.ctrl || mods.alt;
        self.interaction.on_scroll(
            ScrollEvent {
                x: pos.0,
                y: pos.1,
                dx,
                dy,
                zoom_mod,
                shift: mods.shift,
                bounds: Rect::default(),
            },
            &mut self.state,
        );
        self.request_redraw();
    }

    fn on_pinch(&mut self, pos: (f32, f32), delta: f32) {
        self.interaction.on_pinch(
            PinchEvent {
                x: pos.0,
                y: pos.1,
                delta,
                bounds: Rect::default(),
            },
            &mut self.state,
        );
        self.request_redraw();
    }

    fn handle_key(&mut self, key_code: u16, chars: Option<&str>, mods: Modifiers) -> bool {
        let (logical_w, _) = self.gpu.logical_size();
        let timeline_bounds = self.interaction.bounds_of(timeline_id());

        let changed = match key_code {
            KEY_SPACE if !mods.super_key && !mods.ctrl && !mods.alt => {
                if mods.shift {
                    self.state.continue_from_pause();
                } else {
                    self.state.toggle_playback();
                }
                true
            }
            KEY_RETURN | KEY_KEYPAD_ENTER if !mods.super_key && !mods.ctrl && !mods.alt => {
                self.state.return_to_zero();
                true
            }
            KEY_BACKSPACE | KEY_FORWARD_DELETE if !mods.super_key && !mods.ctrl && !mods.alt => {
                self.state.delete_selected_clip()
            }
            KEY_ESCAPE => self.state.clear_selection(),
            _ => chars.is_some_and(|ch| {
                self.state.handle_char_key(
                    ch,
                    mods,
                    self.interaction.cursor,
                    timeline_bounds,
                    logical_w,
                )
            }),
        };

        if changed {
            self.request_redraw();
        }
        changed
    }

    fn on_drop_file(&mut self, path: PathBuf, pos: (f32, f32)) -> bool {
        let timeline_bounds = self.interaction.bounds_of(timeline_id());
        let loaded = self
            .state
            .drop_audio_file(&path, Some(pos), timeline_bounds);
        if loaded {
            self.request_redraw();
        }
        loaded
    }

    fn shutdown(&mut self) {
        if let Some(link) = self.display_link.take() {
            link.invalidate();
        }
        self.gpu.wait_idle();
    }
}

fn modifiers_empty(m: Modifiers) -> bool {
    !m.shift && !m.alt && !m.super_key && !m.ctrl
}

fn modifiers_from_flags(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        alt: flags.contains(NSEventModifierFlags::Option),
        super_key: flags.contains(NSEventModifierFlags::Command),
        ctrl: flags.contains(NSEventModifierFlags::Control),
    }
}

fn titlebar_double_click_action() -> TitlebarAction {
    let defaults = NSUserDefaults::standardUserDefaults();
    let pref = defaults
        .stringForKey(ns_string!("AppleActionOnDoubleClick"))
        .map(|s| s.to_string());
    match pref.as_deref() {
        Some("Minimize") => TitlebarAction::Minimize,
        Some("None") => TitlebarAction::None,
        _ => TitlebarAction::Zoom,
    }
}

struct TempoViewIvars {
    controller: Rc<RefCell<Controller>>,
    metal_layer: Retained<CAMetalLayer>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TempoViewIvars]
    struct TempoView;

    unsafe impl NSObjectProtocol for TempoView {}

    unsafe impl CALayerDelegate for TempoView {
        #[unsafe(method(displayLayer:))]
        fn display_layer(&self, _layer: &CALayer) {
            self.render_in_transaction();
        }
    }

    unsafe impl NSDraggingDestination for TempoView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if pasteboard_has_file_url(sender) {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if pasteboard_has_file_url(sender) {
                let pos = self.convert_window_point(sender.draggingLocation());
                self.ivars()
                    .controller
                    .borrow_mut()
                    .on_cursor_moved(pos, Modifiers::default());
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.ivars().controller.borrow_mut().on_cursor_left();
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let pos = self.convert_window_point(sender.draggingLocation());
            let paths = pasteboard_file_paths(sender);
            let mut ctrl = self.ivars().controller.borrow_mut();
            let mut handled = false;
            for path in paths {
                if ctrl.on_drop_file(path, pos) {
                    handled = true;
                }
            }
            handled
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
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            self.update_drawable_size(new_size);
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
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
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        metal_layer: Retained<CAMetalLayer>,
        controller: Rc<RefCell<Controller>>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TempoViewIvars {
            controller,
            metal_layer: metal_layer.clone(),
        });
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

        let drag_types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&drag_types);

        view
    }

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

    fn render_in_transaction(&self) {
        let bounds = self.bounds();
        self.update_drawable_size(bounds.size);
        self.ivars().controller.borrow_mut().render_frame(true);
    }

    fn convert_window_point(&self, window_pt: NSPoint) -> (f32, f32) {
        let pt = self.convertPoint_fromView(window_pt, None);
        let height = self.bounds().size.height;
        (pt.x as f32, (height - pt.y) as f32)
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

fn pasteboard_has_file_url(sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let pb = sender.draggingPasteboard();
    let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
    pb.availableTypeFromArray(&types).is_some()
}

fn pasteboard_file_paths(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let pb = sender.draggingPasteboard();
    let Some(items) = pb.pasteboardItems() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in items {
        if let Some(url_str) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) {
            if let Some(url) = NSURL::URLWithString(&url_str) {
                if let Some(path) = url.path() {
                    paths.push(PathBuf::from(path.to_string()));
                }
            }
        }
    }
    paths
}

struct WindowDelegateIvars {
    controller: Rc<RefCell<Controller>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowDelegateIvars]
    struct TempoWindowDelegate;

    unsafe impl NSObjectProtocol for TempoWindowDelegate {}

    unsafe impl NSWindowDelegate for TempoWindowDelegate {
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
);

impl TempoWindowDelegate {
    fn new(mtm: MainThreadMarker, controller: Rc<RefCell<Controller>>) -> Retained<Self> {
        let this = mtm
            .alloc::<Self>()
            .set_ivars(WindowDelegateIvars { controller });
        unsafe { msg_send![super(this), init] }
    }
}

struct AppDelegateIvars {
    controller: RefCell<Weak<RefCell<Controller>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    struct TempoAppDelegate;

    unsafe impl NSObjectProtocol for TempoAppDelegate {}

    unsafe impl NSApplicationDelegate for TempoAppDelegate {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn application_should_terminate_after_last_window_closed(
            &self,
            _sender: &NSApplication,
        ) -> bool {
            true
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn application_will_terminate(&self, _notification: &NSNotification) {
            if let Some(ctrl) = self.ivars().controller.borrow().upgrade() {
                ctrl.borrow_mut().shutdown();
            }
        }
    }
);

impl TempoAppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            controller: RefCell::new(Weak::new()),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_controller(&self, controller: &Rc<RefCell<Controller>>) {
        *self.ivars().controller.borrow_mut() = Rc::downgrade(controller);
    }
}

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
