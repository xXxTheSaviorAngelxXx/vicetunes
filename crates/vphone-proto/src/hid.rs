//! USB HID keyboard-page (0x07) usage codes: names and the subset a v0 runner forwards.

const LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
const FKEYS: [&str; 12] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];
const FKEYS_HI: [&str; 12] = [
    "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];
const KEYPAD_DIGITS: [&str; 10] = [
    "Keypad1", "Keypad2", "Keypad3", "Keypad4", "Keypad5", "Keypad6", "Keypad7", "Keypad8",
    "Keypad9", "Keypad0",
];

/// Human-readable name of a HID usage code, `"?"` if unknown.
pub fn key_name(code: u32) -> &'static str {
    match code {
        0x04..=0x1D => LETTERS[(code - 0x04) as usize],
        0x1E..=0x27 => DIGITS[(code - 0x1E) as usize],
        0x28 => "Enter",
        0x29 => "Escape",
        0x2A => "Backspace",
        0x2B => "Tab",
        0x2C => "Space",
        0x2D => "Minus",
        0x2E => "Equal",
        0x2F => "LeftBracket",
        0x30 => "RightBracket",
        0x31 => "Backslash",
        0x32 => "NonUsHash",
        0x33 => "Semicolon",
        0x34 => "Quote",
        0x35 => "Grave",
        0x36 => "Comma",
        0x37 => "Period",
        0x38 => "Slash",
        0x39 => "CapsLock",
        0x3A..=0x45 => FKEYS[(code - 0x3A) as usize],
        0x46 => "PrintScreen",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4A => "Home",
        0x4B => "PageUp",
        0x4C => "Delete",
        0x4D => "End",
        0x4E => "PageDown",
        0x4F => "Right",
        0x50 => "Left",
        0x51 => "Down",
        0x52 => "Up",
        0x53 => "NumLock",
        0x54 => "KeypadDivide",
        0x55 => "KeypadMultiply",
        0x56 => "KeypadMinus",
        0x57 => "KeypadPlus",
        0x58 => "KeypadEnter",
        0x59..=0x62 => KEYPAD_DIGITS[(code - 0x59) as usize],
        0x63 => "KeypadPeriod",
        0x64 => "NonUsBackslash",
        0x65 => "Application",
        0x68..=0x73 => FKEYS_HI[(code - 0x68) as usize],
        0xE0 => "LeftCtrl",
        0xE1 => "LeftShift",
        0xE2 => "LeftAlt",
        0xE3 => "LeftGui",
        0xE4 => "RightCtrl",
        0xE5 => "RightShift",
        0xE6 => "RightAlt",
        0xE7 => "RightGui",
        _ => "?",
    }
}

/// True for the keys an unmodified (v0) runner forwards as kinds 2/3 (protocol.md 4.4): letters,
/// digits, Enter, Backspace, Space, the listed punctuation keys, Delete and both Shift keys.
pub fn forwarded_by_v0_runner(code: u32) -> bool {
    matches!(
        code,
        0x04..=0x28 | 0x2A | 0x2C | 0x2D..=0x30 | 0x33..=0x38 | 0x4C | 0xE1 | 0xE5
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(key_name(0x04), "A");
        assert_eq!(key_name(0x1D), "Z");
        assert_eq!(key_name(0x1E), "1");
        assert_eq!(key_name(0x27), "0");
        assert_eq!(key_name(0x29), "Escape");
        assert_eq!(key_name(0x3A), "F1");
        assert_eq!(key_name(0x45), "F12");
        assert_eq!(key_name(0x52), "Up");
        assert_eq!(key_name(0x59), "Keypad1");
        assert_eq!(key_name(0x62), "Keypad0");
        assert_eq!(key_name(0x68), "F13");
        assert_eq!(key_name(0xE5), "RightShift");
        assert_eq!(key_name(0x01), "?");
    }

    #[test]
    fn v0_subset() {
        assert!(forwarded_by_v0_runner(0x04));
        assert!(forwarded_by_v0_runner(0x28));
        assert!(forwarded_by_v0_runner(0xE1));
        assert!(!forwarded_by_v0_runner(0x29)); // Escape
        assert!(!forwarded_by_v0_runner(0x2B)); // Tab
        assert!(!forwarded_by_v0_runner(0x4A)); // Home
        assert!(!forwarded_by_v0_runner(0x4F)); // arrows
        assert!(!forwarded_by_v0_runner(0x31));
    }
}
