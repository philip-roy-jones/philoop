//! Declarations for mixer parameters. Keys are part of the project format.
use crate::mixer::{DEFAULT_EQ_HZ, DEFAULT_EQ_WIDTH, EQ_MAX_DB, EQ_MAX_HZ, EQ_MIN_HZ, MAX_VOLUME};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Gain,
    Pan,
    Percent,
    Db,
    Hz,
    Bpm,
    Switch([&'static str; 2]),
}

#[derive(Clone, Copy, Debug)]
pub struct Scale {
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub unit: Unit,
}

impl Scale {
    pub const fn new(min: f64, max: f64, default: f64, unit: Unit) -> Self {
        Self {
            min,
            max,
            default,
            unit,
        }
    }

    pub const fn switch(default: bool, labels: [&'static str; 2]) -> Self {
        Self::new(0., 1., if default { 1. } else { 0. }, Unit::Switch(labels))
    }

    pub fn continuous(self) -> bool {
        !matches!(self.unit, Unit::Switch(_))
    }

    pub fn contains(self, value: f64) -> bool {
        (self.min..=self.max).contains(&value)
    }

    pub fn clamp(self, value: f64) -> f64 {
        value.clamp(self.min, self.max)
    }

    pub fn text(self, value: f64) -> String {
        match self.unit {
            Unit::Percent | Unit::Pan => format!("{:.1}", value * 100.),
            _ => format!("{value:.3}"),
        }
    }

    pub fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim().to_ascii_lowercase();
        let number = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let value = match self.unit {
            Unit::Gain => match text.strip_suffix("db") {
                Some(db) => 10.0_f64.powf(number(db)? / 20.0),
                None => number(&text)?,
            },
            Unit::Percent | Unit::Pan => number(text.strip_suffix('%').unwrap_or(&text))? / 100.,
            Unit::Db => number(text.strip_suffix("db").unwrap_or(&text))?,
            Unit::Hz => number(text.strip_suffix("hz").unwrap_or(&text))?,
            Unit::Bpm => number(text.strip_suffix("bpm").unwrap_or(&text))?,
            Unit::Switch(_) => return None,
        };
        value.is_finite().then_some(self.clamp(value))
    }
}

macro_rules! controls {
    ($group:ident { $( $field:ident => ($key:literal, $name:literal, $scale:expr) ),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $group { $( $field ),+ }
        impl $group {
            pub const ALL: &'static [Self] = &[$( Self::$field ),+];

            pub fn parse(key: &str) -> Option<Self> {
                match key { $( $key => Some(Self::$field), )+ _ => None }
            }

            pub const fn key(self) -> &'static str {
                match self { $( Self::$field => $key ),+ }
            }

            pub const fn name(self) -> &'static str {
                match self { $( Self::$field => $name ),+ }
            }

            pub const fn scale(self) -> Scale {
                match self { $( Self::$field => $scale ),+ }
            }
        }
    };
}

controls!(Strip {
    Gain => ("gain", "Volume", Scale::new(0., MAX_VOLUME, 1., Unit::Gain)),
    Pan => ("pan", "Pan", Scale::new(-1., 1., 0., Unit::Pan)),
    Separation => ("stereo_sep", "Stereo separation", Scale::new(-1., 1., 0., Unit::Percent)),
    Mute => ("mute", "Mute", Scale::switch(false, ["Audible", "Muted"])),
    Swap => ("swap_stereo", "Swap stereo", Scale::switch(false, ["Normal", "Swapped"])),
    Invert => ("invert_phase", "Invert phase", Scale::switch(false, ["Normal", "Inverted"])),
    Effects => ("fx_enabled", "Effects", Scale::switch(true, ["Bypassed", "Active"])),
});

controls!(EqField {
    Db => ("db", "Gain", Scale::new(-EQ_MAX_DB, EQ_MAX_DB, 0., Unit::Db)),
    Hz => ("hz", "Frequency", Scale::new(EQ_MIN_HZ, EQ_MAX_HZ, DEFAULT_EQ_HZ[1], Unit::Hz)),
    Width => ("width", "Width", Scale::new(0., 1., DEFAULT_EQ_WIDTH, Unit::Percent)),
});

controls!(Performance {
    Swing => ("swing_mix", "Swing mix", Scale::new(0., 1., 1., Unit::Percent)),
    Tempo => ("tempo", "Tempo", Scale::new(10., 522., 120., Unit::Bpm)),
});

controls!(Slot {
    Mix => ("mix", "Wet / dry", Scale::new(0., 1., 1., Unit::Percent)),
    Bypass => ("bypass", "Bypass", Scale::switch(false, ["Active", "Bypassed"])),
});

/// Bind a declared control to its instance. Mixers use these same bindings
/// for manual edits, temporary overrides and Playlist lane identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mixer<'a> {
    Track(Strip),
    Eq(usize, EqField),
    Output(&'a str),
    Slot(&'a str, Slot),
}

impl<'a> Mixer<'a> {
    pub fn parse(key: &'a str) -> Option<Self> {
        if let Some(field) = Strip::parse(key) {
            return Some(Self::Track(field));
        }
        if let Some(bus) = key
            .strip_prefix("output:")
            .or_else(|| key.strip_prefix("send:"))
        {
            return (!bus.is_empty()).then_some(Self::Output(bus));
        }
        if let Some((id, field)) = crate::automation::slot_target(key) {
            return Some(Self::Slot(id, Slot::parse(field)?));
        }
        let (index, field) = key.strip_prefix("eq/")?.split_once('/')?;
        let i = match index {
            "0" => 0,
            "1" => 1,
            "2" => 2,
            _ => return None,
        };
        Some(Self::Eq(i, EqField::parse(field)?))
    }

    pub fn key(self) -> String {
        match self {
            Self::Track(field) => field.key().into(),
            Self::Eq(i, field) => format!("eq/{i}/{}", field.key()),
            Self::Output(id) => format!("output:{id}"),
            Self::Slot(id, field) => format!("slot/{id}/{}", field.key()),
        }
    }

    pub fn scale(self) -> Scale {
        match self {
            Self::Track(field) => field.scale(),
            Self::Eq(i, EqField::Hz) => Scale {
                default: DEFAULT_EQ_HZ[i],
                ..EqField::Hz.scale()
            },
            Self::Eq(_, field) => field.scale(),
            Self::Output(_) => Strip::Gain.scale(),
            Self::Slot(_, field) => field.scale(),
        }
    }

    pub fn path(self, track: &str) -> Value {
        match self {
            Self::Track(field) => json!(["tracks", track, field.key()]),
            Self::Eq(i, field) => json!(["tracks", track, "eq", i.to_string(), field.key()]),
            Self::Output(bus) => json!(["tracks", track, "outputs", bus]),
            Self::Slot(effect, field) => json!(["playlist", "fx", effect, field.key()]),
        }
    }

    pub fn edit(self, track: &str, value: f64) -> Value {
        let value = if matches!(self.scale().unit, Unit::Switch(_)) {
            json!(value >= 0.5)
        } else {
            json!(value)
        };
        match self {
            Self::Track(field) => json!({"op":"track","track":track,(field.key()):value}),
            Self::Eq(i, field) => {
                json!({"op":"track_eq","track":track,"band":i,(field.key()):value})
            }
            Self::Output(bus) => json!({"op":"connect","track":track,"to":bus,"gain":value}),
            Self::Slot(effect, Slot::Mix) => json!({"op":"effect_mix","effect":effect,"mix":value}),
            Self::Slot(effect, Slot::Bypass) => {
                json!({"op":"route_effect","track":track,"effect":effect,"connected":value==false})
            }
        }
    }
}
