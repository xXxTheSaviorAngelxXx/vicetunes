//! Typed view of ring events (protocol.md section 3.2).

use crate::hid;
use crate::layout::RawEvent;
use crate::pad::{PadAxis, PadButton};
use std::fmt;

/// Event kind numbers.
pub mod kind {
    pub const TOUCH_MOVE: u32 = 0;
    pub const TOUCH_UP: u32 = 1;
    pub const KEY_DOWN: u32 = 2;
    pub const KEY_UP: u32 = 3;
    pub const MOUSE_MOVE: u32 = 4;
    pub const WHEEL: u32 = 5;
    pub const PAD_BUTTON_DOWN: u32 = 6;
    pub const PAD_BUTTON_UP: u32 = 7;
    pub const PAD_AXIS: u32 = 8;
    pub const TEXT: u32 = 9;
    pub const FOCUS_LOST: u32 = 10;
}

/// Pad axis numbers (kind 8 `id`).
pub mod axis {
    pub const LEFT_X: u32 = 0;
    pub const LEFT_Y: u32 = 1;
    pub const RIGHT_X: u32 = 2;
    pub const RIGHT_Y: u32 = 3;
    pub const LEFT_TRIGGER: u32 = 4;
    pub const RIGHT_TRIGGER: u32 = 5;
}

/// A decoded ring event. Kinds 0 to 3 are baseline (v0); kinds 4 to 10 are v1 proposals.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    /// Kind 0: finger down or move. `id` is the finger slot (the app uses `id & 3`).
    Touch { id: u32, x: f32, y: f32 },
    /// Kind 1: finger up.
    TouchUp { id: u32, x: f32, y: f32 },
    /// Kind 2: USB HID keyboard-page usage code pressed.
    KeyDown { hid: u32 },
    /// Kind 3: USB HID usage code released.
    KeyUp { hid: u32 },
    /// Kind 4: mouse hover with no button.
    Hover { x: f32, y: f32 },
    /// Kind 5: wheel, positive = up.
    Wheel { notches: f32 },
    /// Kind 6: XInput button bit index pressed.
    PadButtonDown { bit: u32 },
    /// Kind 7: XInput button bit index released.
    PadButtonUp { bit: u32 },
    /// Kind 8: pad axis, see [`axis`].
    PadAxis { axis: u32, value: f32 },
    /// Kind 9: UTF-16 code unit of typed text.
    Text { unit: u32 },
    /// Kind 10: release everything.
    FocusLost,
    /// Any other kind; apps must consume and ignore it.
    Unknown(RawEvent),
}

impl InputEvent {
    /// Decode a raw ring event.
    pub fn from_raw(r: RawEvent) -> InputEvent {
        match r.kind {
            kind::TOUCH_MOVE => InputEvent::Touch {
                id: r.id,
                x: r.x,
                y: r.y,
            },
            kind::TOUCH_UP => InputEvent::TouchUp {
                id: r.id,
                x: r.x,
                y: r.y,
            },
            kind::KEY_DOWN => InputEvent::KeyDown { hid: r.id },
            kind::KEY_UP => InputEvent::KeyUp { hid: r.id },
            kind::MOUSE_MOVE => InputEvent::Hover { x: r.x, y: r.y },
            kind::WHEEL => InputEvent::Wheel { notches: r.y },
            kind::PAD_BUTTON_DOWN => InputEvent::PadButtonDown { bit: r.id },
            kind::PAD_BUTTON_UP => InputEvent::PadButtonUp { bit: r.id },
            kind::PAD_AXIS => InputEvent::PadAxis {
                axis: r.id,
                value: r.x,
            },
            kind::TEXT => InputEvent::Text { unit: r.id },
            kind::FOCUS_LOST => InputEvent::FocusLost,
            _ => InputEvent::Unknown(r),
        }
    }

    /// Encode as a raw ring event.
    pub fn to_raw(self) -> RawEvent {
        let ev = |kind, id, x, y| RawEvent { kind, id, x, y };
        match self {
            InputEvent::Touch { id, x, y } => ev(kind::TOUCH_MOVE, id, x, y),
            InputEvent::TouchUp { id, x, y } => ev(kind::TOUCH_UP, id, x, y),
            InputEvent::KeyDown { hid } => ev(kind::KEY_DOWN, hid, 0.0, 0.0),
            InputEvent::KeyUp { hid } => ev(kind::KEY_UP, hid, 0.0, 0.0),
            InputEvent::Hover { x, y } => ev(kind::MOUSE_MOVE, 0, x, y),
            InputEvent::Wheel { notches } => ev(kind::WHEEL, 0, 0.0, notches),
            InputEvent::PadButtonDown { bit } => ev(kind::PAD_BUTTON_DOWN, bit, 0.0, 0.0),
            InputEvent::PadButtonUp { bit } => ev(kind::PAD_BUTTON_UP, bit, 0.0, 0.0),
            InputEvent::PadAxis { axis, value } => ev(kind::PAD_AXIS, axis, value, 0.0),
            InputEvent::Text { unit } => ev(kind::TEXT, unit, 0.0, 0.0),
            InputEvent::FocusLost => ev(kind::FOCUS_LOST, 0, 0.0, 0.0),
            InputEvent::Unknown(r) => r,
        }
    }
}

/// Name of an event kind for logs.
pub fn kind_name(kind: u32) -> &'static str {
    match kind {
        kind::TOUCH_MOVE => "TOUCH_MOVE",
        kind::TOUCH_UP => "TOUCH_UP",
        kind::KEY_DOWN => "KEY_DOWN",
        kind::KEY_UP => "KEY_UP",
        kind::MOUSE_MOVE => "MOUSE_MOVE",
        kind::WHEEL => "WHEEL",
        kind::PAD_BUTTON_DOWN => "PAD_BUTTON_DOWN",
        kind::PAD_BUTTON_UP => "PAD_BUTTON_UP",
        kind::PAD_AXIS => "PAD_AXIS",
        kind::TEXT => "TEXT",
        kind::FOCUS_LOST => "FOCUS_LOST",
        _ => "UNKNOWN",
    }
}

/// Name of a pad axis (`"?"` for an id this version does not define).
pub fn axis_name(axis: u32) -> &'static str {
    PadAxis::from_id(axis).map_or("?", PadAxis::name)
}

/// Name of an XInput button bit index (`"?"` for an id this version does not define).
pub fn pad_button_name(bit: u32) -> &'static str {
    PadButton::from_bit(bit).map_or("?", PadButton::name)
}

/// Decoded name of the `id` field for kinds where it is a code (key, button, axis, text).
pub fn decode_id(r: &RawEvent) -> String {
    match r.kind {
        kind::KEY_DOWN | kind::KEY_UP => hid::key_name(r.id).to_string(),
        kind::PAD_BUTTON_DOWN | kind::PAD_BUTTON_UP => pad_button_name(r.id).to_string(),
        kind::PAD_AXIS => axis_name(r.id).to_string(),
        kind::TEXT => match char::from_u32(r.id) {
            Some(c) if !c.is_control() => format!("'{c}'"),
            _ => "-".to_string(),
        },
        _ => String::new(),
    }
}

/// One-line description: `kind=2 KEY_DOWN id=4 [A] x=0.000 y=0.000`.
pub struct Describe<'a>(pub &'a RawEvent);

impl fmt::Display for Describe<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = self.0;
        write!(f, "kind={} {} id={}", r.kind, kind_name(r.kind), r.id)?;
        let d = decode_id(r);
        if !d.is_empty() {
            write!(f, " [{d}]")?;
        }
        write!(f, " x={:.3} y={:.3}", r.x, r.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_roundtrip_all_kinds() {
        let all = [
            InputEvent::Touch {
                id: 1,
                x: 0.25,
                y: 0.75,
            },
            InputEvent::TouchUp {
                id: 3,
                x: 1.0,
                y: 0.0,
            },
            InputEvent::KeyDown { hid: 0x04 },
            InputEvent::KeyUp { hid: 0xE1 },
            InputEvent::Hover { x: 0.5, y: 0.5 },
            InputEvent::Wheel { notches: -2.0 },
            InputEvent::PadButtonDown { bit: 12 },
            InputEvent::PadButtonUp { bit: 15 },
            InputEvent::PadAxis {
                axis: 5,
                value: 0.5,
            },
            InputEvent::Text { unit: 0x41 },
            InputEvent::FocusLost,
            InputEvent::Unknown(RawEvent {
                kind: 99,
                id: 1,
                x: 2.0,
                y: 3.0,
            }),
        ];
        for e in all {
            assert_eq!(InputEvent::from_raw(e.to_raw()), e);
        }
    }

    #[test]
    fn describe_names_keys() {
        let r = InputEvent::KeyDown { hid: 0x52 }.to_raw();
        let s = Describe(&r).to_string();
        assert!(s.contains("KEY_DOWN") && s.contains("[Up]"), "{s}");
    }
}
