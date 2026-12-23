//! DocBox's colors: high contrast on dark, made for easy reading. Text is
//! near white, secondary text is still bright (never egui's faded "weak"),
//! and everything clickable or editable has a visible outline.

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};

/// Secondary text: labels, hints, dates.
pub const SOFT: Color32 = Color32::from_rgb(200, 206, 214);
/// Something went wrong.
pub const RED: Color32 = Color32::from_rgb(255, 138, 122);
/// Something to look at.
pub const ORANGE: Color32 = Color32::from_rgb(255, 190, 92);

const TEXT: Color32 = Color32::from_rgb(244, 245, 247);

/// Secondary text.
pub fn soft(ui: &mut egui::Ui, text: impl Into<RichText>) -> egui::Response {
    ui.label(text.into().color(SOFT))
}

pub fn apply(ctx: &egui::Context) {
    // Always dark, whatever the Mac is set to: these colors are chosen for it.
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(16, 17, 20);
    v.window_fill = Color32::from_rgb(28, 30, 35);
    v.window_stroke = Stroke::new(1.5_f32, Color32::from_rgb(160, 166, 176));
    v.extreme_bg_color = Color32::BLACK;
    v.faint_bg_color = Color32::from_rgb(38, 41, 48);
    v.hyperlink_color = Color32::from_rgb(130, 196, 255);
    v.warn_fg_color = ORANGE;
    v.error_fg_color = RED;
    v.selection.bg_fill = Color32::from_rgb(0, 98, 190);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(112, 118, 128));
    let r = CornerRadius::same(4);
    let set = |s: &mut egui::style::WidgetVisuals, fill: Color32, line: Color32, text: Color32| {
        s.bg_fill = fill;
        s.weak_bg_fill = fill;
        s.bg_stroke = Stroke::new(1.0_f32, line);
        s.fg_stroke = Stroke::new(1.5_f32, text);
        s.corner_radius = r;
    };
    set(&mut w.inactive, Color32::from_rgb(58, 63, 74), Color32::from_rgb(150, 156, 168), TEXT);
    set(&mut w.hovered, Color32::from_rgb(78, 86, 102), Color32::WHITE, Color32::WHITE);
    set(&mut w.active, Color32::from_rgb(0, 98, 190), Color32::WHITE, Color32::WHITE);
    set(&mut w.open, Color32::from_rgb(70, 77, 92), Color32::from_rgb(200, 206, 214), Color32::WHITE);
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;
    /// WCAG contrast; 7 is the strictest level (AAA).
    fn contrast(a: Color32, b: Color32) -> f64 {
        let l = |c: Color32| {
            let f = |x: u8| { let x = x as f64 / 255.0; if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) } };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        };
        let (x, y) = (l(a).max(l(b)), l(a).min(l(b)));
        (x + 0.05) / (y + 0.05)
    }
    #[test]
    fn easy_to_read() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let v = ctx.style().visuals.clone();
        for bg in [v.panel_fill, v.window_fill, v.faint_bg_color] {
            for fg in [TEXT, SOFT, RED, ORANGE, v.hyperlink_color] {
                assert!(contrast(fg, bg) >= 6.0, "{fg:?} on {bg:?}: {:.1}", contrast(fg, bg));
            }
            assert!(contrast(SOFT, bg) >= 7.0);
        }
        assert!(contrast(TEXT, v.widgets.inactive.bg_fill) >= 7.0);
    }
}
