use super::*;
use egui::{pos2, vec2, Align2, FontId, Stroke};
use std::{
    io::{BufWriter, Write},
    time::Instant,
};

const COLORS: [Color; 6] = [
    BLUE,
    GREEN,
    AMBER,
    Color::from_rgb(186, 138, 253),
    RED,
    Color::from_rgb(103, 232, 249),
];
const HISTORY: usize = 12_000;
const FOLLOW: usize = 1200;

struct Sample {
    t: f64,
    values: Vec<f64>,
}

pub(super) struct Traces {
    ids: Vec<usize>,
    filter: String,
    interval: u32,
    pub live: bool,
    pub stale: bool,
    values: Vec<Vec<u8>>,
    start: Option<Instant>,
    samples: VecDeque<Sample>,
    view: Option<(f64, f64)>,
}

impl Default for Traces {
    fn default() -> Self {
        Self {
            ids: vec![],
            filter: String::new(),
            interval: 30,
            live: false,
            stale: true,
            values: vec![],
            start: None,
            samples: VecDeque::new(),
            view: None,
        }
    }
}

impl Traces {
    pub fn configure(&mut self, ids: Vec<usize>, live: bool, interval: u32) {
        if self.live && !live {
            self.stale = true;
        }
        if ids != self.ids {
            self.clear();
            self.values.clear();
            self.stale = true;
        }
        self.ids = ids;
        self.live = live;
        self.interval = interval;
    }
    fn clear(&mut self) {
        self.start = None;
        self.samples.clear();
        self.view = None;
    }
    pub fn push(&mut self, image: &Image, time: Instant, values: Vec<Vec<u8>>, running: bool) {
        if values.len() != self.ids.len() {
            return;
        }
        self.stale = false;
        if running && self.live {
            let t = time
                .duration_since(*self.start.get_or_insert(time))
                .as_secs_f64();
            let points = self
                .ids
                .iter()
                .zip(&values)
                .map(|(&i, v)| image.globals[i].numeric(v))
                .collect();
            if self.samples.len() >= HISTORY {
                self.samples.pop_front();
            }
            self.samples.push_back(Sample { t, values: points });
        }
        self.values = values;
    }
    fn export(&self, image: &Image, path: PathBuf) -> std::io::Result<()> {
        let mut file = BufWriter::new(std::fs::File::create(path)?);
        write!(file, "seconds")?;
        for &id in &self.ids {
            write!(file, ",\"{}\"", image.globals[id].name.replace('"', "\"\""))?
        }
        writeln!(file)?;
        for sample in &self.samples {
            write!(file, "{:.9}", sample.t)?;
            for v in &sample.values {
                write!(file, ",{v}")?
            }
            writeln!(file)?;
        }
        file.flush()
    }
    fn graph(&mut self, ui: &mut Ui) {
        let size = ui.available_size().max(vec2(140., 90.));
        let (resp, painter) = ui.allocate_painter(size, egui::Sense::click_and_drag());
        painter.rect_filled(resp.rect, 3., CANVAS);
        let rect = egui::Rect::from_min_max(
            resp.rect.min + vec2(84., 11.),
            resp.rect.max - vec2(18., 26.),
        );
        let text = |p, align, s: String, c| {
            painter.text(p, align, s, FontId::monospace(11.), c);
        };
        let Some(newest) = self.samples.back() else {
            text(
                rect.center(),
                Align2::CENTER_CENTER,
                "选择全局变量并开始采样".into(),
                MUTED,
            );
            return;
        };
        let oldest = self.samples[0].t;
        let follow_start = self.samples[self.samples.len().saturating_sub(FOLLOW)].t;
        let (mut left, mut span) = self
            .view
            .unwrap_or((follow_start, (newest.t - follow_start).max(0.001)));
        if resp.double_clicked() {
            self.view = None;
            ui.ctx().request_repaint()
        } else {
            if let Some(cursor) = resp.hover_pos().filter(|p| rect.contains(*p)) {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0. {
                    let next = (span * (-scroll as f64 * 0.008).exp())
                        .clamp(0.0001, (newest.t - oldest).max(0.001));
                    left += (span - next) * ((cursor.x - rect.left()) / rect.width()) as f64;
                    span = next;
                    self.view = Some((left, span));
                }
            }
            if resp.dragged() {
                left -= ui.input(|i| i.pointer.delta().x) as f64 * span / rect.width() as f64;
                self.view = Some((left, span));
            }
        }
        left = left.clamp(oldest, (newest.t - span).max(oldest));
        let right = left + span;
        let begin = self
            .samples
            .partition_point(|s| s.t < left)
            .saturating_sub(1);
        let end = (self.samples.partition_point(|s| s.t <= right) + 1).min(self.samples.len());
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for row in self.samples.range(begin..end) {
            for &v in &row.values {
                if v.is_finite() {
                    lo = lo.min(v);
                    hi = hi.max(v)
                }
            }
        }
        if !lo.is_finite() {
            text(
                rect.center(),
                Align2::CENTER_CENTER,
                "暂无有效样点".into(),
                MUTED,
            );
            return;
        }
        let pad = ((hi - lo) * 0.06).max(hi.abs() * 1e-6).max(1e-9);
        lo -= pad;
        hi += pad;
        let grid = Stroke::new(1.0_f32, Color::from_rgb(35, 43, 53));
        let x = |t: f64| rect.left() + ((t - left) / span) as f32 * rect.width();
        let y = |v: f64| rect.bottom() - ((v - lo) / (hi - lo)) as f32 * rect.height();
        for n in 0..=4 {
            let a = n as f64 / 4.;
            let v = lo + (hi - lo) * a;
            painter.line_segment([pos2(rect.left(), y(v)), pos2(rect.right(), y(v))], grid);
            let label = if v.abs() >= 1e5 || (v != 0. && v.abs() < 0.001) {
                format!("{v:.2e}")
            } else {
                format!("{v:.3}")
            };
            text(
                pos2(rect.left() - 7., y(v)),
                Align2::RIGHT_CENTER,
                label,
                MUTED,
            );
        }
        let ticks = (rect.width() / 95.).clamp(1., 10.) as usize;
        for n in 0..=ticks {
            let t = left + span * n as f64 / ticks as f64;
            painter.line_segment([pos2(x(t), rect.top()), pos2(x(t), rect.bottom())], grid);
            let align = if n == ticks {
                Align2::RIGHT_TOP
            } else {
                Align2::LEFT_TOP
            };
            text(
                pos2(x(t), rect.bottom() + 5.),
                align,
                format!("{t:.3}s"),
                MUTED,
            );
        }
        let plot = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        for (channel, &color) in COLORS.iter().enumerate().take(self.ids.len()) {
            let mut points = Vec::new();
            let stroke = Stroke::new(1.6_f32, color);
            for row in self.samples.range(begin..end) {
                let v = row.values[channel];
                if v.is_finite() {
                    points.push(pos2(x(row.t), y(v)))
                } else if !points.is_empty() {
                    plot.add(egui::Shape::line(std::mem::take(&mut points), stroke));
                }
            }
            if points.len() == 1 {
                plot.circle_filled(points[0], 2., color);
            } else if !points.is_empty() {
                plot.add(egui::Shape::line(points, stroke));
            }
        }
        if let Some(cursor) = resp.hover_pos().filter(|p| rect.contains(*p)) {
            let t = left + span * ((cursor.x - rect.left()) / rect.width()) as f64;
            let i = self
                .samples
                .partition_point(|s| s.t < t)
                .min(self.samples.len() - 1);
            let row = if i > 0 && t - self.samples[i - 1].t < self.samples[i].t - t {
                &self.samples[i - 1]
            } else {
                &self.samples[i]
            };
            let px = x(row.t);
            plot.line_segment(
                [pos2(px, rect.top()), pos2(px, rect.bottom())],
                Stroke::new(1.0_f32, MUTED),
            );
            resp.on_hover_ui(|ui| {
                ui.monospace(format!("{:.6} s", row.t));
                for (i, v) in row.values.iter().enumerate() {
                    ui.colored_label(COLORS[i], format!("CH{}   {v}", i + 1));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_order_is_part_of_trace_identity() {
        let mut traces = Traces::default();
        traces.configure(vec![1, 3], true, 20);
        traces.samples.push_back(Sample {
            t: 0.,
            values: vec![1., 3.],
        });
        traces.values = vec![vec![1], vec![3]];
        traces.configure(vec![1, 3], false, 20);
        assert_eq!(traces.samples.len(), 1);
        traces.configure(vec![3, 1], false, 20);
        assert!(traces.samples.is_empty() && traces.values.is_empty());
        assert!(traces.stale);
    }
}

impl Desk {
    pub(super) fn globals(&mut self, ui: &mut Ui) {
        let Some(img) = self.image.clone() else {
            ui.weak("加载 ELF 后显示全局标量。");
            return;
        };
        let ready = self.connected() && !self.busy && !self.traces.live;
        let t = &mut self.traces;
        ui.add(egui::TextEdit::singleline(&mut t.filter).hint_text("变量名或地址"));
        ui.weak(format!(
            "{} 个标量   ·   已选 {}/6   ·   停止采样后可更换通道",
            img.globals.len(),
            t.ids.len()
        ));
        let filter = t.filter.to_lowercase();
        let ids: Vec<_> = img
            .globals
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                (filter.is_empty()
                    || g.name.to_lowercase().contains(&filter)
                    || format!("0x{:08x}", g.address).contains(&filter))
                .then_some(i)
            })
            .collect();
        let mut change = None;
        ScrollArea::both()
            .id_salt("globals")
            .show_rows(ui, 21., ids.len(), |ui, range| {
                for &i in &ids[range] {
                    let g = &img.globals[i];
                    let index = t.ids.iter().position(|v| *v == i);
                    let mut checked = index.is_some();
                    ui.horizontal(|ui| {
                        let toggle = egui::Checkbox::new(&mut checked, "");
                        if ui
                            .add_enabled(
                                ready
                                    && self.target.sampleable(g)
                                    && (index.is_some() || t.ids.len() < 6),
                                toggle,
                            )
                            .on_disabled_hover_text(if !self.target.sampleable(g) {
                                "只能采样所选芯片的可读 RAM 标量"
                            } else if t.live {
                                "请先停止采样"
                            } else if t.ids.len() >= 6 {
                                "最多选择 6 个通道"
                            } else {
                                "请先连接目标并等待当前操作完成"
                            })
                            .changed()
                        {
                            let mut next = t.ids.clone();
                            if checked {
                                next.push(i)
                            } else {
                                next.retain(|&n| n != i)
                            }
                            change = Some(Command::Watch(next, false, t.interval));
                        }
                        ui.colored_label(index.map(|j| COLORS[j]).unwrap_or(MUTED), &g.name)
                            .on_hover_text(format!(
                                "{}   0x{:08X}   {} B",
                                g.ty, g.address, g.width
                            ));
                        if let Some(v) = index.and_then(|j| t.values.get(j)) {
                            ui.monospace(g.display(v));
                            if t.stale {
                                ui.colored_label(AMBER, "旧");
                            }
                        } else {
                            ui.weak(format!("0x{:08X}", g.address));
                        }
                    });
                }
            });
        if let Some(cmd) = change {
            self.submit(cmd)
        }
    }

    pub(super) fn plot(&mut self, ui: &mut Ui) {
        let Some(image) = self.image.clone() else {
            ui.weak("打开 ELF 并热附着后，从全局变量面板选择通道。");
            return;
        };
        let connected = self.connected();
        let t = &mut self.traces;
        let mut cmd = None;
        let mut result = None;
        ui.horizontal_wrapped(|ui| {
            let label = if t.live {
                "停止采样"
            } else {
                "开始采样"
            };
            if ui
                .add_enabled(
                    !self.busy && connected && !t.ids.is_empty(),
                    Button::new(label),
                )
                .clicked()
            {
                cmd = Some(Command::Watch(t.ids.clone(), !t.live, t.interval))
            }
            ui.add_enabled(
                !t.live,
                egui::DragValue::new(&mut t.interval)
                    .range(1..=5000)
                    .suffix(" ms"),
            );
            if ui.button("跟随").clicked() {
                t.view = None
            }
            if ui.button("清空").clicked() {
                t.clear()
            }
            if ui
                .add_enabled(!t.samples.is_empty(), Button::new("导出 CSV"))
                .clicked()
            {
                if let Some(path) = FileDialog::new().set_file_name("SwdTrace.csv").save_file() {
                    result = Some(t.export(&image, path))
                }
            }
            ui.weak(format!(
                "{} 点   滚轮缩放 · 拖动平移 · 双击跟随",
                t.samples.len()
            ));
        });
        ui.horizontal_wrapped(|ui| {
            for (i, &id) in t.ids.iter().enumerate() {
                let g = &image.globals[id];
                let v = t
                    .values
                    .get(i)
                    .map(|b| g.display(b))
                    .unwrap_or_else(|| "—".into());
                ui.colored_label(
                    COLORS[i],
                    format!(
                        "CH{}  {}  {}{}",
                        i + 1,
                        g.name,
                        v,
                        if t.stale { " (旧)" } else { "" }
                    ),
                );
            }
        });
        t.graph(ui);
        if let Some(cmd) = cmd {
            self.submit(cmd)
        }
        if let Some(r) = result {
            match r {
                Ok(()) => self.note(GREEN, "已保存 CSV"),
                Err(e) => self.note(RED, e.to_string()),
            }
        }
    }
}
