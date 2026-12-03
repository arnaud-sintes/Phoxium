//! The card of the screen check-up (`crate::checkup`): a themed panel at the bottom of the output window while the
//! menu mode is on, over the test card the application shows behind it. It holds the step's title and text, the facts
//! Phoxium knows about the screen, and Back, Next (Done on the last step) and Leave buttons. The card is small and low
//! so that the pattern stays visible above it; nothing behind it is dimmed.
//!
//! Keys (handled by `super::Ui` before Dear ImGui sees them): Right, Down, Page Down, Enter and Space go on, Left, Up,
//! Page Up and Backspace go back, Esc leaves; a gamepad has A to go on, B to leave and the shoulders to move.

use dear_imgui_rs::{StyleVar, Ui as Frame, WindowFlags};

use crate::checkup::{self, Facts, STEPS};

use super::theme::{self, Fonts, METRICS, PALETTE};

/// Title of the card window (its ImGui id).
pub const TITLE: &str = "###phoxium_checkup";

/// What the user asked for on the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckupAction {
    /// The step before.
    Back,
    /// The step after (the last step's button is "Done": back to the window list).
    Next,
    /// Leave the check-up now.
    Leave,
}

/// What the card drew and what was asked.
#[derive(Debug, Default)]
pub struct CheckupResult {
    pub action: Option<CheckupAction>,
    /// The rectangles of the card and its buttons (`checkup:card`, `checkup:back`, `checkup:next`, `checkup:leave`).
    pub items: Vec<(String, [[f32; 2]; 2])>,
}

fn rect(ui: &Frame) -> [[f32; 2]; 2] {
    [ui.item_rect_min(), ui.item_rect_max()]
}

/// The card's size for a display of `display` px at scale `s`.
pub fn card_size(display: [f32; 2], s: f32) -> [f32; 2] {
    let margin = 24.0 * s;
    [
        (760.0 * s)
            .min(display[0] - 2.0 * margin)
            .max(320.0_f32.min(display[0])),
        (270.0 * s)
            .min(display[1] - 2.0 * margin)
            .max(200.0_f32.min(display[1])),
    ]
}

/// Draws the card for step `step` (clamped) with the screen's `facts`.
pub fn build(ui: &Frame, step: usize, facts: &Facts, fonts: &Fonts) -> CheckupResult {
    let mut r = CheckupResult::default();
    let s = theme::scale_of(ui);
    let display = ui.io().display_size();
    let size = card_size(display, s);
    let pos = [
        ((display[0] - size[0]) * 0.5).round(),
        (display[1] - size[1] - 24.0 * s).max(0.0).round(),
    ];
    let step = step.min(STEPS.len() - 1);
    let pad = ui.push_style_var(StyleVar::WindowPadding([20.0 * s, 14.0 * s]));
    ui.window(TITLE)
        .position(pos, dear_imgui_rs::Condition::Always)
        .size(size, dear_imgui_rs::Condition::Always)
        .bg_alpha(0.96)
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_SCROLLBAR
                | WindowFlags::NO_SCROLL_WITH_MOUSE
                | WindowFlags::NO_NAV_INPUTS,
        )
        .build(|| {
            let (wp, ws) = (ui.window_pos(), ui.window_size());
            r.items
                .push(("checkup:card".into(), [wp, [wp[0] + ws[0], wp[1] + ws[1]]]));
            theme::with_font(ui, fonts.body, METRICS.font_body, || {
                card(ui, step, facts, fonts, &mut r)
            });
        });
    pad.pop();
    r
}

fn card(ui: &Frame, step: usize, facts: &Facts, fonts: &Fonts, r: &mut CheckupResult) {
    let s = theme::scale_of(ui);
    let last = step + 1 == STEPS.len();
    theme::with_font(ui, fonts.strong, METRICS.font_small, || {
        ui.text_colored(
            PALETTE.accent,
            format!("SCREEN CHECK-UP    {} / {}", step + 1, STEPS.len()),
        );
    });
    theme::with_font(ui, fonts.strong, METRICS.font_display, || {
        ui.text_colored(PALETTE.text, STEPS[step].title);
    });
    let wrap = ui.push_text_wrap_pos(0.0);
    ui.text_colored(PALETTE.text_muted, STEPS[step].text);
    for line in checkup::lines(step, facts) {
        ui.text_colored(PALETTE.text, &line);
    }
    drop(wrap);
    // The buttons at the bottom of the card.
    let footer = ui.frame_height() + 10.0 * s;
    let y = ui.window_size()[1] - footer - 8.0 * s;
    if ui.cursor_pos()[1] < y {
        ui.set_cursor_pos([ui.cursor_pos()[0], y]);
    }
    let disabled = ui.begin_disabled_with_cond(step == 0);
    if theme::button(ui, "Back") {
        r.action = Some(CheckupAction::Back);
    }
    drop(disabled);
    r.items.push(("checkup:back".into(), rect(ui)));
    ui.same_line();
    if theme::button(ui, if last { "Done" } else { "Next" }) {
        r.action = Some(if last {
            CheckupAction::Leave
        } else {
            CheckupAction::Next
        });
    }
    r.items.push(("checkup:next".into(), rect(ui)));
    if !last {
        ui.same_line();
        if theme::button(ui, "Leave") {
            r.action = Some(CheckupAction::Leave);
        }
        r.items.push(("checkup:leave".into(), rect(ui)));
    }
    ui.same_line();
    ui.align_text_to_frame_padding();
    ui.text_colored(
        PALETTE.text_faint,
        "The patterns are shown without the CRT effect while this runs.",
    );
}
