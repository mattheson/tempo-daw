use std::cell::RefCell;
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSWindow, NSWindowDelegate, NSWindowOcclusionState,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};

use super::controller::{Controller, SharedController};

pub(super) struct WindowDelegateIvars {
    controller: SharedController,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowDelegateIvars]
    pub(super) struct TempoWindowDelegate;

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
    pub(super) fn new(mtm: MainThreadMarker, controller: SharedController) -> Retained<Self> {
        let this = mtm
            .alloc::<Self>()
            .set_ivars(WindowDelegateIvars { controller });
        unsafe { msg_send![super(this), init] }
    }
}

pub(super) struct AppDelegateIvars {
    controller: RefCell<Weak<RefCell<Controller>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub(super) struct TempoAppDelegate;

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
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            controller: RefCell::new(Weak::new()),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub(super) fn set_controller(&self, controller: &SharedController) {
        *self.ivars().controller.borrow_mut() = Rc::downgrade(controller);
    }
}
