//! GPU tests of the handheld LCD panel (slot `lcd`, `shaders/lcd.comp`; oracle `crt_model::lcd`), headless, validation on and
//! zero validation messages, one shared context. Each case injects a tube-domain image after `screen` (the nearest
//! resample of the source: blocks of one colour per source pixel), runs only `lcd`, reads back its image and compares it
//! with the f64 oracle: the cell's opening and black matrix (area-averaged over the host pixel), the colour stripes, the
//! black level, and the lag of the liquid crystal over several frames.
//!
//! Budget: the slot stores FP16 (at most 4.9e-4 from 1 to 2) on top of the f32 shader arithmetic and the periodic
//! integral; max abs 2e-3 per channel (the history adds the FP16 rounding of the previous frame).

mod common;

use crt_model::lcd::{light, response, Cell};
use phoxium::gpu::{FrameConstants, Headless, ImageF32, Settings, StageInput, StageRun, TargetFormat};
use phoxium::params::{Params, LCD_MODEL_CUSTOM, LCD_SUBPIXEL_OFF, LCD_SUBPIXEL_RGB};

/// The cells and the tube image: 16 x 12 source pixels, a block of 10 x 10 host pixels each.
const NATIVE: (u32, u32) = (16, 12);
const TUBE: (u32, u32) = (160, 120);
const MAX_ERR: f64 = 2e-3;
/// Relative part of the budget: the stripes raise the light of a lit stripe by up to 1 / (side / 3) and FP16 keeps 11 bits.
const REL_ERR: f64 = 1e-3;

/// The colour of source pixel (x, y): a few palette entries in a pattern with hard edges.
fn cell_colour(x: u32, y: u32) -> [f64; 3] {
    const PALETTE: [[f64; 3]; 6] = [
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        [0.85, 0.15, 0.1],
        [0.1, 0.7, 0.2],
        [0.15, 0.25, 0.9],
        [0.5, 0.5, 0.5],
    ];
    PALETTE[((x * 7 + y * 3 + (x / 3) * (y / 2)) % 6) as usize]
}

/// The tube image the `screen` slot's bypass would leave: each host pixel holds the colour of the source pixel under its
/// centre.
fn tube_image(light_scale: f64) -> ImageF32 {
    let mut rgba = Vec::new();
    for y in 0..TUBE.1 {
        for x in 0..TUBE.0 {
            let c = cell_colour(x * NATIVE.0 / TUBE.0, y * NATIVE.1 / TUBE.1);
            rgba.extend_from_slice(&[
                (c[0] * light_scale) as f32,
                (c[1] * light_scale) as f32,
                (c[2] * light_scale) as f32,
                1.0,
            ]);
        }
    }
    ImageF32 {
        width: TUBE.0,
        height: TUBE.1,
        rgba,
    }
}

fn panel(subpixel: u32) -> Params {
    Params {
        lcd_enable: true,
        lcd_model: LCD_MODEL_CUSTOM,
        lcd_aperture: 0.7,
        lcd_edge_softness: 0.05,
        lcd_subpixel: subpixel,
        lcd_contrast: 8.0,
        lcd_white: 0.8,
        lcd_response_rise_ms: 0.0,
        lcd_response_fall_ms: 0.0,
        ..Params::default()
    }
}

fn cell_of(p: &Params) -> Cell {
    Cell {
        aperture: f64::from(p.lcd_aperture),
        softness: f64::from(p.lcd_edge_softness),
        stripes: p.lcd_subpixel == LCD_SUBPIXEL_RGB,
        stripe_softness: f64::from(p.lcd_stripe_softness),
    }
}

/// Runs only `lcd` on `img` (injected after `screen`) for a frame of `dt_ms`.
fn run(gpu: &mut Headless, img: &ImageF32, p: &Params, dt_ms: f32) -> ImageF32 {
    let mut fc = FrameConstants::new(NATIVE, TUBE, false);
    fc.frame_time_ms = dt_ms;
    let settings = Settings::identity();
    gpu.render_stages(&StageRun {
        input: StageInput::Image {
            after: "screen",
            image: img,
        },
        frame: fc,
        settings: &settings,
        params: p,
        format: TargetFormat::Rgba32F,
    })
    .expect("render_stages")
    .stage("lcd")
    .expect("lcd image")
    .clone()
}

/// The oracle's light of host pixel (x, y) channel `ch` for a steady picture.
fn oracle_pixel(p: &Params, x: u32, y: u32, ch: usize, colour: [f64; 3]) -> f64 {
    let (cx, cy) = (
        f64::from(NATIVE.0) / f64::from(TUBE.0),
        f64::from(NATIVE.1) / f64::from(TUBE.1),
    );
    light(
        &cell_of(p),
        ch,
        colour[ch],
        (f64::from(x) + 0.5) * cx,
        (f64::from(y) + 0.5) * cy,
        cx,
        cy,
        f64::from(p.lcd_contrast),
        f64::from(p.lcd_white),
    )
}

fn assert_matches_oracle(out: &ImageF32, p: &Params, what: &str) {
    assert_eq!((out.width, out.height), TUBE, "{what}");
    let (mut max, mut sum, mut n) = (0.0_f64, 0.0, 0);
    for y in 0..TUBE.1 {
        for x in 0..TUBE.0 {
            let c = cell_colour(x * NATIVE.0 / TUBE.0, y * NATIVE.1 / TUBE.1);
            let got = out.pixel(x, y);
            for (ch, got_ch) in got.iter().take(3).enumerate() {
                let want = oracle_pixel(p, x, y, ch, c);
                let e = (f64::from(*got_ch) - want).abs();
                max = max.max(e);
                sum += e;
                n += 1;
            }
        }
    }
    eprintln!("{what}: max {max:.2e}, mean {:.2e}", sum / n as f64);
    assert!(max <= MAX_ERR + REL_ERR * 5.0, "{what}: max {max}");
}

#[test]
fn the_panel_matches_the_oracle() {
    let Some(mut gpu) = common::gpu_or_skip("the_panel_matches_the_oracle") else {
        return;
    };
    gpu.enable_only(&["lcd"]).expect("only lcd");
    let img = tube_image(1.0);
    // No stripes, then stripes; two apertures and a soft and a sharp edge.
    for (subpixel, aperture, softness, stripe_softness, what) in [
        (LCD_SUBPIXEL_OFF, 0.7, 0.05, 0.0, "grid, 0.7"),
        (LCD_SUBPIXEL_OFF, 1.0, 0.0, 0.0, "no grid, sharp"),
        (LCD_SUBPIXEL_RGB, 0.7, 0.05, 0.0, "stripes, 0.7"),
        (LCD_SUBPIXEL_RGB, 0.5, 0.2, 0.0, "stripes, 0.5, soft"),
        (LCD_SUBPIXEL_RGB, 0.72, 0.06, 0.12, "stripes, soft stripes"),
        (
            LCD_SUBPIXEL_OFF,
            0.7,
            0.05,
            0.3,
            "no stripes: the stripe softness is not read",
        ),
    ] {
        let p = Params {
            lcd_aperture: aperture,
            lcd_edge_softness: softness,
            lcd_stripe_softness: stripe_softness,
            ..panel(subpixel)
        };
        let out = run(&mut gpu, &img, &p, 16.7);
        assert_matches_oracle(&out, &p, what);
    }
    // The panel is dark in the matrix between the cells and lit in the openings.
    let p = panel(LCD_SUBPIXEL_OFF);
    let out = run(&mut gpu, &tube_image(1.0), &p, 16.7);
    let white = (0..NATIVE.0)
        .flat_map(|x| (0..NATIVE.1).map(move |y| (x, y)))
        .find(|&(x, y)| cell_colour(x, y) == [1.0, 1.0, 1.0])
        .expect("a white cell");
    let (px, py) = (white.0 * 10, white.1 * 10);
    assert!(
        out.pixel(px + 5, py + 5)[0] > 1.0,
        "the opening of a white cell is lit (and raised by the aperture)"
    );
    assert!(
        out.pixel(px, py + 5)[0] < 0.5 * out.pixel(px + 5, py + 5)[0],
        "the matrix at the cell's edge is dimmer than the opening"
    );
    let counter = gpu.validation_counter();
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}

/// The lag over frames: a white frame after black rises by the rise time, a black one after white falls by the fall time,
/// each frame from what the last one left, within the FP16 storage's rounding.
#[test]
fn the_liquid_crystal_lags_the_light() {
    let Some(mut gpu) = common::gpu_or_skip("the_liquid_crystal_lags_the_light") else {
        return;
    };
    gpu.enable_only(&["lcd"]).expect("only lcd");
    let p = Params {
        lcd_response_rise_ms: 100.0,
        lcd_response_fall_ms: 40.0,
        ..panel(LCD_SUBPIXEL_OFF)
    };
    let dt = 16.7;
    // A pixel in the middle of the opening of cell (0, 0): its colour is a palette entry; the picture is all black, then all white.
    let black = tube_image(0.0);
    let white = ImageF32 {
        rgba: black.rgba.chunks(4).flat_map(|_| [1.0, 1.0, 1.0, 1.0]).collect(),
        ..black.clone()
    };
    let (x, y) = (5, 5);
    let at = |img: &ImageF32| f64::from(img.pixel(x, y)[0]);
    let target = |colour: f64| oracle_pixel(&p, x, y, 0, [colour; 3]);
    // The first frame primes: the output is the target itself.
    let first = run(&mut gpu, &black, &p, dt);
    assert!(
        (at(&first) - target(0.0)).abs() < 1e-3,
        "primed on black: {}",
        at(&first)
    );
    // Black to white: the rise.
    let mut prev = at(&first);
    for frame in 1..=5 {
        let out = run(&mut gpu, &white, &p, dt);
        let want = response(prev, target(1.0), f64::from(dt), 100.0, 40.0);
        assert!(
            (at(&out) - want).abs() < MAX_ERR,
            "rise, frame {frame}: {} against {want}",
            at(&out)
        );
        prev = at(&out);
    }
    assert!(
        prev < target(1.0) * 0.8,
        "after 5 frames the 100 ms rise is not done: {prev}"
    );
    // White to black: the fall, faster.
    let rise_after_5 = prev;
    for frame in 1..=5 {
        let out = run(&mut gpu, &black, &p, dt);
        let want = response(prev, target(0.0), f64::from(dt), 100.0, 40.0);
        assert!(
            (at(&out) - want).abs() < MAX_ERR,
            "fall, frame {frame}: {} against {want}",
            at(&out)
        );
        prev = at(&out);
    }
    assert!(
        (rise_after_5 - target(0.0)) / (target(1.0) - target(0.0)) < 0.6
            && (prev - target(0.0)) / (rise_after_5 - target(0.0)) < 0.3,
        "the fall (40 ms) covers more in 5 frames than the rise (100 ms): {rise_after_5} then {prev}"
    );
    // A steady picture converges and then stays put.
    let mut steady = run(&mut gpu, &black, &p, dt);
    for _ in 0..60 {
        steady = run(&mut gpu, &black, &p, dt);
    }
    let again = run(&mut gpu, &black, &p, dt);
    assert!(
        (at(&steady) - target(0.0)).abs() < 2e-3,
        "converged to black: {}",
        at(&steady)
    );
    assert!((at(&steady) - at(&again)).abs() < 1e-3);
    let counter = gpu.validation_counter();
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}
