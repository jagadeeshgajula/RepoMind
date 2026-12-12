pub mod context;
pub mod engine;
pub mod mcp;
pub mod watch;

mod source;
mod store;
mod syntax;

pub use engine::{
    Dependent, Edge, Engine, FileFacts, IndexReport, IndexStatus, Memory, MemoryKind, SYMBOL_KINDS,
    Symbol, SymbolMatch,
};
