//! Study (2026-12-02, TODO item 1, "the beam on a coarser grid"): how far is the picture of a tube drawn at half
//! the output resolution and upsampled bilinearly (2 x 2 footprints, linear filtering) from the picture drawn at the
//! full resolution, mask off, in the `low` tier? A tube drawn at half the output size is exactly a half-resolution
//! beam: the placement, the pixel pitch and the spot in pixels all halve. Printed, not asserted:
//! `cargo test --release -p phoxium --test beam_half_res -- --ignored --nocapture`.

mod common;

use phoxium::gpu::{FrameConstants, ImageF32, Settings, SourceFrame, TargetFormat};
use phoxium::params::{Params, OUTPUT_DITHER_OFF, QUALITY_TIER_LOW};
use phoxium::patterns::{generate, Pattern};
use phoxium::render_cmd::resolve_preset_in;
use phoxium::scaling::View;

fn hash(a: u32, b: u32) -> u32 {
    let mut v = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77) ^ 0x1234_5678;
    v ^= v >> 15;
    v = v.wrapping_mul(0x2C1B_3C6D);
    v ^= v >> 12;
    v = v.wrapping_mul(0x297A_2D39);
    v ^ (v >> 15)
}

/// A pixel-art-like frame (BGRA) at any size: bands, 16 px bricks, sprites.
fn game(w: u32, h: u32, tile: u32) -> Vec<u8> {
    const PAL: [[u8; 3]; 8] = [
        [0, 0, 0],
        [29, 43, 83],
        [126, 37, 83],
        [0, 135, 81],
        [171, 82, 54],
        [255, 241, 232],
        [255, 0, 77],
        [41, 173, 255],
    ];
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (tx, ty) = (x / tile, y / tile);
            let t = hash(tx, ty);
            let c = if y < h / 3 {
                PAL[[1, 7, 5][((y / (tile / 2).max(1)) % 3) as usize]]
            } else if t.is_multiple_of(5) {
                PAL[(hash(x / (tile / 4).max(1), y / (tile / 4).max(1)) % 8) as usize]
            } else {
                PAL[[4, 3, 2][(t >> 4) as usize % 3]]
            };
            out.extend_from_slice(&[c[2], c[1], c[0], 255]);
        }
    }
    out
}

fn bilinear(img: &ImageF32, fx: f32, fy: f32) -> [f32; 3] {
    let (x, y) = (
        fx.clamp(0.0, (img.width - 1) as f32),
        fy.clamp(0.0, (img.height - 1) as f32),
    );
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(img.width - 1), (y0 + 1).min(img.height - 1));
    let (ax, ay) = (x - x0 as f32, y - y0 as f32);
    let mut o = [0.0; 3];
    for (c, v) in o.iter_mut().enumerate() {
        let top = img.pixel(x0, y0)[c] * (1.0 - ax) + img.pixel(x1, y0)[c] * ax;
        let bot = img.pixel(x0, y1)[c] * (1.0 - ax) + img.pixel(x1, y1)[c] * ax;
        *v = top * (1.0 - ay) + bot * ay;
    }
    o
}

#[test]
#[ignore = "study: prints a table"]
fn half_resolution_beam_error() {
    let Some(mut gpu) = common::gpu_or_skip("half_resolution_beam_error") else {
        return;
    };
    // `PHOXIUM_HALF_FULL=WxH` (even sides) sets the full output size, 2560x1440 by default.
    let full_size = std::env::var("PHOXIUM_HALF_FULL")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((2560u32, 1440u32));
    let half_size = (full_size.0 / 2, full_size.1 / 2);
    let sources: [(&str, (u32, u32), Vec<u8>); 3] = [
        ("1080p game", (1920, 1080), game(1920, 1080, 16)),
        ("240p game", (320, 240), game(320, 240, 8)),
        (
            "1-px checker 1080p",
            (1920, 1080),
            generate(&Pattern::Checker(1), 1920, 1080, 0),
        ),
    ];
    let presets = ["defaults", "pvm-20m4u", "slot-tv-26in", "kv-trinitron-rgb", "gdm-f520"];
    println!("| source | preset | MAE % of white | max % | p99.9 % |");
    for (sname, native, bgra) in &sources {
        for preset in presets {
            let mut p = if preset == "defaults" {
                Params::default()
            } else {
                resolve_preset_in(preset, None).expect("preset").0.params()
            };
            p.mask_enabled = false;
            p.phosphor_persistence = false;
            p.output_dither = OUTPUT_DITHER_OFF;
            p.abl_enable = false;
            p.quality_tier = QUALITY_TIER_LOW;
            let mut render = |size: (u32, u32)| {
                gpu.render(
                    Some(SourceFrame {
                        width: native.0,
                        height: native.1,
                        bgra,
                    }),
                    View::full(native.0, native.1),
                    &Settings::default(),
                    &p,
                    size,
                    TargetFormat::Bgra8Unorm,
                )
                .expect("render")
                .output
            };
            let full = render(full_size);
            let half = render(half_size);
            let fc = FrameConstants::placed(*native, full_size, false, &p);
            let r = fc.tube_rect_px;
            let mut errs = Vec::new();
            for y in (r[1] as u32)..(r[3] as u32).min(full_size.1) {
                for x in (r[0] as u32)..(r[2] as u32).min(full_size.0) {
                    // The half-resolution pixel i covers full pixels 2i and 2i + 1: centre at full coordinate 2i + 1.
                    let up = bilinear(&half, (x as f32 + 0.5) / 2.0 - 0.5, (y as f32 + 0.5) / 2.0 - 0.5);
                    let f = full.pixel(x, y);
                    for c in 0..3 {
                        errs.push((up[c] - f[c]).abs() as f64);
                    }
                }
            }
            errs.sort_by(f64::total_cmp);
            let mae = errs.iter().sum::<f64>() / errs.len() as f64;
            println!(
                "| {sname} | {preset} | {:.3} | {:.2} | {:.2} |",
                mae * 100.0,
                errs[errs.len() - 1] * 100.0,
                errs[(errs.len() as f64 * 0.999) as usize] * 100.0
            );
        }
    }
    let counter = gpu.validation_counter();
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}
