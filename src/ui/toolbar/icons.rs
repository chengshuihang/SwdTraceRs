use super::*;
use egui::{text::LayoutJob, FontId, Pos2, Shape, TextFormat};

fn colors(tool: Tool, enabled: bool) -> (Color, Color, Color) {
    if !enabled {
        return (
            Color::from_gray(160),
            Color::from_gray(32),
            Color::from_gray(72),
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
    let rgb = |v: u32| Color::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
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
        if enabled { fg } else { Color::from_gray(105) },
    );
    let hint = format!("{}   ·   {}", tool.hint(instruction), shortcut);
    let disabled = if matches!(tool, Verify) {
        desk.verify_blocker()
            .map(|reason| format!("{hint}\n{reason}"))
    } else {
        None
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
    #[test]
    fn disabled_controls_have_no_accent() {
        assert_eq!(colors(Continue, true).0, GREEN);
        for &tool in TOOLS {
            let (text, fill, outline) = colors(tool, false);
            for c in [text, fill, outline] {
                assert_eq!(c.r(), c.g());
                assert_eq!(c.g(), c.b())
            }
        }
    }
}
