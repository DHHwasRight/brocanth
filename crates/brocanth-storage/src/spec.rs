//! The size specification of a derived image: `brocanth_image::spec`, at
//! the path it had before the render moved to its own crate
//! (`docs/image-variants.md` D108).
//!
//! It parses with the `variants` feature off: a route can answer "that is
//! not a size" with a 400 in a build with no codec in it. The functions
//! answer [`brocanth_image::ImageError`], which `?` turns into
//! [`StorageError`](crate::StorageError) (D139).

pub use brocanth_image::spec::*;
