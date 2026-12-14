//! Gamepad vocabulary of protocol v1 (section 3.2, kinds 6 to 8) and the runner-side axis
//! conditioning (section 4.3): XInput standard dead zones and the change threshold.
//!
//! Button ids are the bit indices of the XInput button mask. Stick values are -1.0 to 1.0 with
//! **Y positive = up** (as XInput reports it). Triggers are 0.0 to 1.0.

/// Buttons, numbered by their bit in the XInput button mask (kinds 6 and 7, `id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PadButton {
    DPadUp = 0,
    DPadDown = 1,
    DPadLeft = 2,
    DPadRight = 3,
    Start = 4,
    Back = 5,
    LeftThumb = 6,
    RightThumb = 7,
    LeftShoulder = 8,
    RightShoulder = 9,
    A = 12,
    B = 13,
    X = 14,
    Y = 15,
}

impl PadButton {
    /// Every defined button, in bit order.
    pub const ALL: [PadButton; 14] = [
        PadButton::DPadUp,
        PadButton::DPadDown,
        PadButton::DPadLeft,
        PadButton::DPadRight,
        PadButton::Start,
        PadButton::Back,
        PadButton::LeftThumb,
        PadButton::RightThumb,
        PadButton::LeftShoulder,
        PadButton::RightShoulder,
        PadButton::A,
        PadButton::B,
        PadButton::X,
        PadButton::Y,
    ];

    /// The button with this id, `None` for ids this version does not define (apps ignore those).
    pub fn from_bit(bit: u32) -> Option<PadButton> {
        PadButton::ALL.into_iter().find(|b| b.bit() == bit)
    }

    /// The `id` carried by kinds 6 and 7.
    pub fn bit(self) -> u32 {
        self as u32
    }

    /// Name used in logs.
    pub fn name(self) -> &'static str {
        match self {
            PadButton::DPadUp => "DPadUp",
            PadButton::DPadDown => "DPadDown",
            PadButton::DPadLeft => "DPadLeft",
            PadButton::DPadRight => "DPadRight",
            PadButton::Start => "Start",
            PadButton::Back => "Back",
            PadButton::LeftThumb => "LeftThumb",
            PadButton::RightThumb => "RightThumb",
            PadButton::LeftShoulder => "LeftShoulder",
            PadButton::RightShoulder => "RightShoulder",
            PadButton::A => "A",
            PadButton::B => "B",
            PadButton::X => "X",
            PadButton::Y => "Y",
        }
    }

    /// Two-character label for tight on-screen displays.
    pub fn short(self) -> &'static str {
        match self {
            PadButton::DPadUp => "DU",
            PadButton::DPadDown => "DD",
            PadButton::DPadLeft => "DL",
            PadButton::DPadRight => "DR",
            PadButton::Start => "ST",
            PadButton::Back => "BK",
            PadButton::LeftThumb => "LT",
            PadButton::RightThumb => "RT",
            PadButton::LeftShoulder => "LB",
            PadButton::RightShoulder => "RB",
            PadButton::A => "A",
            PadButton::B => "B",
            PadButton::X => "X",
            PadButton::Y => "Y",
        }
    }
}

/// Axes (kind 8, `id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PadAxis {
    LeftX = 0,
    LeftY = 1,
    RightX = 2,
    RightY = 3,
    LeftTrigger = 4,
    RightTrigger = 5,
}

impl PadAxis {
    /// Every defined axis, in id order.
    pub const ALL: [PadAxis; 6] = [
        PadAxis::LeftX,
        PadAxis::LeftY,
        PadAxis::RightX,
        PadAxis::RightY,
        PadAxis::LeftTrigger,
        PadAxis::RightTrigger,
    ];

    /// The axis with this id, `None` for ids this version does not define.
    pub fn from_id(id: u32) -> Option<PadAxis> {
        PadAxis::ALL.into_iter().find(|a| a.id() == id)
    }

    /// The `id` carried by kind 8.
    pub fn id(self) -> u32 {
        self as u32
    }

    /// Name used in logs.
    pub fn name(self) -> &'static str {
        match self {
            PadAxis::LeftX => "LeftX",
            PadAxis::LeftY => "LeftY",
            PadAxis::RightX => "RightX",
            PadAxis::RightY => "RightY",
            PadAxis::LeftTrigger => "LeftTrigger",
            PadAxis::RightTrigger => "RightTrigger",
        }
    }

    /// True for the two triggers (range 0.0 to 1.0 instead of -1.0 to 1.0).
    pub fn is_trigger(self) -> bool {
        matches!(self, PadAxis::LeftTrigger | PadAxis::RightTrigger)
    }
}

/// XInput `XINPUT_GAMEPAD_LEFT_THUMB_DEADZONE` (7849) as a fraction of full deflection (32767).
pub const LEFT_STICK_DEADZONE: f32 = 7849.0 / 32767.0;
/// XInput `XINPUT_GAMEPAD_RIGHT_THUMB_DEADZONE` (8689) as a fraction of full deflection.
pub const RIGHT_STICK_DEADZONE: f32 = 8689.0 / 32767.0;
/// XInput `XINPUT_GAMEPAD_TRIGGER_THRESHOLD` (30) as a fraction of full travel (255).
pub const TRIGGER_THRESHOLD: f32 = 30.0 / 255.0;
/// A changed axis value is sent only if it moved by at least this much since the last value sent
/// (zero is always sent when an axis returns to centre).
pub const SEND_STEP: f32 = 0.02;

/// Radial stick dead zone, rescaled so the edge of the dead zone is 0 and full deflection is 1.
/// The direction is kept. Input and output are -1.0 to 1.0 per axis, Y positive = up.
pub fn stick_deadzone(x: f32, y: f32, deadzone: f32) -> (f32, f32) {
    let mag = (x * x + y * y).sqrt();
    if mag <= deadzone || mag == 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag.min(1.0) - deadzone) / (1.0 - deadzone)).clamp(0.0, 1.0);
    let k = scaled / mag;
    ((x * k).clamp(-1.0, 1.0), (y * k).clamp(-1.0, 1.0))
}

/// Trigger threshold, rescaled so the threshold is 0 and full travel is 1.
pub fn trigger_deadzone(v: f32) -> f32 {
    if v <= TRIGGER_THRESHOLD {
        0.0
    } else {
        ((v.min(1.0) - TRIGGER_THRESHOLD) / (1.0 - TRIGGER_THRESHOLD)).clamp(0.0, 1.0)
    }
}

/// Turns raw pad axis positions into the kind 8 events a runner sends: dead zones first, then
/// change detection against the last value sent.
#[derive(Clone, Debug, Default)]
pub struct AxisFilter {
    sent: [f32; 6],
}

impl AxisFilter {
    pub fn new() -> AxisFilter {
        AxisFilter::default()
    }

    /// `raw` is indexed by [`PadAxis::id`]: sticks -1.0 to 1.0 with Y up, triggers 0.0 to 1.0.
    /// Appends `(axis id, value)` for every axis that must be sent.
    pub fn update(&mut self, raw: [f32; 6], out: &mut Vec<(u32, f32)>) {
        let (lx, ly) = stick_deadzone(raw[0], raw[1], LEFT_STICK_DEADZONE);
        let (rx, ry) = stick_deadzone(raw[2], raw[3], RIGHT_STICK_DEADZONE);
        let cond = [
            lx,
            ly,
            rx,
            ry,
            trigger_deadzone(raw[4]),
            trigger_deadzone(raw[5]),
        ];
        for (id, (&new, old)) in cond.iter().zip(self.sent.iter_mut()).enumerate() {
            let to_centre = new == 0.0 && *old != 0.0;
            if to_centre || (new - *old).abs() >= SEND_STEP {
                *old = new;
                out.push((id as u32, new));
            }
        }
    }

    /// Forget what was sent (the pad is gone or the ring was released): the next `update` sends
    /// nothing for centred axes. Returns the axes that were off-centre and must be zeroed.
    pub fn centre(&mut self, out: &mut Vec<(u32, f32)>) {
        for (id, old) in self.sent.iter_mut().enumerate() {
            if *old != 0.0 {
                *old = 0.0;
                out.push((id as u32, 0.0));
            }
        }
    }

    /// Forget everything without producing events (after a kind 10 the app has reset anyway).
    pub fn reset(&mut self) {
        self.sent = [0.0; 6];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_ids_match_xinput_mask_bits() {
        let expect = [
            (PadButton::DPadUp, 0),
            (PadButton::DPadDown, 1),
            (PadButton::DPadLeft, 2),
            (PadButton::DPadRight, 3),
            (PadButton::Start, 4),
            (PadButton::Back, 5),
            (PadButton::LeftThumb, 6),
            (PadButton::RightThumb, 7),
            (PadButton::LeftShoulder, 8),
            (PadButton::RightShoulder, 9),
            (PadButton::A, 12),
            (PadButton::B, 13),
            (PadButton::X, 14),
            (PadButton::Y, 15),
        ];
        for (b, bit) in expect {
            assert_eq!(b.bit(), bit);
            assert_eq!(PadButton::from_bit(bit), Some(b));
            // the XInput mask value of the button is 1 << bit
            assert_eq!(1u32 << b.bit(), 1u32 << bit);
        }
        assert_eq!(PadButton::from_bit(10), None);
        assert_eq!(PadButton::from_bit(11), None);
        assert_eq!(PadButton::from_bit(16), None);
        assert_eq!(PadButton::ALL.len(), expect.len());
    }

    #[test]
    fn axis_ids() {
        for (i, a) in PadAxis::ALL.into_iter().enumerate() {
            assert_eq!(a.id() as usize, i);
            assert_eq!(PadAxis::from_id(i as u32), Some(a));
        }
        assert_eq!(PadAxis::from_id(6), None);
        assert!(PadAxis::LeftTrigger.is_trigger() && !PadAxis::RightY.is_trigger());
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<_> = PadButton::ALL.iter().map(|b| b.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PadButton::ALL.len());
        let mut shorts: Vec<_> = PadButton::ALL.iter().map(|b| b.short()).collect();
        shorts.sort_unstable();
        shorts.dedup();
        assert_eq!(shorts.len(), PadButton::ALL.len());
    }

    #[test]
    fn xinput_deadzone_constants() {
        assert!((LEFT_STICK_DEADZONE - 0.23954).abs() < 1e-4);
        assert!((RIGHT_STICK_DEADZONE - 0.26517).abs() < 1e-4);
        assert!((TRIGGER_THRESHOLD - 0.11765).abs() < 1e-4);
    }

    #[test]
    fn stick_deadzone_is_radial_and_rescaled() {
        // inside the dead zone, also on a diagonal
        assert_eq!(stick_deadzone(0.2, 0.0, LEFT_STICK_DEADZONE), (0.0, 0.0));
        assert_eq!(stick_deadzone(0.16, 0.16, LEFT_STICK_DEADZONE), (0.0, 0.0));
        // full deflection stays 1, the sign (Y up positive) is kept
        assert_eq!(stick_deadzone(0.0, 1.0, LEFT_STICK_DEADZONE), (0.0, 1.0));
        let (x, y) = stick_deadzone(-0.6, -0.8, RIGHT_STICK_DEADZONE);
        assert!(x < 0.0 && y < 0.0);
        assert!((y / x - 0.8 / 0.6).abs() < 1e-4, "direction kept");
        // just past the edge starts near zero
        let (x, _) = stick_deadzone(LEFT_STICK_DEADZONE + 0.01, 0.0, LEFT_STICK_DEADZONE);
        assert!(x > 0.0 && x < 0.02);
        // beyond the unit circle (a square gate corner) is clamped
        let (x, y) = stick_deadzone(1.0, 1.0, LEFT_STICK_DEADZONE);
        assert!(x <= 1.0 && y <= 1.0 && (x - y).abs() < 1e-6);
    }

    #[test]
    fn trigger_threshold_is_rescaled() {
        assert_eq!(trigger_deadzone(0.0), 0.0);
        assert_eq!(trigger_deadzone(0.1), 0.0);
        assert_eq!(trigger_deadzone(1.0), 1.0);
        let v = trigger_deadzone(0.5);
        assert!(v > 0.4 && v < 0.5);
        assert_eq!(trigger_deadzone(1.5), 1.0);
    }

    #[test]
    fn filter_sends_on_step_and_zero_on_centre() {
        let mut f = AxisFilter::new();
        let mut out = Vec::new();
        f.update([0.0; 6], &mut out);
        assert!(out.is_empty(), "centred pad sends nothing");

        // up on the left stick: Y positive
        f.update([0.0, 1.0, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert_eq!(out, [(1, 1.0)]);
        out.clear();

        // tiny wobble below the step is not sent
        f.update([0.0, 0.995, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert!(out.is_empty());

        // a step of at least 0.02 is
        f.update([0.0, 0.9, 0.0, 0.0, 0.0, 0.0], &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 1);
        out.clear();

        // back to centre: exactly 0, even though the last step was small
        f.update([0.0; 6], &mut out);
        assert_eq!(out, [(1, 0.0)]);
        out.clear();

        // triggers go 0..1
        f.update([0.0, 0.0, 0.0, 0.0, 1.0, 0.3], &mut out);
        assert_eq!(out[0], (4, 1.0));
        assert_eq!(out[1].0, 5);
        out.clear();
        f.centre(&mut out);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|&(_, v)| v == 0.0));
    }

    #[test]
    fn filter_zero_edge_sent_even_for_a_tiny_last_value() {
        let mut f = AxisFilter::new();
        let mut out = Vec::new();
        // just past the dead zone: conditioned value ~0.03 (>= step) is sent
        f.update(
            [LEFT_STICK_DEADZONE + 0.03, 0.0, 0.0, 0.0, 0.0, 0.0],
            &mut out,
        );
        assert_eq!(out.len(), 1);
        out.clear();
        f.update([0.0; 6], &mut out);
        assert_eq!(out, [(0, 0.0)]);
    }
}
