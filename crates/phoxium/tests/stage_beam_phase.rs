//! GPU tests of the scanline phase (the 2026-11-27 user feedback, CHANGELOG; `beam_line_phase_shift` in `shaders/include/beam.glsl`, the
//! oracle `crt_model::interlace::Raster::with_line_phase`), headless, validation on, zero validation messages.
//!
//! The finding (user feedback 2026-11-27): a 240p picture on a 480p output has a line pitch of exactly 2 host
//! pixels. The centred raster puts every line centre on the boundary between two pixel rows, so both rows get
//! the same light and no scanline shows. `beam_line_phase_auto` (on by default) moves the raster by half a pixel
//! at that pitch, so that the lines alternate bright and dark rows; `beam_line_phase` is the manual shift, in
//! line pitches. Every check compares the tube image with the f64 oracle ([`BeamOracle`]) at the raster the
//! oracle computes.

mod common;

use crt_model::beam::{line_filter_gain, AmpRaster, BeamOracle, Spot};
use crt_model::interlace::Raster;
use crt_model::units::fwhm_from_sigma;
use phoxium::gpu::{Domain, FrameConstants, Headless, ImageF32, Settings, StageInput, StageRun, TargetFormat};
use phoxium::params::{Params, BEAM_QUALITY_REFERENCE, BEAM_QUALITY_STANDARD, GEOMETRY_CURVATURE_SPHERICAL};

const PPM: f32 = 4.0;

/// A tube of `cols` x `rows` native pixels at `n` host pixels per line.
fn tube(cols: u32, rows: u32, n: u32) -> FrameConstants {
    let mut fc = FrameConstants::new((cols, rows), (cols * n, rows * n), false);
    fc.px_per_mm = PPM;
    fc.line_pitch_mm = n as f32 / PPM;
    fc
}

/// A narrow round spot (core sigma `sigma_px` host pixels), spot growth off, the mask off.
fn params(sigma_px: f64, quality: u32) -> Params {
    let fwhm = fwhm_from_sigma(sigma_px / f64::from(PPM)) as f32;
    Params {
        beam_fwhm_mid_mm: fwhm,
        beam_fwhm_peak_mm: fwhm,
        beam_tail_weight: 0.0,
        mask_enabled: false,
        beam_quality: quality,
        ..Params::default()
    }
}

/// A flat field of unit current on every channel, amp domain.
fn flat(fc: &FrameConstants) -> ImageF32 {
    let (w, h) = fc.domain_size(Domain::Amp);
    ImageF32 {
        width: w,
        height: h,
        rgba: vec![1.0; (w * h * 4) as usize],
    }
}

fn screen(gpu: &mut Headless, fc: FrameConstants, params: &Params, amp: &ImageF32) -> ImageF32 {
    gpu.enable_only(&["screen"]).unwrap();
    let settings = Settings::identity();
    let run = StageRun {
        input: StageInput::Image {
            after: "gun",
            image: amp,
        },
        frame: fc,
        settings: &settings,
        params,
        format: TargetFormat::Rgba32F,
    };
    gpu.render_stages(&run)
        .expect("render_stages")
        .stage("screen")
        .expect("screen ran")
        .clone()
}

/// The oracle's light of host row `y` at the middle column, for the raster `r`.
fn oracle_row(fc: &FrameConstants, r: &Raster, sigma_px: f64, y: u32) -> f64 {
    let (aw, _) = fc.domain_size(Domain::Amp);
    let rows = fc.native_size[1] as usize;
    let samples = aw as usize;
    let ones = vec![1.0; samples * rows];
    let sigma = move |_: f64| sigma_px;
    let spot = Spot {
        sigma_px: &sigma,
        tail_weight: 0.0,
        tail_ratio: 1.0,
    };
    let oracle = BeamOracle::new(
        AmpRaster {
            currents: &ones,
            samples,
            sample_width: f64::from(fc.tube_size[0]) / f64::from(aw),
            first: r.first,
            pitch: r.pitch,
            mult: r.mult,
        },
        &spot,
    );
    let mid = f64::from(fc.tube_size[0] / 2);
    oracle.pixel_mean((0.0, 0.0), (mid, mid + 1.0), (f64::from(y), f64::from(y + 1)))
}

fn michelson(img: &ImageF32, x: u32, rows: std::ops::Range<u32>) -> f64 {
    let (max, min) = rows.fold((f64::MIN, f64::MAX), |(a, b), y| {
        let v = f64::from(img.pixel(x, y)[0]);
        (a.max(v), b.min(v))
    });
    (max - min) / (max + min)
}

/// Every interior row of the tube image against the oracle's raster.
fn assert_rows(what: &str, fc: &FrameConstants, out: &ImageF32, r: &Raster, sigma_px: f64) {
    let x = fc.tube_size[0] as u32 / 2;
    let h = fc.tube_size[1] as u32;
    for y in 6..h - 6 {
        let want = oracle_row(fc, r, sigma_px, y);
        let got = f64::from(out.pixel(x, y)[0]);
        assert!(
            (got - want).abs() <= 2e-3 * want.abs() + 1e-3,
            "{what}: row {y}: GPU {got} vs oracle {want}"
        );
    }
}

/// 2 host pixels per line, automatic phase off: the centred raster, no scanline (both rows of a line lit alike).
/// On (the default): the raster moved by half a pixel, one row lit and the next dark.
#[test]
fn two_pixels_per_line_show_scanlines_with_the_automatic_phase() {
    let test = "stage_beam_phase 2 px";
    let Some(mut gpu) = common::gpu_or_skip(test) else {
        return;
    };
    let counter = gpu.validation_counter();
    let fc = tube(8, 16, 2);
    let amp = flat(&fc);
    let sigma = 0.3;
    let centred = Raster::progressive(16, 1, 2.0, 32.0);
    let phased = centred.with_line_phase(true, 0.0);
    assert!((phased.first - centred.first - 0.5).abs() < 1e-12);
    for quality in [BEAM_QUALITY_REFERENCE, BEAM_QUALITY_STANDARD] {
        let off = Params {
            beam_line_phase_auto: false,
            ..params(sigma, quality)
        };
        let out = screen(&mut gpu, fc, &off, &amp);
        let m = michelson(&out, 8, 6..26);
        println!("{test}: automatic phase off, quality {quality}: Michelson {m:.5}");
        assert!(
            m < 0.01,
            "{test}: off: Michelson {m}, the rows of a line are not equally lit"
        );
        assert_rows(&format!("{test} off"), &fc, &out, &centred, sigma);

        let on = params(sigma, quality);
        assert!(on.beam_line_phase_auto && on.beam_line_phase == 0.0, "defaults");
        let out = screen(&mut gpu, fc, &on, &amp);
        let m = michelson(&out, 8, 6..26);
        println!("{test}: automatic phase on, quality {quality}: Michelson {m:.5}");
        assert!(m > 0.7, "{test}: on: Michelson {m}, no scanline shows");
        assert_rows(&format!("{test} on"), &fc, &out, &phased, sigma);
        // The mean of a flat field is unchanged by the shift (the lines keep their energy).
        let mean: f64 = (8..24).map(|y| f64::from(out.pixel(8, y)[0])).sum::<f64>() / 16.0;
        assert!((mean - 1.0).abs() < 5e-3, "{test}: mean {mean}");
    }
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}

/// Other pitches are not moved by the automatic phase (4 px per line); the manual phase moves the raster by that
/// fraction of a line, in both beam qualities.
#[test]
fn the_manual_phase_shifts_the_raster_and_other_pitches_are_left_alone() {
    let test = "stage_beam_phase manual";
    let Some(mut gpu) = common::gpu_or_skip(test) else {
        return;
    };
    let counter = gpu.validation_counter();
    let fc = tube(8, 16, 4);
    let amp = flat(&fc);
    let sigma = 0.8;
    let centred = Raster::progressive(16, 1, 4.0, 64.0);
    for quality in [BEAM_QUALITY_REFERENCE, BEAM_QUALITY_STANDARD] {
        let auto = params(sigma, quality);
        let out = screen(&mut gpu, fc, &auto, &amp);
        assert_rows(
            &format!("{test} auto at 4 px"),
            &fc,
            &out,
            &centred.with_line_phase(true, 0.0),
            sigma,
        );
        assert_eq!(centred.with_line_phase(true, 0.0), centred);
        for phase in [0.125, -0.25, 0.5] {
            let p = Params {
                beam_line_phase: phase as f32,
                ..auto
            };
            let out = screen(&mut gpu, fc, &p, &amp);
            assert_rows(
                &format!("{test} phase {phase}"),
                &fc,
                &out,
                &centred.with_line_phase(true, phase),
                sigma,
            );
        }
    }
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}

/// The alternate-line filter (`beam_line_filter`): on a field of equal lines the filtered image is the unfiltered
/// one times `crt_model::beam::line_filter_gain` of each output row, for the periods, phases, depths and gains, on the
/// flat path (both qualities) and on the warp path (a curved faceplate). Off (the default) it is exactly the
/// unfiltered image.
#[test]
fn the_alternate_line_filter_scales_the_rows_by_the_oracle_factor() {
    let test = "stage_beam_phase line filter";
    let Some(mut gpu) = common::gpu_or_skip(test) else {
        return;
    };
    let counter = gpu.validation_counter();
    let fc = tube(12, 16, 3);
    let amp = flat(&fc);
    for (curved, quality) in [
        (false, BEAM_QUALITY_REFERENCE),
        (false, BEAM_QUALITY_STANDARD),
        (true, BEAM_QUALITY_STANDARD),
    ] {
        let base = Params {
            geometry_curvature: if curved {
                GEOMETRY_CURVATURE_SPHERICAL
            } else {
                Params::default().geometry_curvature
            },
            geometry_radius_mm: 400.0,
            geometry_eye_distance_mm: 600.0,
            ..params(1.2, quality)
        };
        let plain = screen(&mut gpu, fc, &base, &amp);
        let off = Params {
            linefilter_depth: 0.3,
            linefilter_gain: 2.0,
            ..base
        };
        assert!(!off.linefilter_enable);
        assert_eq!(
            screen(&mut gpu, fc, &off, &amp).rgba,
            plain.rgba,
            "{test}: off is the plain image"
        );
        for (period, phase, depth, gain) in [
            (2, 0, 1.0, 1.0),
            (2, 1, 0.6, 1.5),
            (3, 0, 1.0, 2.0),
            (4, 3, 0.25, 1.0),
            (2, 2, 1.0, 1.0),
        ] {
            let p = Params {
                linefilter_enable: true,
                linefilter_period: period,
                linefilter_phase: phase,
                linefilter_depth: depth,
                linefilter_gain: gain,
                ..base
            };
            let out = screen(&mut gpu, fc, &p, &amp);
            let mut checked = 0;
            for y in 0..out.height {
                let k = line_filter_gain(
                    i64::from(y),
                    i64::from(period),
                    i64::from(phase),
                    f64::from(depth),
                    f64::from(gain),
                );
                for x in 0..out.width {
                    let want = f64::from(plain.pixel(x, y)[0]) * k;
                    let got = f64::from(out.pixel(x, y)[0]);
                    assert!(
                        (got - want).abs() <= 2e-3 * want.abs() + 1e-4,
                        "{test} curved {curved} quality {quality} period {period} phase {phase}: ({x}, {y}) {got} vs {want}"
                    );
                    checked += usize::from(plain.pixel(x, y)[0] > 0.05);
                }
            }
            assert!(checked > 100, "{test}: only {checked} lit pixels checked");
        }
    }
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}
