//! RGB565 screen conversion, PNG export, and trace extraction for AI visual assistance.

use crate::protocol::{ProtocolError, SCREEN_HEIGHT, SCREEN_WIDTH};
use image::{imageops::FilterType, ImageBuffer, Rgba};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub fn rgb565_to_rgba(pixels: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &p in pixels {
        let r5 = ((p >> 11) & 0x1F) as u8;
        let g6 = ((p >> 5) & 0x3F) as u8;
        let b5 = (p & 0x1F) as u8;
        let r = (r5 << 3) | (r5 >> 2);
        let g = (g6 << 2) | (g6 >> 4);
        let b = (b5 << 3) | (b5 >> 2);
        out.extend_from_slice(&[r, g, b, 255]);
    }
    out
}

pub fn save_rgb565_png(
    pixels: &[u16],
    width: usize,
    height: usize,
    path: &Path,
    scale: u32,
) -> Result<(), ProtocolError> {
    if pixels.len() != width * height {
        return Err(ProtocolError::Protocol(
            "Screen pixel buffer length does not match dimensions.".into(),
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ProtocolError::Protocol(format!("Failed to create PNG directory: {e}")))?;
        }
    }
    let rgba = rgb565_to_rgba(pixels);
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(width as u32, height as u32, rgba).ok_or_else(|| {
            ProtocolError::Protocol("Failed to assemble RGBA image buffer.".into())
        })?;
    let scale = scale.clamp(1, 4);
    if scale == 1 {
        img.save(path)
            .map_err(|e| ProtocolError::Protocol(format!("Failed to save PNG: {e}")))?;
    } else {
        let resized = image::imageops::resize(
            &img,
            width as u32 * scale,
            height as u32 * scale,
            FilterType::Nearest,
        );
        resized
            .save(path)
            .map_err(|e| ProtocolError::Protocol(format!("Failed to save scaled PNG: {e}")))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelTraceSummary {
    pub detected: bool,
    pub occupied_columns: usize,
    pub total_columns: usize,
    pub min_y_px: Option<usize>,
    pub max_y_px: Option<usize>,
    pub vertical_span_pct: f64,
    pub flat_line_suspected: bool,
    pub near_rail_clipping: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenTraceSummary {
    pub ch_a: ChannelTraceSummary,
    pub ch_b: ChannelTraceSummary,
}

pub fn extract_screen_trace_summary(pixels: &[u16]) -> ScreenTraceSummary {
    if pixels.len() != SCREEN_WIDTH * SCREEN_HEIGHT {
        let empty = ChannelTraceSummary {
            detected: false,
            occupied_columns: 0,
            total_columns: 416,
            min_y_px: None,
            max_y_px: None,
            vertical_span_pct: 0.0,
            flat_line_suspected: false,
            near_rail_clipping: false,
        };
        return ScreenTraceSummary {
            ch_a: empty.clone(),
            ch_b: empty,
        };
    }

    let plot_w = 416usize;
    let plot_top = 24usize;
    let plot_bot = 296usize;
    let plot_h = (plot_bot - plot_top) as f64;

    let mut a_cols = 0usize;
    let mut b_cols = 0usize;
    let (mut a_min, mut a_max) = (usize::MAX, 0usize);
    let (mut b_min, mut b_max) = (usize::MAX, 0usize);

    for x in 0..plot_w {
        let mut hit_a = false;
        let mut hit_b = false;
        for y in plot_top..plot_bot {
            let p = pixels[y * SCREEN_WIDTH + x];
            let r = ((p >> 11) & 0x1F) << 3;
            let g = ((p >> 5) & 0x3F) << 2;
            let b = (p & 0x1F) << 3;
            // Yellow/Amber (CH A): high R & G, lower B
            if r >= 180 && g >= 140 && b <= 110 {
                hit_a = true;
                a_min = a_min.min(y);
                a_max = a_max.max(y);
            }
            // Cyan/Teal/Green (CH B): lower R, high G & moderate/high B
            else if r <= 120 && g >= 160 && b >= 110 {
                hit_b = true;
                b_min = b_min.min(y);
                b_max = b_max.max(y);
            }
        }
        if hit_a {
            a_cols += 1;
        }
        if hit_b {
            b_cols += 1;
        }
    }

    let make_summary = |cols: usize, min_y: usize, max_y: usize| -> ChannelTraceSummary {
        if cols == 0 || min_y == usize::MAX {
            return ChannelTraceSummary {
                detected: false,
                occupied_columns: 0,
                total_columns: plot_w,
                min_y_px: None,
                max_y_px: None,
                vertical_span_pct: 0.0,
                flat_line_suspected: false,
                near_rail_clipping: false,
            };
        }
        let span = ((max_y - min_y) as f64 / plot_h) * 100.0;
        ChannelTraceSummary {
            detected: true,
            occupied_columns: cols,
            total_columns: plot_w,
            min_y_px: Some(min_y),
            max_y_px: Some(max_y),
            vertical_span_pct: span,
            flat_line_suspected: cols > 40 && span < 2.5,
            near_rail_clipping: min_y <= plot_top + 4 || max_y >= plot_bot - 4,
        }
    };

    ScreenTraceSummary {
        ch_a: make_summary(a_cols, a_min, a_max),
        ch_b: make_summary(b_cols, b_min, b_max),
    }
}
