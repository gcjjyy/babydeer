//! Finder asks for promised files only after an accepted drop. AppKit owns the
//! providers, which retain their delegates. All extraction runs off the main thread.
#![allow(
    unsafe_code,
    reason = "AppKit delegate declarations and typed Cocoa objects"
)]
use std::{ptr, sync::mpsc::Sender};

use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSFilePromiseProvider, NSFilePromiseProviderDelegate,
};
use objc2_foundation::{
    NSArray, NSError, NSOperationQueue, NSPoint, NSRect, NSSize, NSString, NSURL,
};

use crate::promises::Promise;

type Done = Sender<Result<(), String>>;

struct Delivery {
    file: Promise,
    queue: Retained<NSOperationQueue>,
}

define_class!(
    // SAFETY: NSObject has no custom subclassing requirements. The delegate
    // contains only thread-safe data and its methods match Apple's protocol.
    #[unsafe(super(NSObject))]
    #[name = "BabyDeerDelivery"]
    #[ivars = Delivery]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSFilePromiseProviderDelegate for Delegate {
        #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
        fn file_name(&self, _: &NSFilePromiseProvider, _: &NSString) -> Retained<NSString> {
            NSString::from_str(&self.ivars().file.name)
        }

        #[unsafe(method_id(operationQueueForFilePromiseProvider:))]
        fn delivery_queue(&self, _: &NSFilePromiseProvider) -> Retained<NSOperationQueue> {
            self.ivars().queue.clone()
        }

        #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
        fn write_file(
            &self,
            _: &NSFilePromiseProvider,
            url: &NSURL,
            complete: &block2::DynBlock<dyn Fn(*mut NSError)>,
        ) {
            let success = url
                .to_file_path()
                .is_some_and(|path| path.is_absolute() && (self.ivars().file.write)(&path));
            if success {
                complete.call((ptr::null_mut(),));
            } else {
                // SAFETY: No userInfo dictionary is needed.
                let error = unsafe {
                    NSError::errorWithDomain_code_userInfo(
                        &NSString::from_str("io.github.gcjjyy.babydeer"),
                        1,
                        None,
                    )
                };
                complete.call((Retained::as_ptr(&error).cast_mut(),));
            }
        }
    }
);

define_class!(
    // SAFETY: AppKit calls NSDraggingSource only on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BabyDeerDragSource"]
    #[ivars = Done]
    struct Source;
    unsafe impl NSObjectProtocol for Source {}
    unsafe impl NSDraggingSource for Source {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn mask(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn finished(&self, _: &NSDraggingSession, _: NSPoint, _: NSDragOperation) {
            let _ = self.ivars().send(Ok(()));
        }
    }
);

pub fn start(files: Vec<Promise>, done: Done) -> Result<(), String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("AppKit needs the main thread".into());
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app.keyWindow() else {
        return Ok(());
    };
    let Some(view) = window.contentView() else {
        return Ok(());
    };
    let Some(event) = app.currentEvent() else {
        return Ok(());
    };
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return Ok(());
    }
    let point = view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
    let frame = NSRect::new(
        NSPoint::new(point.x - 16.0, point.y - 16.0),
        NSSize::new(32.0, 32.0),
    );
    let queue = NSOperationQueue::new();
    queue.setMaxConcurrentOperationCount(1);
    let icon = app.applicationIconImage();
    let mut items = Vec::with_capacity(files.len());
    for file in files {
        let delegate = Delegate::alloc().set_ivars(Delivery {
            file,
            queue: queue.clone(),
        });
        // SAFETY: Standard NSObject initialisation of a freshly allocated subclass.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        let provider = NSFilePromiseProvider::initWithFileType_delegate(
            NSFilePromiseProvider::alloc(),
            &NSString::from_str("public.data"),
            ProtocolObject::from_ref(&*delegate),
        );
        // SAFETY: userInfo accepts an arbitrary NSObject. Retain the delegate
        // for the provider's lifetime, including after the session ends.
        unsafe {
            provider.setUserInfo(Some(&delegate));
        }
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*provider),
        );
        if let Some(image) = &icon {
            // SAFETY: AppKit accepts NSImage as dragging content.
            unsafe {
                item.setDraggingFrame_contents(frame, Some(image));
            }
        } else {
            item.setDraggingFrame(frame);
        }
        items.push(item);
    }
    let source = Source::alloc(mtm).set_ivars(done);
    // SAFETY: As above, initialising a freshly allocated NSObject.
    let source: Retained<Source> = unsafe { msg_send![super(source), init] };
    let items = NSArray::from_retained_slice(&items);
    let _session = view.beginDraggingSessionWithItems_event_source(
        &items,
        &event,
        ProtocolObject::from_ref(&*source),
    );
    Ok(())
}
