//! PACT (Portable Audio Core Technology) ABI v1 specification, packed
//! real-time event codec, and portable `.pact` bundle format.
pub mod abi;
mod agent_view;
pub mod bundle;
pub mod events;
pub mod manifest;

pub use abi::ABI_VERSION;
pub use agent_view::{AgentControl, AgentView};
pub use bundle::{
    BundleAsset, CoreRef, EditorFiles, PluginBundle, WebEditor, MAX_EDITOR_BYTES, MAX_EDITOR_FILES,
    MAX_EDITOR_PATH,
};
pub use events::{
    track_flags, transport_flags, Event, EventKind, NoteExpression, TrackInfo, TrackKind,
    TrackLocation, Transport, EVENT_SIZE,
};
pub use manifest::{
    BusSpec, Capabilities, Manifest, ParamCurve, ParamKind, ParamSpec, PluginCategory,
    TelemetryKind, TelemetrySpec, ToolSpec, MAX_CHANNELS, MAX_TELEMETRY_FLOATS,
};
