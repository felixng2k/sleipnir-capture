use sleipnir_capture::settings::{Hotkey, HotkeyKey};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

use super::Result;

pub const ESCAPE: u32 = 0xff1b;
pub const F1: u32 = 0xffbe;
const NUM_LOCK: u32 = 0xff7f;
const SCROLL_LOCK: u32 = 0xff14;
pub const FALLBACK_NAME: &str = "Ctrl+Shift+F2";
pub const FALLBACK_HOTKEY: Hotkey = Hotkey {
    control: true,
    shift: true,
    alt: false,
    win: false,
    key: HotkeyKey::Function(2),
};

pub struct Keys {
    first: u8,
    stride: usize,
    symbols: Vec<u32>,
    ignored_locks: Vec<u16>,
}

impl Keys {
    pub fn read(conn: &RustConnection) -> Result<Self> {
        let first = conn.setup().min_keycode;
        let count = conn.setup().max_keycode - first + 1;
        let map = conn.get_keyboard_mapping(first, count)?.reply()?;
        let mut keys = Self {
            first,
            stride: map.keysyms_per_keycode.into(),
            symbols: map.keysyms,
            ignored_locks: vec![u16::from(ModMask::LOCK)],
        };
        let modifiers = conn.get_modifier_mapping()?.reply()?;
        let per_modifier = modifiers.keycodes.len() / 8;
        if per_modifier != 0 {
            for (index, codes) in modifiers.keycodes.chunks_exact(per_modifier).enumerate() {
                if codes.iter().any(|&key| {
                    key != 0 && (keys.contains(key, NUM_LOCK) || keys.contains(key, SCROLL_LOCK))
                }) {
                    let mask = 1 << index;
                    if !keys.ignored_locks.contains(&mask) {
                        keys.ignored_locks.push(mask);
                    }
                }
            }
        }
        Ok(keys)
    }

    pub fn symbol(&self, code: u8) -> u32 {
        self.row(code).first().copied().unwrap_or(0)
    }

    fn row(&self, code: u8) -> &[u32] {
        let Some(offset) = code.checked_sub(self.first) else {
            return &[];
        };
        let start = usize::from(offset) * self.stride;
        self.symbols
            .get(start..start + self.stride)
            .unwrap_or_default()
    }

    fn contains(&self, code: u8, symbol: u32) -> bool {
        self.row(code).contains(&symbol)
    }

    /// Returns false if another X11 client already owns the shortcut.
    pub fn try_grab(&self, conn: &RustConnection, root: Window, hotkey: Hotkey) -> Result<bool> {
        let symbol = match hotkey.key {
            HotkeyKey::Alphanumeric(value) => u32::from(value.to_ascii_lowercase()),
            HotkeyKey::Function(number) => F1 + u32::from(number) - 1,
        };
        let code = (conn.setup().min_keycode..=conn.setup().max_keycode)
            .find(|&code| self.contains(code, symbol))
            .ok_or("The configured capture key is unavailable in the X11 key map.")?;
        let mut modifiers = 0;
        for (enabled, mask) in [
            (hotkey.control, ModMask::CONTROL),
            (hotkey.shift, ModMask::SHIFT),
            (hotkey.alt, ModMask::M1),
            (hotkey.win, ModMask::M4),
        ] {
            if enabled {
                modifiers |= u16::from(mask);
            }
        }
        let mut variants = vec![modifiers];
        for &lock in &self.ignored_locks {
            variants.extend(variants.clone().into_iter().map(|value| value | lock));
        }
        variants.sort_unstable();
        variants.dedup();
        for (index, &variant) in variants.iter().enumerate() {
            let result = conn
                .grab_key(
                    false,
                    root,
                    ModMask::from(variant),
                    code,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .check();
            match result {
                Ok(()) => {}
                Err(ReplyError::X11Error(error)) if error.error_kind == ErrorKind::Access => {
                    // A conflict can affect just one lock-key combination. Release
                    // any variants already reserved before trying another shortcut.
                    for &acquired in &variants[..index] {
                        conn.ungrab_key(code, root, ModMask::from(acquired))?
                            .check()?;
                    }
                    return Ok(false);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(true)
    }
}
