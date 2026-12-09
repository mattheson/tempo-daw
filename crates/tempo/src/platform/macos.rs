//! Native macOS AppKit + CoreAnimation (`CAMetalLayer`) window shell.
//!
//! # Thread Contract
//! **Main thread only.** All AppKit and CoreAnimation calls require [`MainThreadMarker`].

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};
use objc2_quartz_core::CAMetalLayer;

use crate::gpu::GpuState;

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("on the main thread");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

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
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };

    w.setTitle(ns_string!("Tempo"));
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
