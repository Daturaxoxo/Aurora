use crate::{MainWindow, Preferences, Theme};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    update_frosted_image(main_window);
    let weak = main_window.as_weak();
    main_window.on_frost_changed(move || {
        if let Some(w) = weak.upgrade() {
            update_frosted_image(&w);
        }
    });
}

pub fn update_frosted_image(main_window: &MainWindow) {
    let theme = main_window.global::<Theme>();
    let preferences = main_window.global::<Preferences>();
    let mut art = theme.get_image();
    if preferences.get_blur_background()
        && let Some(image) = frosted(&art, preferences.get_background_blur().max(0) as usize)
    {
        art = image;
    }
    if let Some(image) = frosted(&art, preferences.get_frost_blur().max(0) as usize) {
        theme.set_image_frosted(image);
    }
    theme.set_art(art);
}

// [PRIVATE]
fn frosted(image: &Image, radius: usize) -> Option<Image> {
    let src = image.to_rgba8()?;
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    if sw == 0 || sh == 0 {
        return None;
    }

    let scale = (480_f32 / sw.max(sh) as f32).min(1.0);
    let w = ((sw as f32 * scale).round() as usize).max(1);
    let h = ((sh as f32 * scale).round() as usize).max(1);

    let mut pixels = downscale(src.as_slice(), sw, sh, w, h);
    let mut scratch = vec![[0f32; 4]; w * h];
    for _ in 0..3 {
        blur_rows(&pixels, &mut scratch, w, h, radius);
        blur_columns(&scratch, &mut pixels, w, h, radius);
    }

    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    for (dst, p) in out.make_mut_slice().iter_mut().zip(&pixels) {
        *dst = Rgba8Pixel::new(
            p[0].round() as u8,
            p[1].round() as u8,
            p[2].round() as u8,
            p[3].round() as u8,
        );
    }
    Some(Image::from_rgba8(out))
}

fn downscale(src: &[Rgba8Pixel], sw: usize, sh: usize, w: usize, h: usize) -> Vec<[f32; 4]> {
    let mut sum = vec![[0f32; 4]; w * h];
    let mut count = vec![0u32; w * h];
    for y in 0..sh {
        let ty = y * h / sh;
        for x in 0..sw {
            let i = ty * w + x * w / sw;
            let p = src[y * sw + x];
            let s = &mut sum[i];
            s[0] += p.r as f32;
            s[1] += p.g as f32;
            s[2] += p.b as f32;
            s[3] += p.a as f32;
            count[i] += 1;
        }
    }
    for (s, &c) in sum.iter_mut().zip(&count) {
        let c = c.max(1) as f32;
        s.iter_mut().for_each(|v| *v /= c);
    }
    sum
}

fn blur_rows(src: &[[f32; 4]], dst: &mut [[f32; 4]], w: usize, h: usize, r: usize) {
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        box_line(|i| row[i], |i, v| dst[y * w + i] = v, w, r);
    }
}

fn blur_columns(src: &[[f32; 4]], dst: &mut [[f32; 4]], w: usize, h: usize, r: usize) {
    for x in 0..w {
        box_line(|i| src[i * w + x], |i, v| dst[i * w + x] = v, h, r);
    }
}

fn box_line(
    get: impl Fn(usize) -> [f32; 4],
    mut set: impl FnMut(usize, [f32; 4]),
    len: usize,
    r: usize,
) {
    let at = |i: isize| get(i.clamp(0, len as isize - 1) as usize);
    let window = (2 * r + 1) as f32;
    let mut acc = [0f32; 4];
    for i in -(r as isize)..=(r as isize) {
        let p = at(i);
        (0..4).for_each(|c| acc[c] += p[c]);
    }
    for i in 0..len as isize {
        set(i as usize, acc.map(|v| v / window));
        let (add, sub) = (at(i + r as isize + 1), at(i - r as isize));
        (0..4).for_each(|c| acc[c] += add[c] - sub[c]);
    }
}
