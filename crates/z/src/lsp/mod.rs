mod adapter;
mod registry;

pub use adapter::LspAdapter;
pub use registry::{detect_language_id, LspRegistry};
