//! Imaging infrastructure adapters: filesystem repository and CPU compositor.

pub mod cache;
pub mod compositor;
mod jpeg;
mod memory;
mod metadata;
pub mod repository;

pub use cache::CacheDir;
pub use compositor::BilinearCompositor;
pub use memory::{automatic_memory_limit, MAX_AUTOMATIC_LIMIT};
pub use repository::FileImageRepository;
