//! What macOS expects of a program with windows: the bar at the top of the screen with the usual few keys, and links
//! that are opened while it runs. Everything else is in the menus of the windows.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSBundle, NSData, NSString};

pub enum Call { Link(String), Options, Quit }

pub struct Ears { tell: fn(Call) }

define_class!(
    // SAFETY: NSObject asks nothing of the classes below it, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZshellEars"]
    #[ivars = Ears]
    struct Listener;

    impl Listener {
        #[unsafe(method(link:reply:))]
        fn link(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: Apple describes the method like this. The four letters stand for what the event is about.
            let link: Option<Retained<NSAppleEventDescriptor>> = unsafe { msg_send![event, paramDescriptorForKeyword: code(b"----")] };
            if let Some(text) = link.and_then(|d| d.stringValue()) { (self.ivars().tell)(Call::Link(text.to_string())) }
        }

        #[unsafe(method(options:))]
        fn options(&self, _sender: Option<&AnyObject>) { (self.ivars().tell)(Call::Options) }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) { (self.ivars().tell)(Call::Quit) }
    }
);

/// The four letters Apple uses as a number.
const fn code(letters: &[u8; 4]) -> u32 { u32::from_be_bytes(*letters) }

thread_local! {
    /// macOS only borrows it.
    static LISTENER: std::cell::OnceCell<Retained<Listener>> = const { std::cell::OnceCell::new() };
}

/// Fills the bar and listens. To be called once, on the thread of the windows.
pub fn start(name: &str, tell: fn(Call)) {
    let Some(main) = MainThreadMarker::new() else { return };
    let empty = Listener::alloc(main).set_ivars(Ears { tell });
    // SAFETY: `init` of NSObject takes nothing and returns the object.
    let listener: Retained<Listener> = unsafe { msg_send![super(empty), init] };
    let (command, option) = (NSEventModifierFlags::Command, NSEventModifierFlags::Option);
    let whole = NSMenu::new(main);
    let menu = |title: &str, entries: &[(&str, Sel, &str, NSEventModifierFlags, bool)]| {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &NSString::from_str(title));
        for (title, act, key, held, ours) in entries {
            if title.is_empty() { menu.addItem(&NSMenuItem::separatorItem(main)); continue }
            // SAFETY: each selector takes the sender and returns nothing, and somebody below knows it.
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(main), &NSString::from_str(title), Some(*act), &NSString::from_str(key));
                item.setKeyEquivalentModifierMask(*held);
                if *ours { item.setTarget(Some(&listener)) }
                menu.addItem(&item);
            }
        }
        let item = NSMenuItem::new(main);
        item.setSubmenu(Some(&menu));
        whole.addItem(&item);
    };
    let line = ("", sel!(hide:), "", command, false);
    menu(name, &[
        ("Options...", sel!(options:), ",", command, true), line,
        (&format!("Hide {name}"), sel!(hide:), "h", command, false), ("Hide Others", sel!(hideOtherApplications:), "h", command | option, false), ("Show All", sel!(unhideAllApplications:), "", command, false), line,
        (&format!("Quit {name}"), sel!(quit:), "q", command, true),
    ]);
    menu("Window", &[("Minimize", sel!(performMiniaturize:), "m", command, false), ("Zoom", sel!(performZoom:), "", command, false)]);
    let program = NSApplication::sharedApplication(main);
    program.setMainMenu(Some(&whole));
    // A program in a bundle brings its icon for the Dock with it. The bare file has none, and tells it here.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        let icon: &[u8] = if name == "Zftp" { include_bytes!("../../../packaging/icons/zftp.icns") } else { include_bytes!("../../../packaging/icons/zshell.icns") };
        let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(icon));
        // SAFETY: the picture is complete, and the program keeps it.
        unsafe { program.setApplicationIconImage(icon.as_deref()) };
    }
    // SAFETY: the method takes two descriptors, as macOS promises to pass, and the listener lives as long as this thread.
    let _: () = unsafe { msg_send![&*NSAppleEventManager::sharedAppleEventManager(), setEventHandler: &*listener, andSelector: sel!(link:reply:), forEventClass: code(b"GURL"), andEventID: code(b"GURL")] };
    LISTENER.with(|l| { let _ = l.set(listener); });
}
