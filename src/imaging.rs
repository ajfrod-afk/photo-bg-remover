use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage, metadata::Orientation};
use ndarray::Array4;
use rayon::prelude::*;

/// Image file extensions supported for decoding.
pub const SUPPORTED_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff"];

/// Supported transparent export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Png,
    WebP,
}

impl OutputFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::WebP => "webp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG (Lossless RGBA)",
            Self::WebP => "WebP (Transparent)",
        }
    }

    pub fn image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::WebP => ImageFormat::WebP,
        }
    }
}

/// Returns true when the path has a supported image extension (case-insensitive).
pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Loads an image, applies EXIF orientation tags, and returns straight RGBA8 pixels.
/// Decoding into `DynamicImage` discards source metadata chunks so exports are privacy-clean.
pub fn load_rgba_oriented(path: &Path) -> Result<RgbaImage> {
    let reader = ImageReader::open(path)
        .with_context(|| format!("Failed to open '{}'", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("Failed to detect image format for '{}'", path.display()))?;

    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("Unsupported or unreadable image '{}'", path.display()))?;

    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("Failed to decode image '{}'", path.display()))?;
    img.apply_orientation(orientation);
    Ok(img.into_rgba8())
}

/// Resizes `rgba` to `(target_w, target_h)` RGB and normalizes with ImageNet statistics (`NCHW` `[1, 3, H, W]`).
pub fn preprocess_birefnet(rgba: &RgbaImage, target_w: u32, target_h: u32) -> Result<Array4<f32>> {
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];

    let (src_w, src_h) = rgba.dimensions();
    if src_w == 0 || src_h == 0 || target_w == 0 || target_h == 0 {
        bail!("Image dimensions must be non-zero");
    }

    let mut rgb_bytes = Vec::with_capacity((src_w as usize) * (src_h as usize) * 3);
    for px in rgba.pixels() {
        rgb_bytes.extend_from_slice(&px.0[..3]);
    }

    let src_img = Image::from_vec_u8(src_w, src_h, rgb_bytes, PixelType::U8x3)
        .context("Failed to wrap RGB buffer for resizing")?;
    let mut dst_img = Image::new(target_w, target_h, PixelType::U8x3);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
        .use_alpha(false);
    Resizer::new()
        .resize(&src_img, &mut dst_img, Some(&options))
        .context("Failed to resize input image for BiRefNet")?;

    let resized = dst_img.buffer();
    let plane_len = (target_w as usize) * (target_h as usize);
    let mut planar = vec![0.0_f32; 3 * plane_len];
    let (r_plane, rest) = planar.split_at_mut(plane_len);
    let (g_plane, b_plane) = rest.split_at_mut(plane_len);

    r_plane
        .par_iter_mut()
        .zip(g_plane.par_iter_mut())
        .zip(b_plane.par_iter_mut())
        .zip(resized.par_chunks_exact(3))
        .for_each(|(((r_out, g_out), b_out), rgb)| {
            *r_out = ((rgb[0] as f32 / 255.0) - MEAN[0]) / STD[0];
            *g_out = ((rgb[1] as f32 / 255.0) - MEAN[1]) / STD[1];
            *b_out = ((rgb[2] as f32 / 255.0) - MEAN[2]) / STD[2];
        });

    Array4::from_shape_vec((1, 3, target_h as usize, target_w as usize), planar)
        .context("Failed to construct NCHW input tensor")
}

/// Applies sigmoid activation to raw BiRefNet logits and bilinearly upscales the alpha matte to `(orig_w, orig_h)`.
pub fn logits_to_matte(
    logits: &[f32],
    model_w: u32,
    model_h: u32,
    orig_w: u32,
    orig_h: u32,
) -> Result<Vec<f32>> {
    let expected = (model_w as usize) * (model_h as usize);
    if logits.len() < expected || model_w == 0 || model_h == 0 || orig_w == 0 || orig_h == 0 {
        bail!(
            "Invalid matte dimensions: logits={}, model={}x{}, orig={}x{}",
            logits.len(),
            model_w,
            model_h,
            orig_w,
            orig_h
        );
    }

    let probs: Vec<f32> = logits[..expected]
        .par_iter()
        .map(|&v| (1.0 / (1.0 + (-v).exp())).clamp(0.0, 1.0))
        .collect();

    if model_w == orig_w && model_h == orig_h {
        return Ok(probs);
    }

    Ok(resize_f32_bilinear(
        &probs,
        model_w as usize,
        model_h as usize,
        orig_w as usize,
        orig_h as usize,
    ))
}

fn resize_f32_bilinear(src: &[f32], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<f32> {
    let mut dst = vec![0.0_f32; dst_w * dst_h];
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;

    dst.par_chunks_mut(dst_w)
        .enumerate()
        .for_each(|(dy, row)| {
            let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (src_h - 1) as f32);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(src_h - 1);
            let fy = sy - y0 as f32;
            let row0 = &src[y0 * src_w..(y0 + 1) * src_w];
            let row1 = &src[y1 * src_w..(y1 + 1) * src_w];

            for (dx, out) in row.iter_mut().enumerate() {
                let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (src_w - 1) as f32);
                let x0 = sx.floor() as usize;
                let x1 = (x0 + 1).min(src_w - 1);
                let fx = sx - x0 as f32;

                let top = row0[x0] * (1.0 - fx) + row0[x1] * fx;
                let bot = row1[x0] * (1.0 - fx) + row1[x1] * fx;
                *out = (top * (1.0 - fy) + bot * fy).clamp(0.0, 1.0);
            }
        });

    dst
}

/// Applies the alpha matte to `src`, optionally performing multi-level foreground color decontamination
/// to remove background color bleed along semi-transparent edges (hair, fur, glass).
pub fn apply_cutout(src: &RgbaImage, alpha_matte: &[f32], decontaminate: bool) -> RgbaImage {
    let (w, h) = src.dimensions();
    let pixel_count = (w as usize) * (h as usize);
    debug_assert_eq!(alpha_matte.len(), pixel_count);

    let fg_est = if decontaminate {
        Some(estimate_foreground_multilevel(src, alpha_matte))
    } else {
        None
    };

    let src_raw = src.as_raw();
    let mut out_raw = vec![0_u8; pixel_count * 4];

    out_raw
        .par_chunks_exact_mut(4)
        .enumerate()
        .for_each(|(idx, dst)| {
            let a = alpha_matte[idx].clamp(0.0, 1.0);
            let a_u8 = (a * 255.0).round() as u8;
            if a_u8 == 0 {
                dst.copy_from_slice(&[0, 0, 0, 0]);
                return;
            }

            let s = &src_raw[idx * 4..idx * 4 + 4];
            if let Some(ref fg) = fg_est
                && a < 0.96
            {
                let f = &fg[idx * 3..idx * 3 + 3];
                // Smoothly transition from nearby pure foreground color on thin fringes to exact source RGB as opacity approaches 1.
                let t = ((a - 0.15) / (0.96 - 0.15)).clamp(0.0, 1.0);
                let blend = t * t;
                let r = (f[0] * (1.0 - blend) + (s[0] as f32 / 255.0) * blend).clamp(0.0, 1.0);
                let g = (f[1] * (1.0 - blend) + (s[1] as f32 / 255.0) * blend).clamp(0.0, 1.0);
                let b = (f[2] * (1.0 - blend) + (s[2] as f32 / 255.0) * blend).clamp(0.0, 1.0);
                dst[0] = (r * 255.0).round() as u8;
                dst[1] = (g * 255.0).round() as u8;
                dst[2] = (b * 255.0).round() as u8;
                dst[3] = a_u8;
            } else {
                dst[0] = s[0];
                dst[1] = s[1];
                dst[2] = s[2];
                dst[3] = a_u8;
            }
        });

    RgbaImage::from_raw(w, h, out_raw).expect("Output buffer size matches dimensions")
}

/// Propagates confident foreground RGB values outward across uncertain edge pixels via an image pyramid.
fn estimate_foreground_multilevel(src: &RgbaImage, alpha: &[f32]) -> Vec<f32> {
    let (w, h) = src.dimensions();
    let w = w as usize;
    let h = h as usize;

    let max_alpha = alpha.iter().copied().fold(0.0_f32, f32::max);
    let fg_threshold = if max_alpha >= 0.94 {
        0.94
    } else {
        (max_alpha * 0.85).max(0.25)
    };

    let src_raw = src.as_raw();
    let mut level0 = vec![[0.0_f32; 4]; w * h];
    level0
        .par_iter_mut()
        .enumerate()
        .for_each(|(i, px)| {
            if alpha[i] >= fg_threshold {
                let s = &src_raw[i * 4..i * 4 + 4];
                *px = [s[0] as f32 / 255.0, s[1] as f32 / 255.0, s[2] as f32 / 255.0, 1.0];
            }
        });

    let mut pyramid: Vec<(usize, usize, Vec<[f32; 4]>)> = Vec::new();
    pyramid.push((w, h, level0));

    // Downsample pyramid until smallest edge <= 4 px
    loop {
        let (cw, ch, ref cur) = *pyramid.last().expect("pyramid non-empty");
        if cw <= 4 && ch <= 4 {
            break;
        }
        let nw = cw.div_ceil(2);
        let nh = ch.div_ceil(2);
        let mut next = vec![[0.0_f32; 4]; nw * nh];

        next.par_chunks_mut(nw)
            .enumerate()
            .for_each(|(ny, row)| {
                let sy0 = ny * 2;
                let sy1 = (sy0 + 1).min(ch - 1);
                for (nx, out) in row.iter_mut().enumerate() {
                    let sx0 = nx * 2;
                    let sx1 = (sx0 + 1).min(cw - 1);

                    let samples = [
                        cur[sy0 * cw + sx0],
                        cur[sy0 * cw + sx1],
                        cur[sy1 * cw + sx0],
                        cur[sy1 * cw + sx1],
                    ];
                    let mut sum = [0.0_f32; 4];
                    for p in samples {
                        sum[0] += p[0] * p[3];
                        sum[1] += p[1] * p[3];
                        sum[2] += p[2] * p[3];
                        sum[3] += p[3];
                    }
                    if sum[3] > 1e-6 {
                        *out = [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3], 1.0];
                    }
                }
            });

        pyramid.push((nw, nh, next));
    }

    // Upsample coarse -> fine, filling unknown pixels with propagated confident foreground colors.
    for lvl in (0..pyramid.len() - 1).rev() {
        let (cw, ch, coarse) = (
            pyramid[lvl + 1].0,
            pyramid[lvl + 1].1,
            std::mem::take(&mut pyramid[lvl + 1].2),
        );
        let (fw, fh, ref mut fine) = pyramid[lvl];

        fine.par_chunks_mut(fw)
            .enumerate()
            .for_each(|(y, row)| {
                let cy = (y as f32 + 0.5) * (ch as f32 / fh as f32) - 0.5;
                let cy = cy.clamp(0.0, (ch - 1) as f32);
                let y0 = cy.floor() as usize;
                let y1 = (y0 + 1).min(ch - 1);
                let fy = cy - y0 as f32;

                for (x, px) in row.iter_mut().enumerate() {
                    if px[3] >= 0.999 {
                        continue;
                    }
                    let cx = (x as f32 + 0.5) * (cw as f32 / fw as f32) - 0.5;
                    let cx = cx.clamp(0.0, (cw - 1) as f32);
                    let x0 = cx.floor() as usize;
                    let x1 = (x0 + 1).min(cw - 1);
                    let fx = cx - x0 as f32;

                    let c00 = coarse[y0 * cw + x0];
                    let c10 = coarse[y0 * cw + x1];
                    let c01 = coarse[y1 * cw + x0];
                    let c11 = coarse[y1 * cw + x1];

                    let w00 = (1.0 - fx) * (1.0 - fy) * c00[3];
                    let w10 = fx * (1.0 - fy) * c10[3];
                    let w01 = (1.0 - fx) * fy * c01[3];
                    let w11 = fx * fy * c11[3];
                    let wsum = w00 + w10 + w01 + w11;

                    if wsum > 1e-6 {
                        let r = (c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11) / wsum;
                        let g = (c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11) / wsum;
                        let b = (c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11) / wsum;
                        let mix = 1.0 - px[3];
                        px[0] = px[0] * px[3] + r * mix;
                        px[1] = px[1] * px[3] + g * mix;
                        px[2] = px[2] * px[3] + b * mix;
                        px[3] = 1.0;
                    }
                }
            });
    }

    let (_, _, level0) = pyramid.swap_remove(0);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in level0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    rgb
}

/// Saves a cutout `RgbaImage` in the chosen format without preserving EXIF/GPS metadata.
pub fn save_cutout(img: &RgbaImage, path: &Path, format: OutputFormat) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create output folder '{}'", parent.display()))?;
    }
    img.save_with_format(path, format.image_format())
        .with_context(|| format!("Failed to write cutout to '{}'", path.display()))
}

/// Generates a non-colliding output path (`<stem>_nobg.<ext>`, `<stem>_nobg_1.<ext>`, ...).
pub fn unique_output_path(dir: &Path, stem: &str, format: OutputFormat) -> PathBuf {
    let ext = format.extension();
    let first = dir.join(format!("{stem}_nobg.{ext}"));
    if !first.exists() {
        return first;
    }
    for idx in 1..100_000_u32 {
        let candidate = dir.join(format!("{stem}_nobg_{idx}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}_nobg_overflow.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn unique_output_path_avoids_collisions() {
        let dir = std::env::temp_dir().join("bg_remover_unique_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p0 = unique_output_path(&dir, "portrait", OutputFormat::Png);
        assert_eq!(p0.file_name().unwrap(), "portrait_nobg.png");
        std::fs::write(&p0, b"x").unwrap();

        let p1 = unique_output_path(&dir, "portrait", OutputFormat::Png);
        assert_eq!(p1.file_name().unwrap(), "portrait_nobg_1.png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decontamination_removes_green_fringe() {
        // Left half: solid red foreground (alpha=1.0). Right edge pixel: 40% red + 60% bright green (alpha=0.4).
        let mut img = RgbaImage::new(8, 8);
        let mut matte = vec![0.0_f32; 64];
        for y in 0..8 {
            for x in 0..8 {
                let idx = (y * 8 + x) as usize;
                if x < 4 {
                    img.put_pixel(x, y, Rgba([220, 20, 20, 255]));
                    matte[idx] = 1.0;
                } else if x == 4 {
                    img.put_pixel(x, y, Rgba([88, 160, 8, 255]));
                    matte[idx] = 0.4;
                } else {
                    img.put_pixel(x, y, Rgba([0, 255, 0, 255]));
                    matte[idx] = 0.0;
                }
            }
        }

        let cut = apply_cutout(&img, &matte, true);
        let edge_px = cut.get_pixel(4, 4);
        assert!(edge_px[0] > 180, "expected recovered red channel, got {}", edge_px[0]);
        assert!(edge_px[1] < 60, "expected suppressed green halo, got {}", edge_px[1]);
        assert_eq!(cut.get_pixel(6, 4)[3], 0);
        assert_eq!(cut.get_pixel(1, 4), &Rgba([220, 20, 20, 255]));
    }

    #[test]
    fn preprocess_and_logits_roundtrip_dimensions() {
        let img = RgbaImage::from_pixel(120, 80, Rgba([100, 150, 200, 255]));
        let tensor = preprocess_birefnet(&img, 32, 32).unwrap();
        assert_eq!(tensor.shape(), &[1, 3, 32, 32]);

        let logits = vec![4.0_f32; 32 * 32];
        let matte = logits_to_matte(&logits, 32, 32, 120, 80).unwrap();
        assert_eq!(matte.len(), 120 * 80);
        assert!(matte[0] > 0.98);
    }
}
