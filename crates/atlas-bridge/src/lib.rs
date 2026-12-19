//! Atlas Bridge — headless runtime facade and typed JSON DTO layer connecting
//! all 9 Atlas domain crates to desktop and mobile UI shells (spec.md Sec 13–16).

pub mod commands_files;
pub mod commands_knowledge;
pub mod commands_media_vocab;
pub mod dto;
pub mod error;
pub mod future_stubs;
pub mod runtime;

pub use dto::*;
pub use error::{ApiError, ApiResult};
pub use future_stubs::{
    AiStatusDto, DisabledSyncProvider, InMemoryExtensionHost, SyncProvider, SyncStatusDto,
};
pub use runtime::AtlasRuntime;
