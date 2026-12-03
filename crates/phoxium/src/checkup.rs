//! The screen check-up (TODO "test patterns in the picker and a host-screen check-up"): a short guided look at the
//! screen Phoxium draws on, one test card at a time, shown without the CRT chain (the A/B bypass is on while it runs),
//! each with what to look for and what Phoxium knows about the screen (its refresh rate, the output size, the mask's
//! pixels per triad, the host subpixel layout in force). Pure: the steps, the verdicts and the lines of facts; the
//! card is `ui::checkup`, the source and the bypass are the application's.

use crt_model::mask::{tier, Tier};

/// One step of the check-up.
pub struct Step {
    /// The title of the step.
    pub title: &'static str,
    /// The test card shown (`--pattern` syntax, [`crate::patterns::DEFAULT_SIZE`]); `None` keeps the one on screen.
    pub pattern: Option<&'static str>,
    /// What to look at, and what to do about it.
    pub text: &'static str,
}

/// The steps, in order; the last one sums up.
pub const STEPS: [Step; 7] = [
    Step {
        title: "Black level",
        pattern: Some("pluge"),
        text: "Five bands of near-black steps. The first must be black, and each of the next four a little brighter than the one before it. If the first bands look alike, raise the screen's brightness; if the first one is grey, lower it.",
    },
    Step {
        title: "Contrast and banding",
        pattern: Some("ramp"),
        text: "A ramp from black to white. It should be smooth, with no visible steps, and reach white without a flat stretch at either end (a flat end means the screen clips there). Visible bands on an 8-bit screen are normal at the darkest end only.",
    },
    Step {
        title: "Pixel grid and subpixels",
        pattern: Some("vline:8"),
        text: "One-pixel white lines. With a magnifier on the screen, look at one line: its colour fringes from left to right are red, green, blue (RGB, the usual order) or blue, green, red (BGR). Set Mask, Host subpixel layout to what you see: Phoxium then lays the mask on the real subpixels. A screen with another layout (a PenTile OLED, a rotated panel) is best left on Off.",
    },
    Step {
        title: "Geometry and sharpness",
        pattern: Some("crosshatch:16"),
        text: "A grid of one-pixel lines every 16 pixels. The lines must be straight, evenly spaced and equally sharp everywhere, and the cells square. Uneven lines mean the screen or the output window is scaled (Windows display scaling is not 100 %, or a monitor mode that is not the native one).",
    },
    Step {
        title: "Mask at this size",
        pattern: Some("flat:255"),
        text: "The tube's phosphor mask has to be drawn with the screen's pixels. Below, what the look in force gets on this screen. If the mask is averaged, a preset with a coarser mask (the consumer TVs) or a higher-resolution screen shows it.",
    },
    Step {
        title: "Motion",
        pattern: Some("bar:8:4"),
        text: "A white bar crossing the picture. It should move at a steady speed, with no stutter and no tearing. A bar that judders means frames are being dropped or the refresh rate does not match: close other programs that use the GPU, and check the display's refresh rate in Windows.",
    },
    Step {
        title: "Summary",
        pattern: None,
        text: "What Phoxium found out about the screen. Done returns to the window list; the patterns stay available there (Test pattern).",
    },
];

/// What Phoxium knows about the screen, refreshed every frame while the check-up runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The refresh rate of the monitor the output is on, Hz.
    pub refresh_hz: Option<f64>,
    /// The output's size in pixels.
    pub output: (u32, u32),
    /// Host pixels per triad of the mask of the look in force (`placement::Readout::px_per_triad`).
    pub px_per_triad: Option<f64>,
    /// The host subpixel layout in force: `off`, `rgb` or `bgr`.
    pub host_subpixel: &'static str,
    /// Name of the look in force (the preset), if any.
    pub preset: Option<String>,
}

/// How the mask is drawn at `px_per_triad` host pixels per triad (`crt_model::mask::tier`): the tier and a sentence.
pub fn mask_verdict(px_per_triad: f64) -> (Tier, &'static str) {
    let t = tier(px_per_triad);
    (
        t,
        match t {
            Tier::A => "resolved: the shape of every element is drawn (6 pixels per triad or more)",
            Tier::B => "partly resolved: drawn as the area each pixel covers (3 to 6 pixels per triad)",
            Tier::C => {
                "averaged: too fine for this screen to show, only its mean light is drawn (under 3 pixels per triad)"
            }
        },
    )
}

/// The lines of facts under the text of step `step` (the summary lists them all).
pub fn lines(step: usize, f: &Facts) -> Vec<String> {
    let refresh = f.refresh_hz.map_or("not known".to_string(), |hz| format!("{hz:.2} Hz"));
    let output = format!("{} x {} pixels", f.output.0, f.output.1);
    let mask = f.px_per_triad.map_or("not known".to_string(), |p| {
        format!("{p:.2} pixels per triad, {}", mask_verdict(p).1)
    });
    let subpixel = match f.host_subpixel {
        "rgb" => "RGB (red, green, blue from left to right)",
        "bgr" => "BGR (blue, green, red from left to right)",
        _ => "Off (the mask is not laid on the screen's subpixels)",
    };
    let motion = f.refresh_hz.map_or("not known".to_string(), |hz| {
        format!(
            "the bar moves 4 pixels per frame: {:.0} pixels a second at {hz:.2} Hz",
            4.0 * hz
        )
    });
    match step {
        2 => vec![
            format!("Host subpixel layout in force: {subpixel}"),
            format!("Output: {output}"),
        ],
        3 => vec![format!("Output: {output}")],
        4 => vec![format!("Mask: {mask}")],
        5 => vec![format!("Refresh rate: {refresh}"), format!("Motion: {motion}")],
        6 => {
            let mut v = vec![
                format!("Output: {output}"),
                format!("Refresh rate: {refresh}"),
                format!("Host subpixel layout: {subpixel}"),
                format!("Mask of the look in force: {mask}"),
            ];
            if let Some(p) = &f.preset {
                v.insert(0, format!("Look in force: {p}"));
            }
            if f.refresh_hz.is_some_and(|hz| hz < 50.0) {
                v.push("The refresh rate is under 50 Hz: motion will not be smooth.".to_string());
            }
            v
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pattern of a step parses, the steps' texts are filled, and the last step is the summary without a card.
    #[test]
    fn the_steps_are_well_formed() {
        for s in &STEPS {
            assert!(!s.title.is_empty() && s.text.len() > 40, "{}", s.title);
            if let Some(p) = s.pattern {
                assert!(p.parse::<crate::patterns::Pattern>().is_ok(), "{p}");
            }
        }
        assert!(STEPS.last().is_some_and(|s| s.pattern.is_none()));
        assert!(STEPS[..STEPS.len() - 1].iter().all(|s| s.pattern.is_some()));
    }

    /// The mask verdict follows the tier limits (3 and 6 pixels per triad) and the lines carry the facts.
    #[test]
    fn the_verdict_and_the_lines_follow_the_facts() {
        assert_eq!(mask_verdict(7.0).0, Tier::A);
        assert_eq!(mask_verdict(4.0).0, Tier::B);
        assert_eq!(mask_verdict(2.2).0, Tier::C);
        assert!(mask_verdict(2.2).1.contains("averaged"));
        let f = Facts {
            refresh_hz: Some(59.94),
            output: (2542, 1355),
            px_per_triad: Some(1.93),
            host_subpixel: "bgr",
            preset: Some("Sony PVM-20M4U".into()),
        };
        let summary = lines(6, &f).join("\n");
        for want in ["Sony PVM-20M4U", "2542 x 1355", "59.94 Hz", "BGR", "1.93", "averaged"] {
            assert!(summary.contains(want), "{want} in {summary}");
        }
        assert!(
            lines(5, &f).join(" ").contains("240 pixels a second"),
            "4 px x 59.94 Hz"
        );
        assert!(lines(0, &f).is_empty(), "the black level step has no facts");
        // Unknown facts say so; a slow screen is flagged.
        let none = Facts::default();
        assert!(lines(4, &none)[0].contains("not known"));
        let slow = Facts {
            refresh_hz: Some(30.0),
            ..Facts::default()
        };
        assert!(lines(6, &slow).iter().any(|l| l.contains("under 50 Hz")));
    }
}
