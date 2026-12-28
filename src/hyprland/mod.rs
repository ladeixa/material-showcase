pub mod client;
pub mod events;
pub mod types;

pub use client::{DispatchCommand, HyprlandClient, HyprlandSockets};
pub use events::{EventStream, HyprlandEvent};
pub use types::{
    Client, CssGaps, HyprlandLayoutOptions, HyprlandProtocol, HyprlandVersion, Monitor,
    OptionValue, VersionInfo, Workspace, WorkspaceRef,
};
