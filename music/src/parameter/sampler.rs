//! Sampler automation is latched at the start of each hit. Store trims as
//! fractions of the take so they keep working after replacing the sample.

use super::{Parameter, Target};
use crate::playlist::Sampler;

macro_rules! sampler_fields {
    (
        knobs { $(
            $knob:ident($number:ident, $name:literal, $min:expr, $max:expr, $unit:literal)
                => |$read:ident| $get:expr, |$write:ident, $v:ident| $set:expr;
        )+ }
        switches { $(
            $switch:ident($flag:ident, $title:literal) => $labels:expr;
        )+ }
    ) => {
        /// Every field has a stable song key, a manual value and a playback
        /// binding. Hit evaluation only needs the key and setter, without
        /// allocating a descriptor or deserializing the sampler.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Field { $($knob,)+ $($switch,)+ }

        impl Field {
            pub const KNOBS: &'static [Self] = &[$(Self::$knob,)+];
            pub const SWITCHES: &'static [Self] = &[$(Self::$switch,)+];
            pub const ALL: [Self; Self::KNOBS.len() + Self::SWITCHES.len()] =
                [$(Self::$knob,)+ $(Self::$switch,)+];

            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$knob => concat!("sampler/", stringify!($number)),)+
                    $(Self::$switch => concat!("sampler/", stringify!($flag)),)+
                }
            }

            pub const fn field(self) -> &'static str {
                match self {
                    $(Self::$knob => stringify!($number),)+
                    $(Self::$switch => stringify!($flag),)+
                }
            }

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$knob => $name,)+
                    $(Self::$switch => $title,)+
                }
            }

            pub const fn labels(self) -> Option<[&'static str; 2]> {
                match self {
                    $(Self::$knob => None,)+
                    $(Self::$switch => Some($labels),)+
                }
            }

            pub fn value(self, sampler: &Sampler) -> f64 {
                match self {
                    $(Self::$knob => { let $read = sampler; $get },)+
                    $(Self::$switch => f64::from(sampler.$flag),)+
                }
            }

            pub fn target(self, sampler: &Sampler) -> Target {
                match self {
                    $(Self::$knob => Target::continuous($name, self.value(sampler), $min, $max, $unit),)+
                    $(Self::$switch => Target::switch($title, sampler.$flag),)+
                }
            }

            /// Preserve native frames, integer cents and explicit reset values
            /// when committing a manual change through the shared editor.
            pub fn setting(self, sampler: &Sampler) -> serde_json::Value {
                match self {
                    $(Self::$knob => serde_json::json!(sampler.$number),)+
                    $(Self::$switch => serde_json::json!(sampler.$flag),)+
                }
            }

            pub fn apply(self, sampler: &mut Sampler, value: f64) {
                match self {
                    $(Self::$knob => {
                        let ($write, $v) = (&*sampler, value);
                        sampler.$number = $set;
                    },)+
                    $(Self::$switch => sampler.$flag = value == 1.,)+
                }
            }
        }
    };
}

sampler_fields! {
    knobs {
        Start(start, "Sample start", 0., 1., "%")
            => |s| fraction(s.start, s.frames),
               |s, v| ((v * s.frames as f64).round() as u64).min(s.frames.saturating_sub(1));
        Length(length, "Sample length", 0., 1., "%")
            => |s| fraction(s.region().1, s.frames),
               |s, v| Some(((v * s.frames as f64).round() as u64).max(1));
        PitchCents(pitch_cents, "Pitch", -4800., 4800., "cents")
            => |s| f64::from(s.pitch_cents), |_s, v| v.round() as i32;
    }
    switches {
        Reverse(reverse, "Reverse") => ["Forward", "Reverse"];
        Normalize(normalize, "Normalize") => ["Original", "Normalized"];
        SwapStereo(swap_stereo, "Swap stereo") => ["Normal", "Swapped"];
        InvertPhase(invert_phase, "Reverse polarity") => ["Normal", "Inverted"];
    }
}

impl Field {
    pub fn parameter(self, sampler: &Sampler) -> Parameter {
        Parameter::native(
            self.key(),
            Some("Sampler"),
            self.target(sampler),
            self.labels(),
        )
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.key() == key)
    }

    pub const fn preview(self) -> bool {
        self.labels().is_none()
    }
}

pub fn fraction(frames: u64, total: u64) -> f64 {
    frames as f64 / total.max(1) as f64
}

/// Evaluate both the editor's waveform and the note generator with the same
/// rounding. Sampler::region clips a length that extends past the take.
pub fn apply(s: &mut Sampler, mut value: impl FnMut(&str) -> Option<f64>) {
    for field in Field::ALL {
        if let Some(v) = value(field.key()) {
            field.apply(s, v);
        }
    }
}

#[test]
fn every_sampler_field_round_trips_through_the_trigger_and_its_descriptor() {
    for field in Field::ALL {
        assert_eq!(Field::parse(field.key()), Some(field));
        assert_eq!(Field::parse(field.field()), None);
        let mut sampler = Sampler {
            frames: 48000,
            ..Sampler::default()
        };
        let target = field.target(&sampler);
        assert_eq!(target.step, !field.preview());
        assert_eq!(target.name, field.name());
        let value = if target.step {
            1.
        } else {
            target.min + 0.75 * (target.max - target.min)
        };
        apply(&mut sampler, |key| (key == field.key()).then_some(value));
        assert_eq!(field.target(&sampler).value, value, "{field:?}");
        assert_eq!(
            field.setting(&sampler),
            serde_json::json!(sampler)[field.field()]
        );
        assert_ne!(value, target.value);
    }
    assert_eq!(Field::parse("sampler/pitch_range"), None);
    assert_eq!(Field::parse("sampler/start/other"), None);
}

#[test]
fn trim_extremes_leave_a_playable_frame_and_scale_to_the_take() {
    let mut sampler = Sampler {
        frames: 10,
        ..Sampler::default()
    };
    apply(&mut sampler, |key| match Field::parse(key)? {
        Field::Start => Some(1.),
        Field::Length => Some(0.),
        _ => None,
    });
    assert_eq!(sampler.region(), (9, 1));
    for frames in [10, 100] {
        sampler.frames = frames;
        Field::Start.apply(&mut sampler, 0.7);
        Field::Length.apply(&mut sampler, 0.5);
        assert_eq!(sampler.region(), (frames * 7 / 10, frames * 3 / 10));
    }
}
