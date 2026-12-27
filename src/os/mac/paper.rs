//! Printing with the dialog of macOS, which takes a PDF.

use crate::print::Paper;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{NSPrintInfo, NSPrintOperation};
use objc2_foundation::{NSBundle, NSData, NSOperationQueue, NSString};
use std::cell::RefCell;

/// Shows the print dialog and prints. False when the user cancelled.
pub async fn send(paper: Paper) -> Result<bool, String> {
    let (done, answer) = tokio::sync::oneshot::channel();
    {
        let work = RefCell::new(Some((done, paper)));
        // The dialog has to run on the thread of the windows, and not while the window library is at work there.
        let block = RcBlock::new(move || if let Some((done, paper)) = work.borrow_mut().take() { let _ = done.send(print(&paper)); });
        // SAFETY: everything in the block may move to another thread, and it runs only once.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }
    answer.await.map_err(|_| "Could not print.".to_string())?
}

fn print(paper: &Paper) -> Result<bool, String> {
    MainThreadMarker::new().ok_or("Could not print.")?;
    let fault = || "Could not print: macOS did not take the pages.".to_string();
    // The part of macOS that knows PDF is only loaded when something is printed.
    let quartz = NSBundle::bundleWithPath(&NSString::from_str("/System/Library/Frameworks/Quartz.framework"));
    // SAFETY: this is a part of macOS, which does nothing by itself when it is loaded.
    if !quartz.is_some_and(|q| unsafe { q.load() }) { return Err(fault()) }
    let class = AnyClass::get(c"PDFDocument").ok_or_else(fault)?;
    let data = NSData::with_bytes(&paper.pdf());
    // SAFETY: names, arguments and results are as Apple describes them for PDFDocument. 1 stands for "scale down to fit".
    let operation = unsafe {
        let empty: objc2::rc::Allocated<AnyObject> = msg_send![class, alloc];
        let document: Option<Retained<AnyObject>> = msg_send![empty, initWithData: &*data];
        let document = document.ok_or_else(fault)?;
        let operation: Option<Retained<NSPrintOperation>> = msg_send![&*document, printOperationForPrintInfo: &*NSPrintInfo::sharedPrintInfo(), scalingMode: 1isize, autoRotate: true];
        operation.ok_or_else(fault)?
    };
    operation.setJobTitle(Some(&NSString::from_str(&paper.title)));
    // False also stands for an error, but then macOS has shown it.
    Ok(operation.runOperation())
}
