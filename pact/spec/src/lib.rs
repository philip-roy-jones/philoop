//! PACT (Portable Audio Core Technology) ABI v1 specification, packed
//! real-time event codec, and portable `.pact` bundle format.
pub mod abi;
pub mod bundle;
pub mod events;
pub mod manifest;
pub mod theme;
pub mod ui;

pub use abi::ABI_VERSION;
pub use bundle::{BundleAsset, CoreRef, PluginBundle};
pub use events::{
    track_flags, transport_flags, Event, EventKind, NoteExpression, TrackInfo, TrackKind,
    TrackLocation, Transport, EVENT_SIZE,
};
pub use manifest::{
    BusSpec, Capabilities, Manifest, ParamCurve, ParamKind, ParamSpec, PluginCategory,
    TelemetryKind, TelemetrySpec, ToolSpec, MAX_CHANNELS, MAX_TELEMETRY_FLOATS,
};
pub use theme::{CapStyle, ControlSkin, Palette, ThemeSpec};
pub use ui::{DisplayKind, FaceplateHeader, FaceplateNode, FaceplateSpec, KnobStyle};
