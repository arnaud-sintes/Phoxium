//! The handheld LCD look on the CPU side (`lcd_enable`, `lcd_model`; TODO "a handheld LCD look"; oracle
//! `crt_model::lcd`, GPU `shaders/lcd.comp`, `gpu/stages/lcd.rs`).
//!
//! A second display model beside the tube. With `lcd_enable` the beam stage is replaced by the panel: each source pixel
//! is a cell with an opening and a black matrix around it, optionally three colour stripes, a finite black level and
//! the slow response of the liquid crystal. The model is not a CRT effect: the colour target (a palette), the gun law
//! and the output stages still apply, while the beam, the mask, the glass and the persistence of the tube are not in
//! the picture (the phosphor and optics slots still run if they are on: leave them off for a handheld).
//!
//! [`render_params`] resolves the handheld **model** into the panel parameters the chain reads: for `custom` the
//! parameters are used as they are; for a named handheld the aperture, edge softness, subpixel layout, stripe softness, contrast, white level and
//! response come from [`MODELS`]. **Every number there is an estimate for the class of panel, not a measurement** (no
//! datasheet was used): they are chosen to give the look people know and are meant to be changed in `custom`.

use crate::params::{
    Params, LCD_MODEL_CUSTOM, LCD_MODEL_DMG, LCD_MODEL_GBA, LCD_MODEL_GBC, LCD_MODEL_POCKET, LCD_SUBPIXEL_OFF,
    LCD_SUBPIXEL_RGB,
};

/// One handheld's panel.
pub struct Model {
    /// The `lcd_model` value.
    pub id: u32,
    /// The name used in messages.
    pub name: &'static str,
    pub aperture: f32,
    pub edge_softness: f32,
    pub subpixel: u32,
    /// The blur of the stripes' edges along the row, in cell sizes (read with the stripes only).
    pub stripe_softness: f32,
    pub contrast: f32,
    /// The panel's white as a share of the output's white (a reflective panel is dim).
    pub white: f32,
    pub response_rise_ms: f32,
    pub response_fall_ms: f32,
    /// Where the numbers come from.
    pub note: &'static str,
}

/// The handhelds. Estimates for the class of panel, as the parameter descriptions say.
pub const MODELS: [Model; 4] = [
    Model {
        id: LCD_MODEL_DMG,
        name: "Game Boy (DMG)",
        aperture: 0.80,
        edge_softness: 0.08,
        subpixel: LCD_SUBPIXEL_OFF,
        stripe_softness: 0.0,
        contrast: 6.0,
        white: 0.45,
        response_rise_ms: 70.0,
        response_fall_ms: 110.0,
        note: "A reflective STN panel: low contrast (a black that is the room's light), thick glass that softens the edges, and a slow response, the famous ghosting; slower to relax than to switch.",
    },
    Model {
        id: LCD_MODEL_POCKET,
        name: "Game Boy Pocket",
        aperture: 0.82,
        edge_softness: 0.06,
        subpixel: LCD_SUBPIXEL_OFF,
        stripe_softness: 0.0,
        contrast: 14.0,
        white: 0.55,
        response_rise_ms: 45.0,
        response_fall_ms: 60.0,
        note: "A film-compensated STN panel: sharper, more contrasty and about twice as fast as the DMG's, with the same thin dark grid.",
    },
    Model {
        id: LCD_MODEL_GBC,
        name: "Game Boy Color",
        aperture: 0.72,
        edge_softness: 0.06,
        subpixel: LCD_SUBPIXEL_RGB,
        stripe_softness: 0.20,
        contrast: 9.0,
        white: 0.55,
        response_rise_ms: 30.0,
        response_fall_ms: 40.0,
        note: "A reflective TFT with red, green and blue stripes: a heavier grid, much less ghosting, a modest contrast.",
    },
    Model {
        id: LCD_MODEL_GBA,
        name: "Game Boy Advance",
        aperture: 0.68,
        edge_softness: 0.05,
        subpixel: LCD_SUBPIXEL_RGB,
        stripe_softness: 0.18,
        contrast: 14.0,
        white: 0.55,
        response_rise_ms: 24.0,
        response_fall_ms: 30.0,
        note: "A reflective TFT with stripes, a little faster and more contrasty than the Color's, and the heaviest grid.",
    },
];

/// The named handheld of `lcd_model`, `None` for `custom` (or a value that is not a model).
pub fn model(id: u32) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// The ids of the rows a named handheld sets.
pub const MODEL_ROWS: [&str; 8] = [
    "lcd_aperture",
    "lcd_edge_softness",
    "lcd_subpixel",
    "lcd_stripe_softness",
    "lcd_contrast",
    "lcd_white",
    "lcd_response_rise_ms",
    "lcd_response_fall_ms",
];

/// Writes the values of the named handheld `lcd_model` into the panel rows (nothing for `custom`).
pub fn load_model(p: &mut Params) {
    if let Some(m) = model(p.lcd_model) {
        p.lcd_aperture = m.aperture;
        p.lcd_edge_softness = m.edge_softness;
        p.lcd_subpixel = m.subpixel;
        p.lcd_stripe_softness = m.stripe_softness;
        p.lcd_contrast = m.contrast;
        p.lcd_white = m.white;
        p.lcd_response_rise_ms = m.response_rise_ms;
        p.lcd_response_fall_ms = m.response_fall_ms;
    }
}

/// Menu hook, before a row `id` is edited: with a named handheld in force the rows hold its values (the menu loads
/// them, [`load_model`]); editing one of them turns the model into `custom`, which keeps those values and the edit.
pub fn before_edit(p: &mut Params, id: &str) {
    if MODEL_ROWS.contains(&id) && model(p.lcd_model).is_some() {
        load_model(p);
        p.lcd_model = LCD_MODEL_CUSTOM;
    }
}

/// Menu hook, after a row `id` was edited: choosing a named handheld loads its values into the rows.
pub fn after_edit(p: &mut Params, id: &str) {
    if id == "lcd_model" {
        load_model(p);
    }
}

/// The parameters the chain renders with: `params` as they are (bit for bit) unless the panel is on with a named
/// handheld, whose values replace the panel rows (the same values the menu shows in them). Not an exact identity
/// for the tube, which the panel does not touch.
pub fn render_params(params: &Params) -> Params {
    let mut p = *params;
    if params.lcd_enable {
        load_model(&mut p);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The panel off, or a custom model, leaves the parameters alone; a named handheld replaces the panel rows only.
    #[test]
    fn a_named_model_sets_the_panel_rows_and_nothing_else() {
        let base = Params {
            lcd_enable: true,
            lcd_model: LCD_MODEL_CUSTOM,
            lcd_aperture: 0.5,
            lcd_contrast: 3.0,
            ..Params::default()
        };
        assert_eq!(render_params(&base), base, "custom");
        let off = Params {
            lcd_enable: false,
            lcd_model: LCD_MODEL_GBC,
            ..base
        };
        assert_eq!(render_params(&off), off, "the panel off");
        let gbc = Params {
            lcd_model: LCD_MODEL_GBC,
            ..base
        };
        let r = render_params(&gbc);
        assert_eq!(
            (r.lcd_aperture, r.lcd_subpixel, r.lcd_contrast),
            (0.72, LCD_SUBPIXEL_RGB, 9.0)
        );
        assert_eq!(
            Params {
                lcd_aperture: 0.5,
                lcd_contrast: 3.0,
                lcd_subpixel: base.lcd_subpixel,
                lcd_stripe_softness: base.lcd_stripe_softness,
                lcd_edge_softness: base.lcd_edge_softness,
                lcd_response_rise_ms: base.lcd_response_rise_ms,
                lcd_response_fall_ms: base.lcd_response_fall_ms,
                lcd_white: base.lcd_white,
                ..r
            },
            gbc,
            "only the panel rows change"
        );
    }

    /// Every model is inside the hard ranges of the parameters, the handhelds get slower as they get older, and the
    /// colour ones have stripes.
    #[test]
    fn the_models_are_sane() {
        use crate::params::meta;
        for m in &MODELS {
            for (id, v) in [
                ("lcd_aperture", m.aperture),
                ("lcd_edge_softness", m.edge_softness),
                ("lcd_stripe_softness", m.stripe_softness),
                ("lcd_contrast", m.contrast),
                ("lcd_white", m.white),
                ("lcd_response_rise_ms", m.response_rise_ms),
                ("lcd_response_fall_ms", m.response_fall_ms),
            ] {
                let (lo, hi) = meta(id).and_then(|x| x.hard_range).expect(id);
                assert!(f64::from(v) >= lo && f64::from(v) <= hi, "{}: {id} = {v}", m.name);
            }
            assert!(m.note.len() > 40, "{}", m.name);
        }
        let by = |id| model(id).unwrap();
        assert!(by(LCD_MODEL_DMG).response_fall_ms > by(LCD_MODEL_POCKET).response_fall_ms);
        assert!(by(LCD_MODEL_POCKET).response_fall_ms > by(LCD_MODEL_GBC).response_fall_ms);
        assert!(by(LCD_MODEL_GBC).response_fall_ms > by(LCD_MODEL_GBA).response_fall_ms);
        assert_eq!(by(LCD_MODEL_DMG).subpixel, LCD_SUBPIXEL_OFF);
        assert_eq!(by(LCD_MODEL_GBA).subpixel, LCD_SUBPIXEL_RGB);
        assert!(model(LCD_MODEL_CUSTOM).is_none() && model(99).is_none());
    }
}
