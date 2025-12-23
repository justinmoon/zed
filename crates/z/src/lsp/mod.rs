mod adapter;
mod registry;

pub use adapter::{take_cross_file_buffer_path, LspAdapter};
pub use registry::{detect_language_id, LspRegistry};
