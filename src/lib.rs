pub mod context;
pub mod engine;
pub mod mcp;
pub mod watch;

mod source;
mod store;
mod syntax;

pub use engine::{Edge, Engine, FileFacts, IndexReport, Memory, MemoryKind, Symbol};
