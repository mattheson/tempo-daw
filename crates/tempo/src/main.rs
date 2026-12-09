use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};

fn main() {
    let mtm = MainThreadMarker::new().expect("on the main thread");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800., 600.));

    let w = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            r,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: we avoid UAF/double free with this
        w.setReleasedWhenClosed(false);
        w
    };

    w.setTitle(ns_string!("Tempo"));
    w.center();
    w.makeKeyAndOrderFront(None);

    app.activate();
    app.run();
    unreachable!();
}
