//! The split view (`compare_split`, `compare_position`; TODO "split or wipe comparison view"): `encode` shows the
//! decoded source (the source as it is, nearest sampling, no CRT) left of a divider and the CRT right of it.
//!
//! Headless, under the validation layer: the CRT side is bit for bit the picture without the split, the source
//! side is the native raster (the drive codes `decode` kept) at the pixel each tube pixel maps to, the divider is
//! two panel-white columns, and the divider at 0 and 1 leaves all CRT or all source.

mod common;

use phoxium::gpu::{FrameConstants, ImageF32, Settings, SourceFrame, TargetFormat};
use phoxium::params::Params;
use phoxium::patterns::{generate, Pattern};
use phoxium::render_cmd::resolve_preset_in;
use phoxium::scaling::View;

const NATIVE: (u32, u32) = (64, 48);
const TARGET: (u32, u32) = (640, 480);

fn params(split: Option<f32>) -> Params {
    let mut p = resolve_preset_in("pvm-20m4u", None).expect("shipped preset").0.params();
    // Persistence carries the previous frame: the renders of the test compare like with like.
    p.phosphor_persistence = false;
    p.output_dither = phoxium::params::OUTPUT_DITHER_OFF;
    if let Some(pos) = split {
        p.compare_split = true;
        p.compare_position = pos;
    }
    p
}

#[test]
fn the_split_view_shows_the_source_left_and_the_crt_right() {
    let Some(mut gpu) = common::gpu_or_skip("the_split_view_shows_the_source_left_and_the_crt_right") else {
        return;
    };
    // A picture with structure in both directions (a ramp keeps every column and row distinct).
    let bgra = generate(&Pattern::Ramp, NATIVE.0, NATIVE.1, 0);
    let mut render = |p: &Params| {
        gpu.render(
            Some(SourceFrame {
                width: NATIVE.0,
                height: NATIVE.1,
                bgra: &bgra,
            }),
            View::full(NATIVE.0, NATIVE.1),
            &Settings::default(),
            p,
            TARGET,
            TargetFormat::Bgra8Unorm,
        )
        .expect("render")
    };
    let plain = render(&params(None));
    let split = render(&params(Some(0.5)));
    // The tube rectangle and the skirt margin of the live path.
    let p = params(None);
    let fc = FrameConstants::placed(NATIVE, TARGET, false, &p).with_skirt_margin(&p);
    let r = fc.tube_rect_px;
    let (mx, my) = (fc.raster_margin[0] as f32, fc.raster_margin[1] as f32);
    let raster = [r[0] + mx, r[1] + my, r[2] - mx, r[3] - my];
    let split_x = (raster[0] + 0.5 * (raster[2] - raster[0]) + 0.5).floor() as u32;
    let native: &ImageF32 = &split.native;
    assert_eq!(
        (native.width, native.height),
        NATIVE,
        "the decoded source is the native raster"
    );

    let (y0, y1) = (r[1] as u32, r[3] as u32);
    let mut raw_checked = 0;
    for y in y0..y1 {
        for x in (r[0] as u32)..(r[2] as u32) {
            let got = split.output.pixel(x, y);
            if x < split_x {
                // The source side: the native pixel under the tube pixel, or the surround outside the raster.
                let (qx, qy) = (x as f32 + 0.5 - raster[0], y as f32 + 0.5 - raster[1]);
                let (uw, uh) = (raster[2] - raster[0], raster[3] - raster[1]);
                if qx < 0.0 || qy < 0.0 || qx >= uw || qy >= uh {
                    assert!(got[..3].iter().all(|&v| v < 0.01), "surround at ({x}, {y}): {got:?}");
                    continue;
                }
                let (nx, ny) = ((qx / uw * NATIVE.0 as f32) as u32, (qy / uh * NATIVE.1 as f32) as u32);
                let want = native.pixel(nx.min(NATIVE.0 - 1), ny.min(NATIVE.1 - 1));
                for c in 0..3 {
                    assert!(
                        (got[c] - want[c]).abs() <= 1.5 / 255.0,
                        "source side at ({x}, {y}) channel {c}: {} against the native {} at ({nx}, {ny})",
                        got[c],
                        want[c]
                    );
                }
                raw_checked += 1;
            } else if x < split_x + 2 {
                assert_eq!(&got[..3], &[1.0, 1.0, 1.0], "divider at ({x}, {y})");
            } else {
                assert_eq!(
                    got,
                    plain.output.pixel(x, y),
                    "CRT side at ({x}, {y}) differs from the plain picture"
                );
            }
        }
    }
    assert!(
        raw_checked > 1000,
        "the source side was checked on {raw_checked} pixels"
    );
    // The surround outside the tube rectangle is untouched.
    assert_eq!(split.output.pixel(2, 2), plain.output.pixel(2, 2));

    // The divider at the ends: 0 leaves the CRT (and the divider on the left edge), 1 leaves the source.
    let left = render(&params(Some(0.0)));
    let right = render(&params(Some(1.0)));
    let mid_y = (y0 + y1) / 2;
    let x_far_right = (raster[2] as u32) - 3;
    assert_eq!(
        left.output.pixel(x_far_right, mid_y),
        plain.output.pixel(x_far_right, mid_y)
    );
    let want = native.pixel(NATIVE.0 - 1, NATIVE.1 / 2);
    let got = right.output.pixel(x_far_right, mid_y);
    assert!(
        (got[0] - want[0]).abs() <= 1.5 / 255.0,
        "all source at the right edge: {got:?} against {want:?}"
    );
    // Off by default: with the flag clear the position means nothing.
    let mut off = params(None);
    off.compare_position = 0.3;
    assert_eq!(render(&off).output, plain.output);
    let counter = gpu.validation_counter();
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}
