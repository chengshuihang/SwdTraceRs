use super::*;
use egui::{text::LayoutJob, FontId, Pos2, Shape, TextFormat};

fn is_light() -> bool {
    pal().canvas.r() > 128
}

fn colors(tool: Tool, enabled: bool) -> (Color, Color, Color) {
    let rgb = |v: u32| Color::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    if is_light() {
        if !enabled {
            return (
                Color::from_gray(126),
                Color::from_gray(236),
                Color::from_gray(206),
            );
        }
        // Light fills with dark, high-contrast accent text and readable borders.
        let (fill, border) = match tool {
            Attach | Continue => (0xe3f4ea, 0x8ccaa6),
            Pause | Flash => (0xfdf1d6, 0xdcb870),
            Reset | Detach => (0xfbe5e6, 0xe0a0a4),
            Verify => (0xf0e8fc, 0xbfa5e6),
            Open | Scan => (0xe0effc, 0x94c4ec),
            Into | Over | Out => (0xe2f2fa, 0x96c8e2),
            _ => (0xf3f5f8, 0xc4ccd6),
        };
        return (tool.accent(), rgb(fill), rgb(border));
    }
    if !enabled {
        return (
            Color::from_gray(150),
            Color::from_gray(32),
            Color::from_gray(64),
        );
    }
    // Dark fills and bright foregrounds follow SwdTraceTheme's toolbar palette.
    let (fill, border) = match tool {
        Attach | Continue => (0x132d2b, 0x12624b),
        Pause | Flash => (0x302510, 0x74571d),
        Reset | Detach => (0x311921, 0x772738),
        Verify => (0x271e37, 0x594279),
        Open | Scan => (0x142445, 0x23518b),
        Into | Over | Out => (0x112635, 0x24516c),
        _ => (0x1c232c, 0x394553),
    };
    (tool.accent(), rgb(fill), rgb(border))
}

pub(super) fn button(ui: &mut Ui, tool: Tool, desk: &Desk, instruction: bool) -> bool {
    let enabled = desk.available(tool);
    let (fg, bg, border) = colors(tool, enabled);
    let mut job = LayoutJob::default();
    job.append(
        tool.label(),
        19.,
        TextFormat::simple(FontId::proportional(13.), fg),
    );
    let shortcut = tool.shortcut_text(ui.ctx());
    if tool.key().modifiers.is_none() || matches!(tool, Verify) {
        job.append(
            &shortcut,
            6.,
            TextFormat::simple(FontId::monospace(11.), fg.gamma_multiply(0.85)),
        );
    }
    let button = Button::new(job)
        .wrap_mode(egui::TextWrapMode::Extend)
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(4.);
    let r = ui.add_enabled(enabled, button);
    if r.hovered() || r.has_focus() {
        ui.painter().rect_stroke(
            r.rect,
            4.,
            Stroke::new(1.0_f32, fg),
            egui::StrokeKind::Inside,
        );
    }
    let origin = r.rect.left_center() + vec2(ui.spacing().button_padding.x, -7.);
    paint(
        ui.painter(),
        origin,
        tool,
        fg,
    );
    let hint = format!("{}   ·   {}", tool.hint(instruction), shortcut);
    let disabled = match tool {
        Verify => desk
            .verify_blocker()
            .map(|reason| format!("{hint}\n{reason}")),
        Reset if desk.traces.live => Some(format!("{hint}\n请先停止实时采样")),
        _ => None,
    };
    r.on_hover_text(&hint)
        .on_disabled_hover_text(disabled.unwrap_or(hint))
        .clicked()
}

// Logical 14 × 14 coordinates keep the Qt silhouettes sharp at fractional DPI.
fn paint(p: &egui::Painter, origin: Pos2, tool: Tool, color: Color) {
    let at = |x, y| origin + vec2(x, y);
    let stroke = Stroke::new(1.5_f32, color);
    let line = |points: &[(f32, f32)]| {
        p.add(Shape::line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let rect = |x, y, w, h| egui::Rect::from_min_size(at(x, y), vec2(w, h));
    match tool {
        Continue => {
            p.add(Shape::convex_polygon(
                vec![at(3., 1.5), at(12., 7.), at(3., 12.5)],
                color,
                Stroke::NONE,
            ));
        }
        Pause => {
            for x in [3., 8.5] {
                p.rect_filled(rect(x, 2., 2.6, 10.), 0.5, color);
            }
        }
        Attach => {
            p.circle_filled(at(7., 7.), 4., color);
        }
        Detach => {
            p.rect_filled(rect(2.5, 2.5, 9., 9.), 1., color);
        }
        Scan => {
            p.circle_stroke(at(5.7, 5.7), 4.1, stroke);
            line(&[(8.7, 8.7), (12.5, 12.5)]);
        }
        Open => {
            line(&[(7., 1.), (7., 8.)]);
            line(&[(4., 5.), (7., 8.), (10., 5.)]);
            line(&[(1.5, 8.), (1.5, 12.), (12.5, 12.), (12.5, 8.)]);
        }
        Into | Out => {
            line(&[(7., 1.5), (7., 9.)]);
            if tool == Into {
                line(&[(3.5, 5.5), (7., 9.), (10.5, 5.5)])
            } else {
                line(&[(3.5, 5.), (7., 1.5), (10.5, 5.)])
            }
            line(&[(2., 12.), (12., 12.)]);
        }
        Over => {
            line(&[
                (1.5, 8.),
                (2., 5.7),
                (3.5, 3.8),
                (5.5, 3.),
                (8., 3.),
                (10., 4.),
                (11.5, 6.),
                (11.5, 8.),
            ]);
            line(&[(8., 6.), (11.5, 8.), (13., 4.5)]);
            line(&[(2., 11.5), (12., 11.5)]);
        }
        Reset => {
            let arc: Vec<_> = (0..=20)
                .map(|i| {
                    let t = (38. + i as f32 * 14.3).to_radians();
                    at(7. + 5. * t.cos(), 7. - 5. * t.sin())
                })
                .collect();
            p.add(Shape::line(arc, stroke));
            line(&[(11., 0.8), (11., 4.4), (7.3, 4.4)]);
        }
        Verify => {
            p.circle_stroke(at(7., 7.), 5.8, stroke);
            line(&[(4., 7.), (6., 9.), (10., 5.)]);
        }
        Flash => {
            line(&[
                (8.5, 1.),
                (2.5, 8.),
                (6.5, 8.),
                (5.5, 13.),
                (11.5, 6.),
                (7.5, 6.),
                (8.5, 1.),
            ]);
        }
        Layout => {
            p.rect_stroke(
                rect(1., 1.5, 12., 11.),
                1.,
                stroke,
                egui::StrokeKind::Inside,
            );
            line(&[(5., 2.), (5., 12.)]);
            line(&[(5., 8.), (12., 8.)]);
        }
        Help => {
            p.circle_stroke(at(7., 7.), 5.8, stroke);
            line(&[
                (5., 5.),
                (6., 3.8),
                (8., 3.8),
                (9., 5.),
                (8.5, 6.5),
                (7., 7.5),
                (7., 8.2),
            ]);
            p.circle_filled(at(7., 10.3), 0.85, color);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        let lum = |c: Color| {
            let ch = |v: u8| {
                let s = v as f32 / 255.;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn disabled_controls_have_no_accent() {
        let _guard = theme::test_lock();
        theme::apply_appearance(&egui::Context::default(), theme::Appearance::Dark);
        assert_eq!(colors(Continue, true).0, pal().green);
        for &tool in TOOLS {
            let (text, fill, outline) = colors(tool, false);
            for c in [text, fill, outline] {
                assert_eq!(c.r(), c.g());
                assert_eq!(c.g(), c.b())
            }
        }
    }

    #[test]
    fn toolbar_buttons_are_legible_in_both_themes() {
        let _guard = theme::test_lock();
        let ctx = egui::Context::default();
        for mode in [theme::Appearance::Light, theme::Appearance::Dark] {
            theme::apply_appearance(&ctx, mode);
            for &tool in TOOLS {
                let (fg, bg, _border) = colors(tool, true);
                assert!(
                    contrast(fg, bg) >= 4.0,
                    "{mode:?} tool {tool:?} fg={fg:?} bg={bg:?} contrast too low"
                );
                let (dfg, dbg, _dborder) = colors(tool, false);
                assert!(contrast(dfg, dbg) >= 3.0, "{mode:?} disabled {tool:?} too faint");
            }
        }
        theme::apply_appearance(&ctx, theme::Appearance::Dark);
    }
}
