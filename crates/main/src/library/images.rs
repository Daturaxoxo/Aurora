use image::DynamicImage;
use image::imageops::FilterType;
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    image::load_from_memory(bytes).ok()
}

pub fn resize(source: &DynamicImage, width: f32, height: f32, scale: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let w = (width * scale).round().max(1.0) as u32;
    let h = (height * scale).round().max(1.0) as u32;
    let resized = source.resize_to_fill(w, h, FilterType::Lanczos3).into_rgba8();
    SharedPixelBuffer::clone_from_slice(resized.as_raw(), w, h)
}

pub fn frame(source: &DynamicImage, width: f32, height: f32, scale: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let ratio = source.width() as f32 / source.height().max(1) as f32;
    if ratio >= 1.3 {
        return resize(source, width, height, scale);
    }
    let w = (width * scale).round().max(1.0) as u32;
    let h = (height * scale).round().max(1.0) as u32;
    let mut canvas = source.resize_to_fill(16, 9, FilterType::Triangle).resize_exact(w, h, FilterType::CatmullRom).brighten(-45).into_rgba8();
    let whole = source.resize(w, h, FilterType::Lanczos3).into_rgba8();
    let (x, y) = ((w - whole.width().min(w)) / 2, (h - whole.height().min(h)) / 2);
    image::imageops::overlay(&mut canvas, &whole, x as i64, y as i64);
    SharedPixelBuffer::clone_from_slice(canvas.as_raw(), w, h)
}
