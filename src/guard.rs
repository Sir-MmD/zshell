//! Stands between the parser and the emulator, for the habits of a terminal that a session can change.

use crate::screen::Proxy;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::*;
use unicode_width::UnicodeWidthChar;

/// Marks a cell with blinking text. The emulator has no name for this and leaves the bit alone.
pub const BLINK: Flags = Flags::from_bits_retain(0x8000);

/// What a line feed from the server does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineEnd {
    /// One line down, as every terminal does.
    #[default]
    Down,
    /// Down and to the start of the line.
    Start,
    /// Decided by the first line that arrives.
    Auto,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    /// Programs may switch to the alternate screen, ask for the mouse and mark pasted text.
    pub alternate: bool,
    pub mouse: bool,
    pub bracketed: bool,
    /// An erased screen goes to the scrollback.
    pub keep_cleared: bool,
    pub erase_with_color: bool,
    pub backspace_erases: bool,
    pub blink: bool,
    /// Characters of unclear width take two columns.
    pub wide: bool,
    pub line_end: LineEnd,
    pub keypad_stays: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            alternate: true, mouse: true, bracketed: true, keep_cleared: true, erase_with_color: true, backspace_erases: false, blink: true,
            wide: false, line_end: LineEnd::Down, keypad_stays: true,
        }
    }
}

/// What the emulator does not remember by itself.
#[derive(Debug, Default)]
pub struct State {
    /// Text and background are swapped on the whole screen.
    pub reversed: bool,
    pub keypad: bool,
    after_return: bool,
    /// For `LineEnd::Auto`: whether line feeds come alone.
    alone: Option<bool>,
}

pub struct Guard<'a> {
    pub term: &'a mut Term<Proxy>,
    pub rules: &'a Rules,
    pub state: &'a mut State,
}

impl Guard<'_> {
    /// Erases something, with the color of the background or without any.
    fn erase(&mut self, work: impl FnOnce(&mut Term<Proxy>)) {
        if self.rules.erase_with_color {
            return work(self.term);
        }
        let color = std::mem::replace(&mut self.term.grid_mut().cursor.template.bg, Color::Named(NamedColor::Background));
        work(self.term);
        self.term.grid_mut().cursor.template.bg = color;
    }

    fn allows(&self, mode: &PrivateMode) -> bool {
        use NamedPrivateMode as N;
        let PrivateMode::Named(mode) = mode else { return true };
        match mode {
            N::SwapScreenAndSetRestoreCursor => self.rules.alternate,
            N::ReportMouseClicks | N::ReportCellMouseMotion | N::ReportAllMouseMotion => self.rules.mouse,
            N::BracketedPaste => self.rules.bracketed,
            _ => true,
        }
    }
}

macro_rules! pass {
    ($($name:ident($($arg:ident: $kind:ty),*);)*) => { $(fn $name(&mut self, $($arg: $kind),*) { self.term.$name($($arg),*) })* };
}
macro_rules! erases {
    ($($name:ident($arg:ident: $kind:ty);)*) => { $(fn $name(&mut self, $arg: $kind) { self.erase(|t| t.$name($arg)) })* };
}

impl Handler for Guard<'_> {
    pass! {
        set_title(t: Option<String>); set_cursor_style(s: Option<CursorStyle>); set_cursor_shape(s: CursorShape);
        goto(line: i32, col: usize); goto_line(line: i32); goto_col(col: usize);
        move_up(n: usize); move_down(n: usize); identify_terminal(c: Option<char>); device_status(n: usize);
        move_forward(n: usize); move_backward(n: usize); move_down_and_cr(n: usize); move_up_and_cr(n: usize);
        put_tab(n: u16); bell(); substitute(); newline(); set_horizontal_tabstop();
        move_backward_tabs(n: u16); move_forward_tabs(n: u16); save_cursor_position(); restore_cursor_position();
        clear_tabs(m: TabulationClearMode); set_tabs(n: u16); reverse_index(); set_mode(m: Mode); unset_mode(m: Mode);
        report_mode(m: Mode); set_scrolling_region(top: usize, bottom: Option<usize>);
        set_active_charset(c: CharsetIndex); configure_charset(i: CharsetIndex, c: StandardCharset);
        set_color(i: usize, c: Rgb); dynamic_color_sequence(p: String, i: usize, t: &str); reset_color(i: usize);
        clipboard_store(c: u8, data: &[u8]); clipboard_load(c: u8, t: &str); decaln(); push_title(); pop_title();
        text_area_size_pixels(); text_area_size_chars(); set_hyperlink(h: Option<Hyperlink>);
        report_keyboard_mode(); push_keyboard_mode(m: KeyboardModes); pop_keyboard_modes(n: u16);
        set_keyboard_mode(m: KeyboardModes, b: KeyboardModesApplyBehavior); set_modify_other_keys(m: ModifyOtherKeys);
        report_modify_other_keys(); set_scp(p: ScpCharPath, m: ScpUpdateMode);
    }
    erases! {
        insert_blank(n: usize); scroll_up(n: usize); scroll_down(n: usize); insert_blank_lines(n: usize); delete_lines(n: usize);
        erase_chars(n: usize); delete_chars(n: usize); clear_line(m: LineClearMode);
    }

    fn input(&mut self, c: char) {
        self.state.after_return = false;
        if !(self.rules.wide && unclear(c)) {
            return self.term.input(c);
        }
        // A character that is wide for sure takes the place, and then only the letter changes.
        const WIDE: char = '\u{3000}';
        self.term.input(WIDE);
        let cursor = &self.term.grid().cursor;
        let (line, back) = (cursor.point.line, if cursor.input_needs_wrap { 1 } else { 2 });
        if let Some(col) = cursor.point.column.0.checked_sub(back) {
            let cell = &mut self.term.grid_mut()[line][Column(col)];
            if cell.c == WIDE { cell.c = c }
        }
    }

    fn backspace(&mut self) {
        self.term.backspace();
        if self.rules.backspace_erases && !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.erase(|t| t.erase_chars(1));
        }
    }

    fn carriage_return(&mut self) {
        self.state.after_return = true;
        self.term.carriage_return();
    }

    fn linefeed(&mut self) {
        let alone = *self.state.alone.get_or_insert(!self.state.after_return);
        self.state.after_return = false;
        self.erase(|t| t.linefeed());
        if self.rules.line_end == LineEnd::Start || (self.rules.line_end == LineEnd::Auto && alone) {
            self.term.carriage_return();
        }
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        if !matches!(mode, ClearMode::All) || self.rules.keep_cleared || self.term.mode().contains(TermMode::ALT_SCREEN) {
            return self.erase(|t| t.clear_screen(mode));
        }
        self.erase(|t| {
            t.grid_mut().reset_region(..);
            t.selection = None;
        });
    }

    fn reset_state(&mut self) {
        let keypad = self.rules.keypad_stays && self.state.keypad;
        *self.state = State { keypad, ..Default::default() };
        self.term.reset_state();
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        let flags = &mut self.term.grid_mut().cursor.template.flags;
        match attr {
            Attr::BlinkSlow | Attr::BlinkFast if self.rules.blink => flags.insert(BLINK),
            Attr::CancelBlink => flags.remove(BLINK),
            _ => self.term.terminal_attribute(attr),
        }
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Unknown(5) => self.state.reversed = true,
            // Two older ways to ask for the alternate screen.
            PrivateMode::Unknown(47 | 1047) if self.rules.alternate => {
                self.term.set_private_mode(PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor));
            }
            PrivateMode::Unknown(66) => self.set_keypad_application_mode(),
            mode if self.allows(&mode) => self.term.set_private_mode(mode),
            _ => {}
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Unknown(5) => self.state.reversed = false,
            PrivateMode::Unknown(47 | 1047) if self.term.mode().contains(TermMode::ALT_SCREEN) => {
                self.term.unset_private_mode(PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor));
            }
            PrivateMode::Unknown(66) => self.unset_keypad_application_mode(),
            mode => self.term.unset_private_mode(mode),
        }
    }

    fn report_private_mode(&mut self, mode: PrivateMode) { self.term.report_private_mode(mode) }

    fn set_keypad_application_mode(&mut self) {
        if !self.rules.keypad_stays { self.state.keypad = true }
    }

    fn unset_keypad_application_mode(&mut self) {
        if !self.rules.keypad_stays { self.state.keypad = false }
    }
}

/// Whether fonts for Chinese, Japanese and Korean make this character two columns wide, and others one.
fn unclear(c: char) -> bool {
    !c.is_ascii() && c.width() == Some(1)
        && (c.width_cjk() == Some(2) || matches!(c, '\u{391}'..='\u{3A9}' | '\u{3B1}'..='\u{3C1}' | '\u{3C3}'..='\u{3C9}' | '\u{401}' | '\u{410}'..='\u{44F}' | '\u{451}'))
}
