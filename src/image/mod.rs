//! Raster images: decoding, encoding and the shared [`Image`] handle.

pub mod inflate;
pub mod png;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

struct ImageData {
    id: u64,
    width: u32,
    height: u32,
    /// Premultiplied ARGB.
    pixels: Vec<u32>,
}

/// A cheaply clonable, immutable image in premultiplied ARGB.
#[derive(Clone)]
pub struct Image(Arc<ImageData>);

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.0.width, self.0.height)
    }
}

impl PartialEq for Image {
    fn eq(&self, o: &Image) -> bool {
        self.0.id == o.0.id
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Image {
    /// Wrap premultiplied ARGB pixels (row-major, `width * height` long).
    pub fn from_premul(width: u32, height: u32, pixels: Vec<u32>) -> Image {
        assert_eq!(pixels.len(), width as usize * height as usize, "pixel count must match size");
        Image(Arc::new(ImageData { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), width, height, pixels }))
    }
    /// From straight (non-premultiplied) RGBA bytes.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Image {
        let px = rgba.chunks_exact(4).map(|c| crate::color::Color::rgba(c[0], c[1], c[2], c[3]).premul()).collect();
        Image::from_premul(width, height, px)
    }
    /// Decode PNG bytes.
    pub fn from_png(bytes: &[u8]) -> Result<Image, png::PngError> {
        png::decode(bytes)
    }
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Image, Box<dyn std::error::Error>> {
        Ok(png::decode(&std::fs::read(path)?)?)
    }
    pub fn width(&self) -> u32 {
        self.0.width
    }
    pub fn height(&self) -> u32 {
        self.0.height
    }
    pub fn pixels(&self) -> &[u32] {
        &self.0.pixels
    }
    /// Stable identity, used when diffing frames.
    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn to_png(&self) -> Vec<u8> {
        png::encode(self.0.width, self.0.height, &self.0.pixels)
    }
}
