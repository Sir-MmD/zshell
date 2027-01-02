//! What the windows tell beyond what Slint passes on: keys, attention, and how long nobody was here.

use slint::winit_030::WinitWindowAccessor;

/// Whether there is a window at all.
pub fn is_there(w: &slint::Window) -> bool { w.with_winit_window(|_| ()).is_some() }

/// How many real pixels the desktop gives one of its own.
pub fn scale(w: &slint::Window) -> f32 { w.with_winit_window(|w| w.scale_factor() as f32).unwrap_or(1.0) }

pub fn has_keyboard(w: &slint::Window) -> bool { w.with_winit_window(|w| w.has_focus()).unwrap_or(false) }

/// What a key event of the window system knows beyond what Slint passes on.
#[derive(Debug, Clone, Default)]
pub struct Held {
    /// The last key is on the number pad.
    pub pad: bool,
    pub left_alt: bool,
    pub right_alt: bool,
    /// What the last key writes without Shift, Alt and others.
    pub plain: String,
    /// The number of the last key in the kernel.
    pub code: Option<u32>,
}

thread_local! {
    static HELD: std::cell::RefCell<Held> = std::cell::RefCell::default();
}

pub fn held() -> Held { HELD.with(|h| h.borrow().clone()) }

// On Windows one event can report End as its logical key and "1" as its text.
// The same can happen to letters reported as function keys. Slint prefers the
// named key, so forward the actual printable text when the two disagree.
fn printed<'a>(key: &slint::winit_030::winit::keyboard::Key, text: Option<&'a str>) -> Option<&'a str> {
    use slint::winit_030::winit::keyboard::Key;
    if !matches!(key, Key::Named(_)) { return None }
    text.filter(|s| !s.is_empty() && s.chars().all(|c| !c.is_control() && !c.is_whitespace()))
}

#[derive(Default)]
struct PrintedKeys(std::collections::HashMap<slint::winit_030::winit::keyboard::PhysicalKey, slint::SharedString>);

impl PrintedKeys {
    fn forward(&mut self, window: &slint::Window, event: &slint::winit_030::winit::event::WindowEvent) -> bool {
        use slint::platform::WindowEvent as Input;
        use slint::winit_030::winit::event::WindowEvent;
        if matches!(event, WindowEvent::Focused(false)) { self.0.clear() }
        let WindowEvent::KeyboardInput { event, is_synthetic: false, .. } = event else { return false };
        let key = event.physical_key;
        let input = if event.state.is_pressed() {
            let Some(text) = printed(&event.logical_key, event.text.as_deref()) else { return false };
            let text = slint::SharedString::from(text);
            self.0.insert(key, text.clone());
            if event.repeat { Input::KeyPressRepeated { text } } else { Input::KeyPressed { text } }
        } else {
            let Some(text) = self.0.remove(&key) else { return false };
            Input::KeyReleased { text }
        };
        window.dispatch_event(input);
        true
    }
}

/// Some graphics drivers (NVIDIA's on Wayland, for one) hand out one more picture in the old size after a window got a
/// new one. Where nothing moves, no other follows, and the window stays drawn wrong. So there is one more, soon after.
fn drawn_again(draw: impl Fn() + 'static) -> impl Fn() {
    let (timer, draw) = (slint::Timer::default(), std::rc::Rc::new(draw));
    move || {
        let draw = draw.clone();
        timer.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(60), move || draw());
    }
}

/// The same for a dialog. `draw` asks for one more picture of it.
pub fn watch_size(w: &slint::Window, draw: impl Fn() + 'static) {
    use slint::winit_030::{EventResult, winit::event::WindowEvent};
    let again = drawn_again(draw);
    let mut keys = PrintedKeys::default();
    w.on_winit_window_event(move |window, event| {
        if let WindowEvent::Resized(_) = event { again() }
        if keys.forward(window, event) { return EventResult::PreventDefault }
        EventResult::Propagate
    });
}

/// Keeps `held` up to date. It learns of a key right before Slint does.
/// In the terminal window, the keys the user gave a meaning of their own do not reach Slint.
pub fn watch_keys(w: &slint::Window, owner: crate::app::Owner) {
    let maps = owner == crate::app::Owner::Shell;
    use slint::winit_030::{EventResult, winit::{event::WindowEvent, keyboard::{Key, KeyCode, KeyLocation, ModifiersState, PhysicalKey}, platform::{modifier_supplement::KeyEventExtModifierSupplement, scancode::PhysicalKeyExtScancode}}};
    let mods = std::cell::Cell::new(ModifiersState::empty());
    let mut keys = PrintedKeys::default();
    let again = drawn_again(move || if let Some(a) = crate::app::app() { a.main_window(owner).request_redraw() });
    w.on_winit_window_event(move |window, event| {
        window.with_winit_window(|w| crate::os::drops::event(owner, w, event));
        match event {
            WindowEvent::ModifiersChanged(m) => mods.set(m.state()),
            WindowEvent::Resized(_) => again(),
            WindowEvent::KeyboardInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => touch(),
            _ => {}
        }
        HELD.with(|h| match event {
            WindowEvent::KeyboardInput { event, .. } => {
                let (mut h, down) = (h.borrow_mut(), event.state.is_pressed());
                // Left empty, this key alone would repeat the one before it.
                (h.plain, h.code) = (String::new(), None);
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::AltLeft) => h.left_alt = down,
                    PhysicalKey::Code(KeyCode::AltRight) => h.right_alt = down,
                    _ => {
                        h.code = event.physical_key.to_scancode();
                        h.pad = down && event.location == KeyLocation::Numpad;
                        if let Key::Character(c) = event.key_without_modifiers() { h.plain = c.to_string() }
                    }
                }
            }
            WindowEvent::Focused(_) => *h.borrow_mut() = Held::default(),
            _ => {}
        });
        if keys.forward(window, event) { return EventResult::PreventDefault }
        if maps && let WindowEvent::KeyboardInput { event, .. } = event && event.state.is_pressed() {
            let name = match event.key_without_modifiers() {
                Key::Character(c) => c.to_string(),
                Key::Named(n) => name_of(n),
                _ => String::new(),
            };
            let m = mods.get();
            let front: String = [(m.control_key(), "Ctrl+"), (m.alt_key(), "Alt+"), (m.shift_key(), "Shift+"), (m.super_key(), "Super+")].iter().filter(|p| p.0).map(|p| p.1).collect();
            // The menus have their own keys for these, but on a Mac everybody tries the usual ones first.
            if cfg!(target_os = "macos") && front == "Super+" && crate::app::mac_key(&name) { return EventResult::PreventDefault }
            if let Some(key) = crate::keymap::Key::parse(&(front + &name)) && crate::app::take_key(&key) { return EventResult::PreventDefault }
        }
        EventResult::Propagate
    });
}

/// The name of a key as `keymap` writes it.
fn name_of(key: slint::winit_030::winit::keyboard::NamedKey) -> String {
    let name = format!("{key:?}");
    match name.as_str() {
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => name[5..].to_string(),
        "PageUp" => "Page Up".into(),
        "PageDown" => "Page Down".into(),
        "ScrollLock" => "Scroll Lock".into(),
        "ContextMenu" => "Menu".into(),
        _ => name,
    }
}

static TOUCHED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Somebody is here.
pub fn touch() { *TOUCHED.lock().unwrap() = Some(std::time::Instant::now()) }
/// How long nobody touched the keyboard or the mouse.
pub fn quiet_for() -> std::time::Duration { TOUCHED.lock().unwrap().get_or_insert_with(std::time::Instant::now).elapsed() }

/// Asks for a look at this window, unless it has the keyboard already.
pub fn call(w: &slint::Window) {
    w.with_winit_window(|w| if !w.has_focus() { w.request_user_attention(Some(slint::winit_030::winit::window::UserAttentionType::Informational)) });
}

#[cfg(test)]
mod tests {
    use super::printed;
    use slint::winit_030::winit::keyboard::{Key, NamedKey};

    #[test]
    fn printable_text_wins_only_over_a_conflicting_named_key() {
        assert_eq!(printed(&Key::Named(NamedKey::End), Some("1")), Some("1"));
        assert_eq!(printed(&Key::Named(NamedKey::F21), Some("f")), Some("f"));
        assert_eq!(printed(&Key::Named(NamedKey::End), None), None);
        assert_eq!(printed(&Key::Named(NamedKey::Enter), Some("\r")), None);
        assert_eq!(printed(&Key::Named(NamedKey::Space), Some(" ")), None);
        assert_eq!(printed(&Key::Character("1".into()), Some("1")), None);
    }
}
