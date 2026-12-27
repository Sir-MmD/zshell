//! Colour schemes: a few that come with Zshell, and the user's own.

use crate::screen::{DARK, LIGHT, Scheme};
use serde::{Deserialize, Serialize};

const CONTRAST: Scheme = Scheme {
    fg: 0xffffff, bg: 0x000000, cursor: 0xffe14d, cursor_text: 0x000000, select: 0x264f78,
    ansi: [
        0x000000, 0xff6b60, 0x5af78e, 0xf3f99d, 0x6cb8ff, 0xff8df0, 0x6ff2f0, 0xf1f1f0,
        0x8a8a8a, 0xff9a92, 0x9dffbf, 0xffffc4, 0xa5d4ff, 0xffbdf7, 0xb0fffd, 0xffffff,
    ],
};
const CLASSIC: Scheme = Scheme {
    fg: 0xd0d0d0, bg: 0x000000, cursor: 0x19c43f, cursor_text: 0x000000, select: 0x4a5560,
    ansi: [
        0x000000, 0xcd2222, 0x1fb83a, 0xc9b01c, 0x3a6fe0, 0xc045c0, 0x1fb5b5, 0xd8d8d8,
        0x7a7a7a, 0xff5555, 0x4be36a, 0xf5e060, 0x7ea6ff, 0xf27df2, 0x5ff0f0, 0xffffff,
    ],
};
const SEPIA: Scheme = Scheme {
    fg: 0x4a3f33, bg: 0xf6efdf, cursor: 0xb5532b, cursor_text: 0xffffff, select: 0xe2d5b8,
    ansi: [
        0x4a3f33, 0xb23a2e, 0x5c7a24, 0x9a6b06, 0x2c6a99, 0x8b4a86, 0x2b7d74, 0x8d8069,
        0x6d604e, 0xcc5243, 0x71932f, 0xb8841a, 0x3b82b8, 0xa55f9f, 0x37978c, 0x2e261d,
    ],
};

const BUILT_IN: [(&str, Scheme); 5] = [("Night", DARK), ("Classic Black", CLASSIC), ("High Contrast", CONTRAST), ("Paper White", LIGHT), ("Sepia", SEPIA)];
pub const DEFAULT: &str = "Night";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    text: String,
    background: String,
    cursor: String,
    selection: String,
    colors: Vec<String>,
}

pub fn hex(c: u32) -> String { format!("#{c:06x}") }

/// Reads "#rrggbb".
pub fn color(text: &str) -> Option<u32> {
    let text = text.trim().trim_start_matches('#');
    (text.len() == 6).then(|| u32::from_str_radix(text, 16).ok()).flatten()
}

/// White or black, whichever is easier to read on this colour.
fn on(c: u32) -> u32 {
    let light = (c >> 16 & 255) * 3 + (c >> 8 & 255) * 6 + (c & 255);
    if light > 1400 { 0x000000 } else { 0xffffff }
}

impl Named {
    pub fn from(name: &str, s: &Scheme) -> Named {
        Named { name: name.into(), text: hex(s.fg), background: hex(s.bg), cursor: hex(s.cursor), selection: hex(s.select), colors: s.ansi.iter().map(|c| hex(*c)).collect() }
    }

    pub fn scheme(&self) -> Scheme {
        let or = |text: &str, other| color(text).unwrap_or(other);
        let cursor = or(&self.cursor, DARK.cursor);
        let mut ansi = DARK.ansi;
        for (to, from) in ansi.iter_mut().zip(&self.colors) {
            *to = or(from, *to);
        }
        Scheme { fg: or(&self.text, DARK.fg), bg: or(&self.background, DARK.bg), cursor, cursor_text: on(cursor), select: or(&self.selection, DARK.select), ansi }
    }

    /// What the editor shows, as pairs of setting and value. `set` reads them back.
    pub fn parts(&self) -> Vec<(&'static str, String)> {
        const NAMES: [&str; 16] = [
            "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
            "Bright black", "Bright red", "Bright green", "Bright yellow", "Bright blue", "Bright magenta", "Bright cyan", "Bright white",
        ];
        let mut all = vec![("Text", self.text.clone()), ("Background", self.background.clone()), ("Cursor", self.cursor.clone()), ("Selection", self.selection.clone())];
        all.extend(NAMES.into_iter().zip(self.colors.iter().cloned()));
        all
    }

    pub fn read(name: &str, parts: &[String]) -> Result<Named, String> {
        if let Some(bad) = parts.iter().find(|p| color(p).is_none()) {
            return Err(format!("\"{bad}\" is not a color. Write it like #1e90ff."));
        }
        let p = |i: usize| parts[i].trim().to_string();
        Ok(Named { name: name.into(), text: p(0), background: p(1), cursor: p(2), selection: p(3), colors: parts[4..].to_vec() })
    }
}

pub fn names(own: &[Named]) -> Vec<String> {
    BUILT_IN.iter().map(|(n, _)| n.to_string()).chain(own.iter().map(|n| n.name.clone())).collect()
}

pub fn is_built_in(name: &str) -> bool { BUILT_IN.iter().any(|(n, _)| *n == name) }

pub fn find(own: &[Named], name: &str) -> Scheme {
    let built_in = BUILT_IN.iter().find(|(n, _)| *n == name).map(|(_, s)| *s);
    built_in.or_else(|| own.iter().find(|n| n.name == name).map(Named::scheme)).unwrap_or(DARK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_survive_a_file() {
        let named = Named::from("mine", &LIGHT);
        let text = toml::to_string(&named).unwrap();
        let back: Named = toml::from_str(&text).unwrap();
        assert_eq!((back.scheme().fg, back.scheme().ansi), (LIGHT.fg, LIGHT.ansi));
        let parts: Vec<String> = back.parts().into_iter().map(|(_, v)| v).collect();
        assert_eq!(Named::read("mine", &parts).unwrap(), named);
        assert!(Named::read("mine", &["red".to_string()]).is_err());
        assert_eq!(find(&[named], "nothing").bg, DARK.bg);
    }
}
