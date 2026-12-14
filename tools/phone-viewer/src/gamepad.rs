//! Gamepad via gilrs, translated to protocol kinds 6 to 8 exactly as protocol.md 4.3 says:
//! buttons by XInput bit index, sticks -1..1 with Y up positive after the XInput standard dead
//! zones, triggers 0..1, an axis event only when the value moved by 0.02 or more (and exactly 0
//! when the axis returns to centre).

use gilrs::{Axis, Button, EventType, Gilrs};
use vphone_proto::pad::{AxisFilter, PadAxis, PadButton};
use vphone_proto::InputEvent;

/// Protocol button for a gilrs button; `None` for triggers (axes), Guide and unmapped ones.
/// gilrs names the shoulders `LeftTrigger`/`RightTrigger` and the analog triggers `*Trigger2`.
pub fn protocol_button(b: Button) -> Option<PadButton> {
    Some(match b {
        Button::DPadUp => PadButton::DPadUp,
        Button::DPadDown => PadButton::DPadDown,
        Button::DPadLeft => PadButton::DPadLeft,
        Button::DPadRight => PadButton::DPadRight,
        Button::Start => PadButton::Start,
        Button::Select => PadButton::Back,
        Button::LeftThumb => PadButton::LeftThumb,
        Button::RightThumb => PadButton::RightThumb,
        Button::LeftTrigger => PadButton::LeftShoulder,
        Button::RightTrigger => PadButton::RightShoulder,
        Button::South => PadButton::A,
        Button::East => PadButton::B,
        Button::West => PadButton::X,
        Button::North => PadButton::Y,
        _ => return None,
    })
}

/// Protocol axis for a gilrs stick axis. On Windows gilrs passes the XInput thumb values through,
/// so Y is already positive when the stick is pushed up, which is what the protocol wants.
fn stick_axis(a: Axis) -> Option<PadAxis> {
    Some(match a {
        Axis::LeftStickX => PadAxis::LeftX,
        Axis::LeftStickY => PadAxis::LeftY,
        Axis::RightStickX => PadAxis::RightX,
        Axis::RightStickY => PadAxis::RightY,
        _ => return None,
    })
}

/// Reads gilrs and yields protocol events.
pub struct Pad {
    gilrs: Gilrs,
    filter: AxisFilter,
    /// Latest raw position of every axis, indexed by [`PadAxis::id`].
    latest: [f32; 6],
}

impl Pad {
    pub fn new() -> Option<Pad> {
        match Gilrs::new() {
            Ok(g) => Some(Pad::with(g)),
            Err(gilrs::Error::NotImplemented(g)) => {
                log::warn!("gamepad backend not implemented on this platform");
                Some(Pad::with(g))
            }
            Err(e) => {
                log::warn!("gamepad disabled: {e}");
                None
            }
        }
    }

    fn with(g: Gilrs) -> Pad {
        for (_, gp) in g.gamepads() {
            log::info!("gamepad: {}", gp.name());
        }
        Pad {
            gilrs: g,
            filter: AxisFilter::new(),
            latest: [0.0; 6],
        }
    }

    /// Drain pending gilrs events. Button events are appended in order; axis positions are only
    /// remembered and turned into events by [`Pad::flush_axes`].
    pub fn poll(&mut self, out: &mut Vec<InputEvent>) {
        while let Some(ev) = self.gilrs.next_event() {
            match ev.event {
                EventType::ButtonPressed(b, _) => {
                    if let Some(b) = protocol_button(b) {
                        out.push(InputEvent::PadButtonDown { bit: b.bit() });
                    }
                }
                EventType::ButtonReleased(b, _) => {
                    if let Some(b) = protocol_button(b) {
                        out.push(InputEvent::PadButtonUp { bit: b.bit() });
                    }
                }
                EventType::ButtonChanged(Button::LeftTrigger2, v, _) => {
                    self.latest[PadAxis::LeftTrigger.id() as usize] = v.clamp(0.0, 1.0)
                }
                EventType::ButtonChanged(Button::RightTrigger2, v, _) => {
                    self.latest[PadAxis::RightTrigger.id() as usize] = v.clamp(0.0, 1.0)
                }
                EventType::AxisChanged(a, v, _) => {
                    if let Some(axis) = stick_axis(a) {
                        self.latest[axis.id() as usize] = v.clamp(-1.0, 1.0);
                    }
                }
                EventType::Connected => log::info!("gamepad connected"),
                EventType::Disconnected => {
                    log::info!("gamepad disconnected");
                    self.latest = [0.0; 6];
                }
                _ => {}
            }
        }
    }

    /// Emit axis events for values that moved enough (or returned to centre) since the last emit.
    pub fn flush_axes(&mut self, out: &mut Vec<InputEvent>) {
        let mut axes = Vec::new();
        self.filter.update(self.latest, &mut axes);
        out.extend(
            axes.into_iter()
                .map(|(axis, value)| InputEvent::PadAxis { axis, value }),
        );
    }

    /// Forget what was sent (after kind 10 or whenever pad input was not being forwarded), so the
    /// next flush reports the current stick positions again.
    pub fn forget_sent(&mut self) {
        self.filter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gilrs_buttons_map_to_the_protocol_ids() {
        let expect = [
            (Button::DPadUp, 0),
            (Button::DPadDown, 1),
            (Button::DPadLeft, 2),
            (Button::DPadRight, 3),
            (Button::Start, 4),
            (Button::Select, 5),
            (Button::LeftThumb, 6),
            (Button::RightThumb, 7),
            (Button::LeftTrigger, 8),
            (Button::RightTrigger, 9),
            (Button::South, 12),
            (Button::East, 13),
            (Button::West, 14),
            (Button::North, 15),
        ];
        for (b, id) in expect {
            assert_eq!(protocol_button(b).map(PadButton::bit), Some(id), "{b:?}");
        }
        assert_eq!(protocol_button(Button::LeftTrigger2), None);
        assert_eq!(protocol_button(Button::Mode), None);
    }

    #[test]
    fn gilrs_sticks_map_to_the_protocol_axes() {
        assert_eq!(stick_axis(Axis::LeftStickX), Some(PadAxis::LeftX));
        assert_eq!(stick_axis(Axis::LeftStickY), Some(PadAxis::LeftY));
        assert_eq!(stick_axis(Axis::RightStickX), Some(PadAxis::RightX));
        assert_eq!(stick_axis(Axis::RightStickY), Some(PadAxis::RightY));
        assert_eq!(stick_axis(Axis::LeftZ), None);
    }
}
