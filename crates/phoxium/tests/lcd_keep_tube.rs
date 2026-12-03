//! The handheld panel as an additional step of the CRT chain (`lcd_keep_tube`): the grid is laid over the tube's own
//! picture (beam and mask kept) instead of replacing the beam. Headless, through the whole chain.
//!
//! - Off, the panel replaces the beam: the picture is not the tube's.
//! - On, the panel roughly keeps the tube's mean light (the grid's coverage is divided by the aperture: a mean-preserving
//!   overlay, with a high contrast and a white level of 1) and differs from both the bare tube and the replacement.
//! - The model rows: a named handheld renders the values of [`phoxium::lcd::MODELS`].

mod common;

use phoxium::gpu::{ImageF32, Settings, SourceFrame, TargetFormat};
use phoxium::lcd;
use phoxium::params::{Params, LCD_MODEL_CUSTOM, LCD_MODEL_DMG, LCD_SUBPIXEL_OFF};
use phoxium::patterns::{generate, Pattern};
use phoxium::render_cmd::resolve_preset_in;
use phoxium::scaling::View;

const NATIVE: (u32, u32) = (64, 48);
const TARGET: (u32, u32) = (640, 480);

fn base() -> Params {
    let mut p = resolve_preset_in("pvm-20m4u", None).expect("shipped preset").0.params();
    p.phosphor_persistence = false;
    p.output_dither = phoxium::params::OUTPUT_DITHER_OFF;
    p
}

fn panel(keep: bool) -> Params {
    let mut p = base();
    p.lcd_enable = true;
    p.lcd_keep_tube = keep;
    p.lcd_model = LCD_MODEL_CUSTOM;
    p.lcd_aperture = 0.7;
    p.lcd_edge_softness = 0.05;
    p.lcd_subpixel = LCD_SUBPIXEL_OFF;
    p.lcd_contrast = 1000.0;
    p.lcd_white = 1.0;
    p.lcd_response_rise_ms = 0.0;
    p.lcd_response_fall_ms = 0.0;
    p
}

fn mean(img: &ImageF32) -> f64 {
    let mut s = 0.0;
    for y in 0..img.height {
        for x in 0..img.width {
            let p = img.pixel(x, y);
            s += f64::from(p[0] + p[1] + p[2]);
        }
    }
    s / f64::from(img.width * img.height * 3)
}

fn max_diff(a: &ImageF32, b: &ImageF32) -> f64 {
    let mut m = 0.0_f64;
    for y in 0..a.height {
        for x in 0..a.width {
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            for c in 0..3 {
                m = m.max(f64::from((p[c] - q[c]).abs()));
            }
        }
    }
    m
}

#[test]
fn the_panel_can_be_laid_over_the_tube() {
    let Some(mut gpu) = common::gpu_or_skip("the_panel_can_be_laid_over_the_tube") else {
        return;
    };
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
            TargetFormat::Rgba32F,
        )
        .expect("render")
        .output
    };
    let tube = render(&base());
    let replaced = render(&panel(false));
    let over = render(&panel(true));
    let (mt, mr, mo) = (mean(&tube), mean(&replaced), mean(&over));
    println!("means: tube {mt:.4}, replaced {mr:.4}, over the tube {mo:.4}");
    assert!(max_diff(&tube, &replaced) > 0.05, "the panel replaces the beam");
    assert!(max_diff(&tube, &over) > 0.05, "the grid is on the tube's picture");
    assert!(
        max_diff(&replaced, &over) > 0.05,
        "keeping the tube is not the replacement"
    );
    // The grid's openings sit on the beam's lines (both are centred on the source rows), so the matrix hides the dark
    // between the lines more than the lines: the mean is a little above the tube's, never near the replacement's.
    assert!(
        mo / mt > 0.95 && mo / mt < 1.3,
        "the overlay keeps about the tube's mean light: {mo} vs {mt}"
    );
    assert!(mo < mr, "and it is not the replacement's light: {mo} vs {mr}");
    let counter = gpu.validation_counter();
    drop(gpu);
    common::assert_no_validation_messages(&counter);
}

#[test]
fn a_named_model_is_what_the_rows_show_and_what_is_drawn() {
    let mut p = base();
    p.lcd_enable = true;
    p.lcd_model = LCD_MODEL_DMG;
    let dmg = lcd::model(LCD_MODEL_DMG).unwrap();
    let r = lcd::render_params(&p);
    assert_eq!(
        (r.lcd_white, r.lcd_contrast, r.lcd_aperture),
        (dmg.white, dmg.contrast, dmg.aperture)
    );
    // What the menu shows in the rows is the same.
    let mut shown = p;
    lcd::load_model(&mut shown);
    assert_eq!((shown.lcd_white, shown.lcd_contrast), (dmg.white, dmg.contrast));
    // Editing a row turns the model into custom, keeping the other rows and the edit.
    lcd::before_edit(&mut shown, "lcd_white");
    shown.lcd_white = 0.3;
    assert_eq!(shown.lcd_model, LCD_MODEL_CUSTOM);
    assert_eq!((shown.lcd_contrast, shown.lcd_aperture), (dmg.contrast, dmg.aperture));
    let r = lcd::render_params(&shown);
    assert_eq!(r.lcd_white, 0.3, "the edit is drawn");
    assert_eq!(r.lcd_contrast, dmg.contrast, "the other rows keep the model's values");
    // A row that is not a model row leaves the model alone; custom stays custom.
    let mut q = p;
    lcd::before_edit(&mut q, "lcd_keep_tube");
    assert_eq!(q.lcd_model, LCD_MODEL_DMG);
}
