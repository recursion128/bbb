use std::{collections::VecDeque, sync::OnceLock};

use anyhow::{bail, Result};
use bbb_render_types::SpriteMipLevel;

use crate::{
    rgba_len, SpriteImage, SpriteMipmapStrategy, SpriteTextureMetadata, SpriteTransparency,
};

const ALPHA_CUTOFF: f32 = 0.5;
const STRICT_ALPHA_CUTOFF: f32 = 0.3;

impl SpriteImage {
    /// Generates vanilla-style mip levels for this image's first frame.
    ///
    /// For animated sprites with sheet frames present, mipmaps are generated across
    /// the full sprite sheet before extracting frame 0 (Vanilla `SpriteContents.java:86, 252`).
    pub fn mip_levels(&self, mip_level: u32) -> Result<Vec<SpriteMipLevel>> {
        generate_sprite_mip_levels(self, mip_level)
    }
}

pub fn generate_sprite_mip_levels(
    image: &SpriteImage,
    mip_level: u32,
) -> Result<Vec<SpriteMipLevel>> {
    if let Some((columns, sheet_mips)) = generate_sprite_sheet_mip_levels(image, mip_level)? {
        return extract_sheet_frame_mip_levels(
            &sheet_mips,
            columns,
            image.width,
            image.height,
            0,
        );
    }
    generate_sprite_rgba_mip_levels(
        &image.id,
        image.width,
        image.height,
        &image.rgba,
        image.texture_metadata,
        image.transparency,
        mip_level,
    )
}

/// Generates mip levels for an animated sprite's full sheet (Vanilla `SpriteContents.java:86` and
/// `MipmapGenerator.java:121`), returning `Ok(None)` for static sprites or sprites without stored
/// animation frames.
pub(crate) fn generate_sprite_sheet_mip_levels(
    image: &SpriteImage,
    mip_level: u32,
) -> Result<Option<(u32, Vec<SpriteMipLevel>)>> {
    let Some(sheet) = image.animation_sheet_rgba()? else {
        return Ok(None);
    };
    if image.width.checked_shr(mip_level).unwrap_or(0) == 0
        || image.height.checked_shr(mip_level).unwrap_or(0) == 0
    {
        bail!(
            "sprite {} mip level {} exceeds frame dimensions {}x{}",
            image.id,
            mip_level,
            image.width,
            image.height
        );
    }
    let mips = generate_sprite_rgba_mip_levels(
        &image.id,
        sheet.width,
        sheet.height,
        &sheet.rgba,
        image.texture_metadata,
        image.transparency,
        mip_level,
    )?;
    Ok(Some((sheet.columns, mips)))
}

/// Extracts one frame's mip chain from a full-sheet mip chain (Vanilla `SpriteContents.java:295-313`).
pub(crate) fn extract_sheet_frame_mip_levels(
    sheet_mips: &[SpriteMipLevel],
    columns: u32,
    frame_width: u32,
    frame_height: u32,
    frame_index: u32,
) -> Result<Vec<SpriteMipLevel>> {
    let columns = columns.max(1);
    let offset_x = (frame_index % columns)
        .checked_mul(frame_width)
        .ok_or_else(|| anyhow::anyhow!("animated sprite frame x offset overflow"))?;
    let offset_y = (frame_index / columns)
        .checked_mul(frame_height)
        .ok_or_else(|| anyhow::anyhow!("animated sprite frame y offset overflow"))?;
    let mut frames = Vec::with_capacity(sheet_mips.len());
    for (level, sheet) in sheet_mips.iter().enumerate() {
        let level = level as u32;
        let width = frame_width.checked_shr(level).unwrap_or(0);
        let height = frame_height.checked_shr(level).unwrap_or(0);
        if width == 0 || height == 0 {
            bail!(
                "sprite frame mip level {level} would have zero-sized dimensions from {frame_width}x{frame_height}"
            );
        }
        let src_x = offset_x.checked_shr(level).unwrap_or(0);
        let src_y = offset_y.checked_shr(level).unwrap_or(0);
        if src_x.saturating_add(width) > sheet.width
            || src_y.saturating_add(height) > sheet.height
        {
            bail!(
                "animated sprite frame {frame_index} rect {}x{} at {},{} exceeds sheet mip {}x{}",
                width,
                height,
                src_x,
                src_y,
                sheet.width,
                sheet.height
            );
        }
        let mut rgba = Vec::with_capacity(rgba_len(width, height)?);
        let sheet_row_bytes = (sheet.width as usize) * 4;
        let frame_row_bytes = (width as usize) * 4;
        let src_x_bytes = (src_x as usize) * 4;
        for row in 0..height as usize {
            let start = ((src_y as usize) + row) * sheet_row_bytes + src_x_bytes;
            rgba.extend_from_slice(&sheet.rgba[start..start + frame_row_bytes]);
        }
        frames.push(SpriteMipLevel {
            width,
            height,
            rgba,
        });
    }
    Ok(frames)
}

pub(crate) fn generate_sprite_rgba_mip_levels(
    id: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
    metadata: SpriteTextureMetadata,
    transparency: SpriteTransparency,
    mip_level: u32,
) -> Result<Vec<SpriteMipLevel>> {
    validate_mip_level_request(width, height, rgba, mip_level)?;

    let strategy = resolve_mipmap_strategy(metadata.mipmap_strategy, transparency);
    let mut base = rgba.to_vec();
    if !resource_path(id).starts_with("item/") {
        match strategy {
            SpriteMipmapStrategy::Cutout | SpriteMipmapStrategy::StrictCutout => {
                solidify(&mut base, width, height)?;
            }
            SpriteMipmapStrategy::DarkCutout => {
                fill_empty_areas_with_dark_color(&mut base, width, height)?;
            }
            SpriteMipmapStrategy::Auto | SpriteMipmapStrategy::Mean => {}
        }
    }

    let mut levels = Vec::with_capacity(mip_level as usize + 1);
    levels.push(SpriteMipLevel {
        width,
        height,
        rgba: base,
    });

    let is_cutout_mip = is_cutout_mipmap_strategy(strategy);
    let cutout_ref = if strategy == SpriteMipmapStrategy::StrictCutout {
        STRICT_ALPHA_CUTOFF
    } else {
        ALPHA_CUTOFF
    };
    let original_coverage = if is_cutout_mip {
        alpha_test_coverage(&levels[0], cutout_ref, 1.0)?
    } else {
        0.0
    };

    let srgb_to_linear = srgb_to_linear_lookup();
    let linear_to_srgb = linear_to_srgb_lookup();
    for level in 1..=mip_level {
        let previous = &levels[(level - 1) as usize];
        let width = previous.width >> 1;
        let height = previous.height >> 1;
        if width == 0 || height == 0 {
            bail!(
                "sprite {} mip level {} would have zero-sized dimensions from {}x{}",
                id,
                level,
                previous.width,
                previous.height
            );
        }

        let prev_width = previous.width as usize;
        let prev_row_bytes = prev_width * 4;
        let dst_width = width as usize;
        let dst_row_bytes = dst_width * 4;
        let mut rgba = vec![0; rgba_len(width, height)?];
        let prev_rgba = &previous.rgba;
        for y in 0..height as usize {
            let src_row0 = &prev_rgba[(y * 2) * prev_row_bytes..(y * 2 + 1) * prev_row_bytes];
            let src_row1 = &prev_rgba[(y * 2 + 1) * prev_row_bytes..(y * 2 + 2) * prev_row_bytes];
            let dst_row = &mut rgba[y * dst_row_bytes..(y + 1) * dst_row_bytes];
            if strategy == SpriteMipmapStrategy::DarkCutout {
                for x in 0..dst_width {
                    let sx = x * 8;
                    let color1 = [
                        src_row0[sx],
                        src_row0[sx + 1],
                        src_row0[sx + 2],
                        src_row0[sx + 3],
                    ];
                    let color2 = [
                        src_row0[sx + 4],
                        src_row0[sx + 5],
                        src_row0[sx + 6],
                        src_row0[sx + 7],
                    ];
                    let color3 = [
                        src_row1[sx],
                        src_row1[sx + 1],
                        src_row1[sx + 2],
                        src_row1[sx + 3],
                    ];
                    let color4 = [
                        src_row1[sx + 4],
                        src_row1[sx + 5],
                        src_row1[sx + 6],
                        src_row1[sx + 7],
                    ];
                    let color = darkened_alpha_blend_with_lut(
                        color1,
                        color2,
                        color3,
                        color4,
                        srgb_to_linear,
                        linear_to_srgb,
                    );
                    let dx = x * 4;
                    dst_row[dx..dx + 4].copy_from_slice(&color);
                }
            } else {
                for x in 0..dst_width {
                    let sx = x * 8;
                    let color1 = [
                        src_row0[sx],
                        src_row0[sx + 1],
                        src_row0[sx + 2],
                        src_row0[sx + 3],
                    ];
                    let color2 = [
                        src_row0[sx + 4],
                        src_row0[sx + 5],
                        src_row0[sx + 6],
                        src_row0[sx + 7],
                    ];
                    let color3 = [
                        src_row1[sx],
                        src_row1[sx + 1],
                        src_row1[sx + 2],
                        src_row1[sx + 3],
                    ];
                    let color4 = [
                        src_row1[sx + 4],
                        src_row1[sx + 5],
                        src_row1[sx + 6],
                        src_row1[sx + 7],
                    ];
                    let color = mean_linear_with_lut(
                        color1,
                        color2,
                        color3,
                        color4,
                        srgb_to_linear,
                        linear_to_srgb,
                    );
                    let dx = x * 4;
                    dst_row[dx..dx + 4].copy_from_slice(&color);
                }
            }
        }

        let mut next = SpriteMipLevel {
            width,
            height,
            rgba,
        };
        if is_cutout_mip {
            scale_alpha_to_coverage(
                &mut next,
                original_coverage,
                cutout_ref,
                metadata.alpha_cutoff_bias,
            )?;
        }
        levels.push(next);
    }

    Ok(levels)
}

fn validate_mip_level_request(width: u32, height: u32, rgba: &[u8], mip_level: u32) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("sprite mipmap dimensions must be non-zero");
    }
    let expected = rgba_len(width, height)?;
    if rgba.len() != expected {
        bail!(
            "sprite mipmap base has {} RGBA bytes, expected {} for {}x{}",
            rgba.len(),
            expected,
            width,
            height
        );
    }
    if width.checked_shr(mip_level).unwrap_or(0) == 0
        || height.checked_shr(mip_level).unwrap_or(0) == 0
    {
        bail!(
            "sprite mip level {} exceeds base dimensions {}x{}",
            mip_level,
            width,
            height
        );
    }
    Ok(())
}

fn resolve_mipmap_strategy(
    strategy: SpriteMipmapStrategy,
    transparency: SpriteTransparency,
) -> SpriteMipmapStrategy {
    if strategy == SpriteMipmapStrategy::Auto {
        if transparency.has_transparent {
            SpriteMipmapStrategy::Cutout
        } else {
            SpriteMipmapStrategy::Mean
        }
    } else {
        strategy
    }
}

fn is_cutout_mipmap_strategy(strategy: SpriteMipmapStrategy) -> bool {
    matches!(
        strategy,
        SpriteMipmapStrategy::Cutout
            | SpriteMipmapStrategy::StrictCutout
            | SpriteMipmapStrategy::DarkCutout
    )
}

fn resource_path(id: &str) -> &str {
    id.split_once(':').map_or(id, |(_, path)| path)
}

fn solidify(rgba: &mut [u8], width: u32, height: u32) -> Result<()> {
    let expected = rgba_len(width, height)?;
    if rgba.len() < expected {
        bail!("sprite mipmap RGBA buffer shorter than {expected} bytes");
    }
    let pixel_count = pixel_count(width, height)?;
    let w = width as usize;
    let h = height as usize;
    let mut nearest_color = vec![[0, 0, 0, 0]; pixel_count];
    let mut distances = vec![u32::MAX; pixel_count];
    let mut queue = VecDeque::with_capacity(pixel_count);

    // Preserve Vanilla x-major seed order for deterministic BFS tie-breaking.
    for x in 0..w {
        for y in 0..h {
            let index = y * w + x;
            let offset = index * 4;
            if rgba[offset + 3] != 0 {
                distances[index] = 0;
                nearest_color[index] = [
                    rgba[offset],
                    rgba[offset + 1],
                    rgba[offset + 2],
                    rgba[offset + 3],
                ];
                queue.push_back((x as u32, y as u32));
            }
        }
    }

    while let Some((x, y)) = queue.pop_front() {
        let index = (y as usize) * w + (x as usize);
        let next_distance = distances[index].saturating_add(1);
        let color = nearest_color[index];
        for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
            let Some(neighbor_x) = x.checked_add_signed(dx) else {
                continue;
            };
            let Some(neighbor_y) = y.checked_add_signed(dy) else {
                continue;
            };
            if neighbor_x >= width || neighbor_y >= height {
                continue;
            }
            let neighbor_index = (neighbor_y as usize) * w + (neighbor_x as usize);
            if distances[neighbor_index] > next_distance {
                distances[neighbor_index] = next_distance;
                nearest_color[neighbor_index] = color;
                queue.push_back((neighbor_x, neighbor_y));
            }
        }
    }

    for (index, pixel) in rgba[..expected]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        if pixel[3] == 0 {
            let mut color = nearest_color[index];
            color[3] = 0;
            *pixel = color;
        }
    }
    Ok(())
}

fn fill_empty_areas_with_dark_color(rgba: &mut [u8], width: u32, height: u32) -> Result<()> {
    let expected = rgba_len(width, height)?;
    if rgba.len() < expected {
        bail!("sprite mipmap RGBA buffer shorter than {expected} bytes");
    }
    let w = width as usize;
    let h = height as usize;
    let mut darkest_color = [255, 255, 255, 255];
    let mut min_brightness = u32::MAX;

    for x in 0..w {
        for y in 0..h {
            let offset = (y * w + x) * 4;
            if rgba[offset + 3] != 0 {
                let brightness = u32::from(rgba[offset])
                    + u32::from(rgba[offset + 1])
                    + u32::from(rgba[offset + 2]);
                if brightness < min_brightness {
                    min_brightness = brightness;
                    darkest_color = [
                        rgba[offset],
                        rgba[offset + 1],
                        rgba[offset + 2],
                        rgba[offset + 3],
                    ];
                }
            }
        }
    }

    let darkened_color = [
        (3 * u16::from(darkest_color[0]) / 4) as u8,
        (3 * u16::from(darkest_color[1]) / 4) as u8,
        (3 * u16::from(darkest_color[2]) / 4) as u8,
        0,
    ];
    for pixel in rgba[..expected].as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            *pixel = darkened_color;
        }
    }
    Ok(())
}

fn alpha_test_coverage(image: &SpriteMipLevel, alpha_ref: f32, alpha_scale: f32) -> Result<f32> {
    if image.width <= 1 || image.height <= 1 {
        return Ok(f32::NAN);
    }
    let expected = rgba_len(image.width, image.height)?;
    if image.rgba.len() < expected {
        bail!("sprite mipmap RGBA buffer shorter than {expected} bytes");
    }
    let w = image.width as usize;
    let h = image.height as usize;
    let row_bytes = w * 4;
    let rgba = &image.rgba[..expected];

    let mut coverage = 0.0;
    for y in 0..h - 1 {
        let row0 = &rgba[y * row_bytes..(y + 1) * row_bytes];
        let row1 = &rgba[(y + 1) * row_bytes..(y + 2) * row_bytes];
        for x in 0..w - 1 {
            let o0 = x * 4;
            let alpha00 = scaled_alpha(row0[o0 + 3], alpha_scale);
            let alpha10 = scaled_alpha(row0[o0 + 7], alpha_scale);
            let alpha01 = scaled_alpha(row1[o0 + 3], alpha_scale);
            let alpha11 = scaled_alpha(row1[o0 + 7], alpha_scale);
            let mut texel_coverage = 0.0;

            for subsample_y in 0..4 {
                let fy = (subsample_y as f32 + 0.5) / 4.0;
                for subsample_x in 0..4 {
                    let fx = (subsample_x as f32 + 0.5) / 4.0;
                    let alpha = alpha00 * (1.0 - fx) * (1.0 - fy)
                        + alpha10 * fx * (1.0 - fy)
                        + alpha01 * (1.0 - fx) * fy
                        + alpha11 * fx * fy;
                    if alpha > alpha_ref {
                        texel_coverage += 1.0;
                    }
                }
            }

            coverage += texel_coverage / 16.0;
        }
    }

    Ok(coverage / ((image.width - 1) * (image.height - 1)) as f32)
}

fn scale_alpha_to_coverage(
    image: &mut SpriteMipLevel,
    desired_coverage: f32,
    alpha_ref: f32,
    alpha_cutoff_bias: f32,
) -> Result<()> {
    let mut min_alpha_scale = 0.0;
    let mut max_alpha_scale = 4.0;
    let mut alpha_scale = 1.0;
    let mut best_alpha_scale = 1.0;
    let mut best_error = f32::MAX;

    for _ in 0..5 {
        let current_coverage = alpha_test_coverage(image, alpha_ref, alpha_scale)?;
        let error = (current_coverage - desired_coverage).abs();
        if error < best_error {
            best_error = error;
            best_alpha_scale = alpha_scale;
        }

        if current_coverage < desired_coverage {
            min_alpha_scale = alpha_scale;
        } else {
            if current_coverage <= desired_coverage {
                break;
            }
            max_alpha_scale = alpha_scale;
        }

        alpha_scale = (min_alpha_scale + max_alpha_scale) * 0.5;
    }

    for pixel in image.rgba.as_chunks_mut::<4>().0 {
        let alpha = (f32::from(pixel[3]) / 255.0) * best_alpha_scale + alpha_cutoff_bias + 0.025;
        pixel[3] = as_8_bit_channel(alpha.clamp(0.0, 1.0));
    }

    Ok(())
}

fn scaled_alpha(alpha: u8, alpha_scale: f32) -> f32 {
    (f32::from(alpha) / 255.0 * alpha_scale).clamp(0.0, 1.0)
}

#[cfg(test)]
fn mean_linear(color1: [u8; 4], color2: [u8; 4], color3: [u8; 4], color4: [u8; 4]) -> [u8; 4] {
    mean_linear_with_lut(
        color1,
        color2,
        color3,
        color4,
        srgb_to_linear_lookup(),
        linear_to_srgb_lookup(),
    )
}

#[inline]
fn mean_linear_with_lut(
    color1: [u8; 4],
    color2: [u8; 4],
    color3: [u8; 4],
    color4: [u8; 4],
    srgb_to_linear: &[u16; 256],
    linear_to_srgb: &[u8; 1024],
) -> [u8; 4] {
    [
        linear_channel_mean_with_lut(
            color1[0],
            color2[0],
            color3[0],
            color4[0],
            srgb_to_linear,
            linear_to_srgb,
        ),
        linear_channel_mean_with_lut(
            color1[1],
            color2[1],
            color3[1],
            color4[1],
            srgb_to_linear,
            linear_to_srgb,
        ),
        linear_channel_mean_with_lut(
            color1[2],
            color2[2],
            color3[2],
            color4[2],
            srgb_to_linear,
            linear_to_srgb,
        ),
        ((u32::from(color1[3])
            + u32::from(color2[3])
            + u32::from(color3[3])
            + u32::from(color4[3]))
            / 4) as u8,
    ]
}

#[inline]
fn linear_channel_mean_with_lut(
    c1: u8,
    c2: u8,
    c3: u8,
    c4: u8,
    srgb_to_linear: &[u16; 256],
    linear_to_srgb: &[u8; 1024],
) -> u8 {
    let linear = (u32::from(srgb_to_linear[c1 as usize])
        + u32::from(srgb_to_linear[c2 as usize])
        + u32::from(srgb_to_linear[c3 as usize])
        + u32::from(srgb_to_linear[c4 as usize]))
        / 4;
    linear_to_srgb[linear as usize]
}

#[inline]
fn darkened_alpha_blend_with_lut(
    color1: [u8; 4],
    color2: [u8; 4],
    color3: [u8; 4],
    color4: [u8; 4],
    srgb_to_linear: &[u16; 256],
    linear_to_srgb: &[u8; 1024],
) -> [u8; 4] {
    let mut alpha_total = 0.0;
    let mut red_total = 0.0;
    let mut green_total = 0.0;
    let mut blue_total = 0.0;
    for color in [color1, color2, color3, color4] {
        if color[3] != 0 {
            alpha_total += f32::from(srgb_to_linear[color[3] as usize]) / 1023.0;
            red_total += f32::from(srgb_to_linear[color[0] as usize]) / 1023.0;
            green_total += f32::from(srgb_to_linear[color[1] as usize]) / 1023.0;
            blue_total += f32::from(srgb_to_linear[color[2] as usize]) / 1023.0;
        }
    }

    [
        linear_to_srgb_channel_with_lut(red_total / 4.0, linear_to_srgb),
        linear_to_srgb_channel_with_lut(green_total / 4.0, linear_to_srgb),
        linear_to_srgb_channel_with_lut(blue_total / 4.0, linear_to_srgb),
        linear_to_srgb_channel_with_lut(alpha_total / 4.0, linear_to_srgb),
    ]
}

#[inline]
fn linear_to_srgb_channel_with_lut(linear: f32, linear_to_srgb: &[u8; 1024]) -> u8 {
    let index = (linear * 1023.0).floor().clamp(0.0, 1023.0) as usize;
    linear_to_srgb[index]
}

fn srgb_to_linear_lookup() -> &'static [u16; 256] {
    static LOOKUP: OnceLock<[u16; 256]> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let mut lookup = [0; 256];
        for (i, slot) in lookup.iter_mut().enumerate() {
            let channel = i as f32 / 255.0;
            *slot = (compute_srgb_to_linear(channel) * 1023.0).round() as u16;
        }
        lookup
    })
}

fn linear_to_srgb_lookup() -> &'static [u8; 1024] {
    static LOOKUP: OnceLock<[u8; 1024]> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let mut lookup = [0; 1024];
        for (i, slot) in lookup.iter_mut().enumerate() {
            let channel = i as f32 / 1023.0;
            *slot = (compute_linear_to_srgb(channel) * 255.0).round() as u8;
        }
        lookup
    })
}

fn compute_srgb_to_linear(x: f32) -> f32 {
    if x >= 0.04045 {
        ((x + 0.055) / 1.055).powf(2.4)
    } else {
        x / 12.92
    }
}

fn compute_linear_to_srgb(x: f32) -> f32 {
    if x >= 0.003_130_8 {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    } else {
        12.92 * x
    }
}

fn as_8_bit_channel(value: f32) -> u8 {
    (value * 255.0).floor() as u8
}

fn pixel_count(width: u32, height: u32) -> Result<usize> {
    width
        .checked_mul(height)
        .and_then(|pixels| usize::try_from(pixels).ok())
        .ok_or_else(|| anyhow::anyhow!("sprite mipmap pixel count overflow"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rgba_offset, SpriteMipmapStrategy, SpriteTextureMetadata};

    #[test]
    fn sprite_mip_levels_use_vanilla_mean_linear_filtering() {
        let mut image = SpriteImage::new(
            "minecraft:block/mean",
            2,
            2,
            vec![
                0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            ],
        )
        .unwrap();
        image.texture_metadata.mipmap_strategy = SpriteMipmapStrategy::Mean;

        let levels = image.mip_levels(1).unwrap();

        assert_eq!(levels.len(), 2);
        assert_eq!((levels[1].width, levels[1].height), (1, 1));
        assert_eq!(levels[1].rgba, vec![225, 225, 225, 255]);
    }

    #[test]
    fn vanilla_mean_linear_uses_arithmetic_alpha_instead_of_linear_light_alpha() {
        assert_eq!(
            mean_linear([0, 0, 0, 0], [0, 0, 0, 64], [0, 0, 0, 128], [0, 0, 0, 255],),
            [0, 0, 0, 111]
        );
    }

    #[test]
    fn sprite_mip_levels_auto_cutout_solidifies_non_item_base() {
        let image = SpriteImage::new(
            "minecraft:block/cutout",
            2,
            2,
            vec![10, 20, 30, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .unwrap();

        let levels = image.mip_levels(0).unwrap();

        assert_eq!(
            levels[0].rgba,
            vec![10, 20, 30, 255, 10, 20, 30, 0, 10, 20, 30, 0, 10, 20, 30, 0]
        );
    }

    #[test]
    fn solidify_uses_vanilla_x_major_seed_and_neighbor_order_for_ties() {
        let mut rgba = vec![0; 3 * 3 * 4];
        rgba[rgba_offset(3, 0, 1).unwrap()..rgba_offset(3, 0, 1).unwrap() + 4]
            .copy_from_slice(&[255, 0, 0, 255]);
        rgba[rgba_offset(3, 2, 1).unwrap()..rgba_offset(3, 2, 1).unwrap() + 4]
            .copy_from_slice(&[0, 0, 255, 255]);

        solidify(&mut rgba, 3, 3).unwrap();

        let center = rgba_offset(3, 1, 1).unwrap();
        assert_eq!(&rgba[center..center + 4], &[255, 0, 0, 0]);
    }

    #[test]
    fn sprite_mip_levels_keep_item_cutout_base_unmodified() {
        let image = SpriteImage::new(
            "minecraft:item/cutout",
            2,
            2,
            vec![10, 20, 30, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .unwrap();

        let levels = image.mip_levels(0).unwrap();

        assert_eq!(levels[0].rgba, image.rgba);
    }

    #[test]
    fn sprite_mip_levels_dark_cutout_fills_empty_base_with_darkest_color() {
        let mut image = SpriteImage::new(
            "minecraft:block/dark_cutout",
            2,
            2,
            vec![100, 80, 60, 255, 30, 30, 30, 255, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .unwrap();
        image.texture_metadata = SpriteTextureMetadata {
            mipmap_strategy: SpriteMipmapStrategy::DarkCutout,
            ..SpriteTextureMetadata::default()
        };

        let levels = image.mip_levels(0).unwrap();

        assert_eq!(
            levels[0].rgba,
            vec![100, 80, 60, 255, 30, 30, 30, 255, 22, 22, 22, 0, 22, 22, 22, 0]
        );
    }

    #[test]
    fn dark_cutout_all_transparent_base_uses_vanilla_negative_one_seed_color() {
        let mut rgba = vec![0; 2 * 2 * 4];

        fill_empty_areas_with_dark_color(&mut rgba, 2, 2).unwrap();

        assert_eq!(rgba, [191, 191, 191, 0].repeat(4));
    }

    #[test]
    fn sprite_mip_levels_reject_zero_sized_requested_level() {
        let image =
            SpriteImage::new("minecraft:block/tiny", 1, 1, vec![255, 255, 255, 255]).unwrap();

        let err = image.mip_levels(1).unwrap_err();

        assert!(err.to_string().contains("exceeds base dimensions 1x1"));
    }
}
