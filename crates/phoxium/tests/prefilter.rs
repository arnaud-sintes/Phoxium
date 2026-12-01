//! GPU tests of the source pre-filters and the flip (`shaders/decode.comp`, oracle `crt_model::prefilter`):
//! headless, validation on and zero validation messages. A random captured frame is decoded over the native raster
//! of a view with a divisor above 1 and compared with the oracle, pixel by pixel, for every kernel, then with the
//! flip alone (the point sample at the flipped block, bit for bit against the unflipped raster) and with a quarter
//! turn (the flip acts on the upright picture, the independent index formulas below).
//!
//! The decode stores FP16 (round to nearest: at most 2.4e-4 at 0.5 to 1) on top of the f32 arithmetic of the sums;
//! the budget is 5e-4 per channel.

mod common;

use crt_model::prefilter::{filter, filter_f, Kind};
use phoxium::gpu::{Headless, ImageF32, Settings, SourceFrame, TargetFormat};
use phoxium::params::{
    ParamValue, Params, SOURCE_FLIP_BOTH, SOURCE_FLIP_HORIZONTAL, SOURCE_FLIP_VERTICAL, SOURCE_PREFILTER_BOX,
    SOURCE_PREFILTER_LANCZOS2, SOURCE_PREFILTER_LANCZOS3, SOURCE_PREFILTER_POINT, SOURCE_PREFILTER_SINC,
    SOURCE_PREFILTER_TRIANGLE, SOURCE_ROTATION_COUNTER_CLOCKWISE,
};
use phoxium::scaling::View;

const SRC: (u32, u32) = (40, 24);
const TOL: f64 = 5e-4;

/// A reproducible random BGRA frame, with hard edges and noise so that a wrong kernel shows.
fn frame() -> Vec<u8> {
    let mut s: u32 = 20_261_124;
    let mut v = Vec::new();
    for y in 0..SRC.1 {
        for x in 0..SRC.0 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = (s >> 24) as u8;
            let edge = if (x / 3 + y / 2) % 2 == 0 { 255 } else { 0 };
            v.extend_from_slice(&[n, edge, (x * 6 % 256) as u8, 255]);
        }
    }
    v
}

fn code(bgra: &[u8], x: i64, y: i64) -> [f64; 3] {
    let x = x.clamp(0, i64::from(SRC.0) - 1) as usize;
    let y = y.clamp(0, i64::from(SRC.1) - 1) as usize;
    let i = (y * SRC.0 as usize + x) * 4;
    [bgra[i + 2], bgra[i + 1], bgra[i]].map(|c| f64::from(c) / 255.0)
}

fn decode(gpu: &mut Headless, bgra: &[u8], view: View, params: &Params) -> ImageF32 {
    gpu.render(
        Some(SourceFrame {
            width: SRC.0,
            height: SRC.1,
            bgra,
        }),
        view,
        &Settings::identity(),
        params,
        (view.native.0.max(1), view.native.1.max(1)),
        TargetFormat::Rgba32F,
    )
    .expect("render")
    .native
}

fn params(prefilter: u32, flip: u32, rotation: u32) -> Params {
    let mut p = Params::default();
    for (id, v) in [
        ("source_prefilter", ParamValue::Enum(prefilter)),
        ("source_flip", ParamValue::Enum(flip)),
        ("source_rotation", ParamValue::Enum(rotation)),
    ] {
        assert!(p.set(id, v), "{id}");
    }
    p
}

fn assert_close(got: [f32; 4], want: [f64; 3], what: &str) {
    for c in 0..3 {
        let e = (f64::from(got[c]) - want[c]).abs();
        assert!(
            e <= TOL,
            "{what}: channel {c}: gpu {} oracle {} (error {e})",
            got[c],
            want[c]
        );
    }
}

#[test]
fn every_prefilter_matches_the_oracle() {
    let Some(mut gpu) = common::gpu_or_skip("every_prefilter_matches_the_oracle") else {
        return;
    };
    let counter = gpu.validation_counter();
    let bgra = frame();
    // Two views: the block grid at the corner of the frame, so the windows of the first and last blocks leave the
    // frame (clamped), and a cropped one (the picture area inside bars: the taps must repeat the area's edge, not
    // read the bars around it).
    let views = [
        View {
            origin: (0, 0),
            div: (3, 2),
            native: (13, 12),
            ..View::full(0, 0)
        },
        View {
            origin: (4, 2),
            div: (3, 2),
            native: (8, 8),
            ..View::full(0, 0)
        },
    ];
    for view in views {
        // The picture area, inclusive, as the shader clamps to it.
        let (div, native) = (view.div, view.native);
        let area = (
            (i64::from(view.origin.0), i64::from(view.origin.1)),
            (
                i64::from(view.origin.0 + native.0 * div.0) - 1,
                i64::from(view.origin.1 + native.1 * div.1) - 1,
            ),
        );
        for (id, kind) in [
            (SOURCE_PREFILTER_POINT, Kind::Point),
            (SOURCE_PREFILTER_BOX, Kind::Box),
            (SOURCE_PREFILTER_TRIANGLE, Kind::Triangle),
            (SOURCE_PREFILTER_LANCZOS2, Kind::Lanczos2),
            (SOURCE_PREFILTER_LANCZOS3, Kind::Lanczos3),
            (SOURCE_PREFILTER_SINC, Kind::Sinc),
        ] {
            let out = decode(&mut gpu, &bgra, view, &params(id, 0, 0));
            assert_eq!((out.width, out.height), native);
            let mut distinct_from_point = 0;
            for ny in 0..i64::from(native.1) {
                for nx in 0..i64::from(native.0) {
                    let start = (
                        i64::from(view.origin.0) + nx * i64::from(div.0),
                        i64::from(view.origin.1) + ny * i64::from(div.1),
                    );
                    let fetch = |x: i64, y: i64| code(&bgra, x, y);
                    let d = (i64::from(div.0), i64::from(div.1));
                    let want = filter(kind, start, d, area, &fetch);
                    assert_close(
                        out.pixel(nx as u32, ny as u32),
                        want,
                        &format!("{kind:?} at ({nx}, {ny}), origin {:?}", view.origin),
                    );
                    let point = filter(Kind::Point, start, d, area, &fetch);
                    distinct_from_point += usize::from((0..3).any(|c| (want[c] - point[c]).abs() > 1e-3));
                }
            }
            // Every filter but the point sample changes a good share of this noisy picture.
            if kind != Kind::Point {
                assert!(
                    distinct_from_point > 30,
                    "{kind:?} changed only {distinct_from_point} pixels"
                );
            }
        }
    } // A divisor of 1 leaves every kernel the identity: the sinc of a 1:1 view is the point sample, bit for bit.
    let one = View::full(SRC.0, SRC.1);
    let plain = decode(&mut gpu, &bgra, one, &params(SOURCE_PREFILTER_POINT, 0, 0));
    let sinc = decode(&mut gpu, &bgra, one, &params(SOURCE_PREFILTER_SINC, 0, 0));
    assert_eq!(plain.rgba, sinc.rgba, "divisor 1: every filter is the identity");
    common::assert_no_validation_messages(&counter);
}

/// A declared native raster (`View::declared`): the picture area is `declared` native pixels, so a native pixel is a
/// fractional number of captured pixels (a 29 x 18 area declared as 7 x 5: 4.14 x 3.6). Every kernel against the
/// fractional oracle (`filter_f`), with the area cropped inside the frame (the taps repeat the area's edge). A declared
/// size that divides the area evenly is the divisor, bit for bit; a declared size larger than the area is refused
/// (clamped, one captured pixel per native pixel).
#[test]
fn a_declared_native_raster_matches_the_fractional_oracle() {
    let Some(mut gpu) = common::gpu_or_skip("a_declared_native_raster_matches_the_fractional_oracle") else {
        return;
    };
    let counter = gpu.validation_counter();
    let bgra = frame();
    let region = phoxium::scaling::Rect {
        x: 5,
        y: 3,
        w: 29,
        h: 18,
    };
    let view = View::declared(region, (7, 5));
    assert_eq!((view.native, view.div, view.declared), ((7, 5), (4, 4), Some((7, 5))));
    let block = (29.0 / 7.0, 18.0 / 5.0);
    assert_eq!(view.block(), (block.0 as f32, block.1 as f32));
    let area = ((5, 3), (5 + 29 - 1, 3 + 18 - 1));
    for (id, kind) in [
        (SOURCE_PREFILTER_POINT, Kind::Point),
        (SOURCE_PREFILTER_BOX, Kind::Box),
        (SOURCE_PREFILTER_TRIANGLE, Kind::Triangle),
        (SOURCE_PREFILTER_LANCZOS2, Kind::Lanczos2),
        (SOURCE_PREFILTER_LANCZOS3, Kind::Lanczos3),
        (SOURCE_PREFILTER_SINC, Kind::Sinc),
    ] {
        let out = decode(&mut gpu, &bgra, view, &params(id, 0, 0));
        assert_eq!((out.width, out.height), (7, 5));
        for ny in 0..5u32 {
            for nx in 0..7u32 {
                let start = (5.0 + f64::from(nx) * block.0, 3.0 + f64::from(ny) * block.1);
                let want = filter_f(kind, start, block, area, &|x, y| code(&bgra, x, y));
                assert_close(out.pixel(nx, ny), want, &format!("{kind:?} declared at ({nx}, {ny})"));
            }
        }
    }
    // A whole block: declaring 12 x 8 on a 36 x 24 area is the divisor 3, for every kernel, bit for bit.
    let region = phoxium::scaling::Rect {
        x: 2,
        y: 0,
        w: 36,
        h: 24,
    };
    let declared = View::declared(region, (12, 8));
    let divisor = View::new(region, (3, 3));
    assert_eq!((declared.native, declared.div), (divisor.native, divisor.div));
    for id in [
        SOURCE_PREFILTER_POINT,
        SOURCE_PREFILTER_BOX,
        SOURCE_PREFILTER_TRIANGLE,
        SOURCE_PREFILTER_LANCZOS3,
    ] {
        let a = decode(&mut gpu, &bgra, declared, &params(id, 0, 0));
        let b = decode(&mut gpu, &bgra, divisor, &params(id, 0, 0));
        assert_eq!(a.rgba, b.rgba, "kernel {id}: a declared whole block is the divisor");
    }
    // No upscaling: a side larger than the area is the area's (one captured pixel per native pixel there).
    let big = View::declared(region, (400, 8));
    assert_eq!((big.native, big.declared), ((36, 8), Some((36, 8))));
    assert_eq!(big.block(), (1.0, 3.0));
    // A turned tube: the raster has its sides swapped, the block stays that of the upright picture.
    let turned = View::declared(region, (12, 8)).turned(true);
    assert_eq!(
        (turned.native, turned.upright_native(), turned.block()),
        ((8, 12), (12, 8), (3.0, 3.0))
    );
    common::assert_no_validation_messages(&counter);
}
#[test]
fn the_flip_mirrors_the_picture_and_not_the_tube() {
    let Some(mut gpu) = common::gpu_or_skip("the_flip_mirrors_the_picture_and_not_the_tube") else {
        return;
    };
    let counter = gpu.validation_counter();
    let bgra = frame();
    let view = View::full(SRC.0, SRC.1);
    let plain = decode(&mut gpu, &bgra, view, &params(SOURCE_PREFILTER_POINT, 0, 0));
    for (flip, fx, fy) in [
        (SOURCE_FLIP_HORIZONTAL, true, false),
        (SOURCE_FLIP_VERTICAL, false, true),
        (SOURCE_FLIP_BOTH, true, true),
    ] {
        let flipped = decode(&mut gpu, &bgra, view, &params(SOURCE_PREFILTER_POINT, flip, 0));
        for y in 0..SRC.1 {
            for x in 0..SRC.0 {
                let (sx, sy) = (if fx { SRC.0 - 1 - x } else { x }, if fy { SRC.1 - 1 - y } else { y });
                assert_eq!(
                    flipped.pixel(x, y).map(f32::to_bits),
                    plain.pixel(sx, sy).map(f32::to_bits),
                    "flip {flip}: ({x}, {y}) shows ({sx}, {sy})"
                );
            }
        }
    }
    // The flip of the upright picture, with a quarter turn: counter-clockwise reads the upright block (p.y, nx - 1 -
    // p.x) of a raster of nx x ny; the horizontal flip mirrors the upright x, whose range is the native height.
    let turned_view = View::full(SRC.0, SRC.1).turned(true);
    let (nx, ny) = turned_view.native;
    let turned = decode(
        &mut gpu,
        &bgra,
        turned_view,
        &params(SOURCE_PREFILTER_POINT, 0, SOURCE_ROTATION_COUNTER_CLOCKWISE),
    );
    let both = decode(
        &mut gpu,
        &bgra,
        turned_view,
        &params(
            SOURCE_PREFILTER_POINT,
            SOURCE_FLIP_HORIZONTAL,
            SOURCE_ROTATION_COUNTER_CLOCKWISE,
        ),
    );
    for py in 0..ny {
        for px in 0..nx {
            let upright = (py, nx - 1 - px);
            let mirrored = (ny - 1 - upright.0, upright.1);
            assert_close(
                turned.pixel(px, py),
                code(&bgra, i64::from(upright.0), i64::from(upright.1)),
                "turned",
            );
            assert_close(
                both.pixel(px, py),
                code(&bgra, i64::from(mirrored.0), i64::from(mirrored.1)),
                "turned and flipped",
            );
        }
    }
    common::assert_no_validation_messages(&counter);
}
