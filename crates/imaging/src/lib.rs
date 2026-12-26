//! Imaging infrastructure adapters: filesystem repository and CPU compositor.

pub mod cache;
pub mod compositor;
mod jpeg;
mod memory;
mod metadata;
pub mod repository;

pub use cache::CacheDir;
pub use compositor::BilinearCompositor;
pub use jpeg::JpegPictures;
pub use memory::{physical_memory, release_free_memory};
pub use repository::FileImageRepository;
