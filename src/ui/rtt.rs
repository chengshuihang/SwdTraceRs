use super::*;
use std::collections::{BTreeMap, VecDeque};

const MAX_LINES: usize = 5000;
const MAX_LINE_BYTES: usize = 4096;
const MAX_RAW: usize = 32 * 1024;

#[derive(Default)]
struct ChannelLog {
    pending: Vec<u8>,
    lines: VecDeque<String>,
    raw: VecDeque<u8>,
    base: u64,
    dropped: u64,
    total: u64,
}

impl ChannelLog {
    fn push(&mut self, data: &[u8]) {
        self.total += data.len() as u64;
        for &b in data {
            if self.raw.len() >= MAX_RAW {
                self.raw.pop_front();
                self.base += 1;
            }
            self.raw.push_back(b);
            if b == b'\n' {
                self.flush_line();
            } else {
                if self.pending.len() >= MAX_LINE_BYTES {
                    self.flush_line();
                }
                self.pending.push(b);
            }
        }
    }

    fn flush_line(&mut self) {
        let mut bytes = std::mem::take(&mut self.pending);
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let line = String::from_utf8_lossy(&bytes).into_owned();
        if self.lines.len() >= MAX_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
    }

    fn clear(&mut self) {
        self.pending.clear();
        self.lines.clear();
        self.raw.clear();
        self.base = 0;
        self.dropped = 0;
        self.total = 0;
    }

    fn rows(&self) -> usize {
        self.lines.len() + usize::from(!self.pending.is_empty())
    }

    fn export(&self) -> String {
        let rows = self.rows();
        self.export_range(0, rows.saturating_sub(1))
    }

    // Inclusive row range [lo, hi] over completed lines plus the trailing partial line.
    fn line_at(&self, index: usize) -> String {
        match self.lines.get(index) {
            Some(line) => line.clone(),
            None if !self.pending.is_empty() => String::from_utf8_lossy(&self.pending).into_owned(),
            None => String::new(),
        }
    }

    fn export_range(&self, lo: usize, hi: usize) -> String {
        let rows = self.rows();
        if rows == 0 || lo > hi || lo >= rows {
            return String::new();
        }
        let hi = hi.min(rows - 1);
        (lo..=hi)
            .map(|i| self.line_at(i))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

fn level_color(level: LogLevel) -> Color {
    match level {
        LogLevel::Error => pal().red,
        LogLevel::Warn => pal().amber,
        LogLevel::Info => pal().green,
        LogLevel::Debug => pal().blue,
    }
}

// Color the row from a leading level tag such as `[5003][W][TCP]` or `[INFO] ...`.
// Only the first three bracket groups near the start are inspected so tags inside
// message bodies do not cause false positives. RTT itself carries plain bytes; this
// colors the text on the host side without requiring firmware changes.
fn log_level(text: &str) -> Option<LogLevel> {
    let head = &text[..text.len().min(96)];
    let mut rest = head;
    for _ in 0..3 {
        let open = rest.find('[')?;
        let after_open = &rest[open + 1..];
        let close = after_open.find(']')?;
        let tag = after_open[..close].trim();
        if tag.len() <= 8 {
            if matches!(tag, "E" | "F") {
                return Some(LogLevel::Error);
            }
            if matches!(tag, "W") {
                return Some(LogLevel::Warn);
            }
            if matches!(tag, "I") {
                return Some(LogLevel::Info);
            }
            if matches!(tag, "D") {
                return Some(LogLevel::Debug);
            }
            match tag.to_ascii_uppercase().as_str() {
                "ERROR" | "ERR" | "FATAL" | "FTL" | "CRIT" => return Some(LogLevel::Error),
                "WARN" | "WRN" | "WARNING" => return Some(LogLevel::Warn),
                "INFO" | "INF" | "NOTICE" => return Some(LogLevel::Info),
                "DEBUG" | "DBG" | "TRACE" | "VERB" => return Some(LogLevel::Debug),
                _ => {}
            }
        }
        rest = &after_open[close + 1..];
    }
    None
}

fn hex_row(log: &ChannelLog, r: usize) -> String {
    let start = r * 16;
    let end = (start + 16).min(log.raw.len());
    let mut hex = String::with_capacity(47);
    let mut ascii = String::with_capacity(16);
    for i in start..end {
        if i > start {
            hex.push(' ');
        }
        let b = log.raw[i];
        hex.push_str(&format!("{b:02X}"));
        ascii.push(if b.is_ascii_graphic() { b as char } else { '.' });
    }
    format!("{:08X}  {hex:<47}  {ascii}", log.base + start as u64)
}

fn hex_export_range(log: &ChannelLog, lo: usize, hi: usize) -> String {
    let rows = log.raw.len().div_ceil(16);
    if rows == 0 || lo > hi || lo >= rows {
        return String::new();
    }
    let hi = hi.min(rows - 1);
    (lo..=hi)
        .map(|r| hex_row(log, r))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

// Ordered (lo, hi) inclusive selection clamped to row count.
fn norm_selection(anchor: usize, head: usize, rows: usize) -> Option<(usize, usize)> {
    if rows == 0 {
        return None;
    }
    let last = rows - 1;
    Some((anchor.min(head).min(last), anchor.max(head).min(last)))
}

// Edge auto-scroll while drag-selecting: returns the next vertical scroll offset.
fn edge_scroll(
    pointer_y: f32,
    view: egui::Rect,
    scroll_y: f32,
    max_scroll: f32,
    row_h: f32,
    rows: usize,
) -> Option<f32> {
    if rows == 0 || view.height() <= 0. || pointer_y <= 0. {
        return None;
    }
    let margin = 26.;
    let step_for = |over: f32| (over * 0.5).clamp(row_h * 0.5, row_h * 6.);
    if pointer_y < view.top() + margin {
        let over = (view.top() + margin - pointer_y).max(1.);
        Some((scroll_y - step_for(over)).clamp(0., max_scroll))
    } else if pointer_y > view.bottom() - margin {
        let over = (pointer_y - (view.bottom() - margin)).max(1.);
        Some((scroll_y + step_for(over)).clamp(0., max_scroll))
    } else {
        None
    }
}

// Row under the pointer given the current scroll offset (clamped to the visible edge).
fn row_at_pointer(
    pointer_y: f32,
    view_top: f32,
    view_height: f32,
    offset_y: f32,
    row_h: f32,
    rows: usize,
) -> usize {
    if rows == 0 || row_h <= 0. {
        return 0;
    }
    let local = (pointer_y - view_top).clamp(0., (view_height - row_h).max(0.));
    (((offset_y + local) / row_h).floor() as usize).min(rows - 1)
}

pub(super) struct Panel {
    attached: bool,
    ptr: u64,
    up: Vec<RttChannelInfo>,
    down: Vec<RttChannelInfo>,
    selected_up: usize,
    selected_down: usize,
    address: String,
    follow: bool,
    hex: bool,
    level_colors: bool,
    max_scroll_y: f32,
    error: String,
    logs: BTreeMap<usize, ChannelLog>,
    down_input: String,
    sel_anchor: Option<usize>,
    sel_head: Option<usize>,
    selecting: bool,
    sel_key: (usize, bool),
    scroll_view: egui::Rect,
    scroll_y: f32,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            attached: false,
            ptr: 0,
            up: Vec::new(),
            down: Vec::new(),
            selected_up: 0,
            selected_down: 0,
            address: String::new(),
            follow: true,
            hex: false,
            level_colors: true,
            max_scroll_y: 0.,
            error: String::new(),
            logs: BTreeMap::new(),
            down_input: String::new(),
            sel_anchor: None,
            sel_head: None,
            selecting: false,
            sel_key: (usize::MAX, false),
            scroll_view: egui::Rect::NOTHING,
            scroll_y: 0.,
        }
    }
}

impl Panel {
    pub(super) fn reset_session(&mut self) {
        self.on_detached();
    }

    pub(super) fn on_attached(
        &mut self,
        ptr: u64,
        up: Vec<RttChannelInfo>,
        down: Vec<RttChannelInfo>,
    ) {
        self.attached = true;
        self.ptr = ptr;
        self.up = up;
        self.down = down;
        self.selected_up = 0;
        self.selected_down = 0;
        self.error.clear();
        self.logs.clear();
        self.clear_selection();
    }

    pub(super) fn on_detached(&mut self) {
        self.attached = false;
        self.ptr = 0;
        self.up.clear();
        self.down.clear();
        self.selected_up = 0;
        self.selected_down = 0;
    }

    pub(super) fn set_error(&mut self, msg: String) {
        self.error = msg;
    }

    pub(super) fn push(&mut self, channel: usize, data: &[u8]) {
        self.logs.entry(channel).or_default().push(data);
    }

    fn clear_selection(&mut self) {
        self.sel_anchor = None;
        self.sel_head = None;
        self.selecting = false;
    }
}

fn parse_hex(text: &str) -> Option<u64> {
    let text = text.trim();
    let s = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u64::from_str_radix(s, 16).ok()
}

fn channel_label(c: &RttChannelInfo) -> String {
    let name = c.name.as_deref().unwrap_or("未命名");
    format!("#{}  {name}  ({} B)", c.number, c.size)
}

fn paint_log_row(
    ui: &mut Ui,
    painter: &egui::Painter,
    row: usize,
    text: &str,
    row_h: f32,
    char_w: f32,
    sel: Option<(usize, usize)>,
    text_color: Color,
    sel_bg: Color,
    font: &egui::FontId,
    level_colors: bool,
    new_anchor: &mut Option<usize>,
    clicked_row: &mut bool,
) {
    let text_color = if level_colors {
        log_level(text)
            .map(level_color)
            .unwrap_or(text_color)
    } else {
        text_color
    };
    let width = (text.chars().count() as f32 * char_w + 16.).max(ui.clip_rect().width());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::hover());
    let resp = ui.interact(
        rect,
        ui.id().with(("rtt-log-row", row)),
        egui::Sense::click_and_drag(),
    );
    if resp.drag_started() {
        *new_anchor = Some(row);
    } else if resp.clicked() {
        *clicked_row = true;
    }
    let selected = sel.is_some_and(|(lo, hi)| row >= lo && row <= hi);
    if selected {
        let clip = ui.clip_rect();
        let band = egui::Rect::from_min_max(
            egui::pos2(clip.left(), rect.top()),
            egui::pos2(clip.right(), rect.bottom()),
        );
        painter.rect_filled(band, 0., sel_bg);
    }
    let text_painter = painter.with_clip_rect(ui.clip_rect());
    text_painter.text(
        egui::pos2(rect.left() + 2., rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font.clone(),
        text_color,
    );
    resp.on_hover_cursor(egui::CursorIcon::Text);
}

impl Desk {
    pub(super) fn rtt_panel(&mut self, ui: &mut Ui) {
        let connected = self.connected();
        let busy = self.busy;
        let blocked = busy || self.confirmation.is_some() || self.toolbar.help_open();
        let probes_empty = self.probes.is_empty();
        let probe = self.probes.get(self.selected).cloned();
        let chip = self.chip.trim().to_owned();
        let speed = self.speed;
        let elf_rtt = self.image.as_ref().and_then(|img| img.rtt);
        let panel = &mut self.rtt;
        let mut command = None;
        let mut start: Option<Option<u64>> = None;

        ui.horizontal_wrapped(|ui| {
            ui.label("控制块地址");
            let addr = ui.add_enabled(
                !panel.attached,
                egui::TextEdit::singleline(&mut panel.address)
                    .desired_width(105.)
                    .hint_text("留空自动")
                    .return_key(None::<egui::KeyboardShortcut>),
            );
            let addr_enter = addr.has_focus()
                && !ime_committing(ui)
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if let Some(at) = elf_rtt {
                ui.weak(format!("ELF _SEGGER_RTT @ 0x{at:08X}"))
                    .on_hover_text("导入的 ELF 中找到 RTT 控制块符号，地址留空时优先使用");
            }
            let can_start = !blocked && !panel.attached && !chip.is_empty();
            let start_clicked = ui
                .add_enabled(can_start, Button::new("启动 RTT"))
                .on_hover_text(if connected {
                    "附加目标 RAM 中的 SEGGER RTT 控制块，目标可运行或暂停"
                } else if probes_empty {
                    "扫描探针并自动热附着当前所选探针/芯片，再启动 RTT（不复位、不暂停目标）"
                } else {
                    "自动热附着当前所选探针/芯片并启动 RTT（不复位、不暂停目标）"
                })
                .on_disabled_hover_text(if chip.is_empty() {
                    "请先在工具栏选择目标芯片"
                } else if panel.attached {
                    "已启动，可先分离"
                } else {
                    "请等待当前操作完成"
                })
                .clicked();
            if start_clicked || (addr_enter && can_start) {
                let text = panel.address.trim();
                let parsed = if text.is_empty() {
                    Ok(None)
                } else {
                    parse_hex(text)
                        .map(Some)
                        .ok_or("地址格式无效，请输入十六进制地址")
                };
                match parsed {
                    Ok(at) => {
                        panel.error.clear();
                        panel.follow = true;
                        start = Some(at);
                    }
                    Err(msg) => panel.error = msg.into(),
                }
            }
            if ui
                .add_enabled(panel.attached && !blocked, Button::new("分离"))
                .clicked()
            {
                command = Some(Command::RttDetach);
            }
            if panel.attached {
                ui.colored_label(pal().green, format!("已附加 @ 0x{:08X}", panel.ptr));
            } else {
                ui.weak("未附加");
            }
            if busy {
                ui.spinner();
            }
        });

        if !panel.error.is_empty() {
            ui.colored_label(pal().red, &panel.error);
        }

        if panel.attached {
            let ups = panel.up.clone();
            let downs = panel.down.clone();
            ui.horizontal_wrapped(|ui| {
                ui.label("上行通道");
                let selected = ups
                    .get(panel.selected_up)
                    .map(channel_label)
                    .unwrap_or_else(|| "无".into());
                ComboBox::from_id_salt("rtt-up-channel")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (i, c) in ups.iter().enumerate() {
                            ui.selectable_value(&mut panel.selected_up, i, channel_label(c));
                        }
                    });
                ui.checkbox(&mut panel.follow, "自动滚动")
                    .on_hover_text("贴底时自动跟随最新日志；向上滚离底部暂停跟随，向下滚回底部恢复跟随");
                ui.checkbox(&mut panel.hex, "HEX");
                ui.checkbox(&mut panel.level_colors, "级别配色")
                    .on_hover_text("按日志前缀的级别标签染色（如 [E] 错误红、[W] 警告琥珀、[I] 信息绿、[D] 调试蓝），无需修改固件");
                if ui.button("清空").clicked() {
                    if let Some(ch) = ups.get(panel.selected_up).map(|c| c.number) {
                        if let Some(log) = panel.logs.get_mut(&ch) {
                            log.clear();
                        }
                    }
                    panel.clear_selection();
                    panel.scroll_y = 0.;
                }
                if ui
                    .add_enabled(!ups.is_empty(), Button::new("保存…"))
                    .on_hover_text("保存当前通道的文本日志")
                    .clicked()
                {
                    if let Some(ch) = ups.get(panel.selected_up).map(|c| c.number) {
                        let name = format!("rtt{ch}.log");
                        if let Some(path) = FileDialog::new().set_file_name(name).save_file() {
                            let content = panel
                                .logs
                                .get(&ch)
                                .map(ChannelLog::export)
                                .unwrap_or_default();
                            if let Err(e) = std::fs::write(&path, content) {
                                panel.error = format!("保存失败：{e}");
                            }
                        }
                    }
                }
            });

            if !downs.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("下行通道");
                    let selected = downs
                        .get(panel.selected_down)
                        .map(channel_label)
                        .unwrap_or_else(|| "无".into());
                    ComboBox::from_id_salt("rtt-down-channel")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (i, c) in downs.iter().enumerate() {
                                ui.selectable_value(
                                    &mut panel.selected_down,
                                    i,
                                    channel_label(c),
                                );
                            }
                        });
                    let input = ui.add(
                        egui::TextEdit::singleline(&mut panel.down_input)
                            .desired_width(220.)
                            .hint_text("发送到目标的文本，自动追加换行")
                            .return_key(None::<egui::KeyboardShortcut>),
                    );
                    let enter = input.has_focus()
                        && !ime_committing(ui)
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(connected && !blocked, Button::new("发送"))
                        .clicked()
                        || (enter && connected && !blocked)
                    {
                        if let Some(c) = downs.get(panel.selected_down) {
                            let mut data = panel.down_input.as_bytes().to_vec();
                            data.push(b'\n');
                            panel.down_input.clear();
                            panel.follow = true;
                            command = Some(Command::RttSend(c.number, data));
                        }
                    }
                });
            }
        }

        let current = panel.up.get(panel.selected_up).map(|c| c.number);
        if let Some(ch) = current {
            if panel.sel_key != (ch, panel.hex) {
                panel.sel_key = (ch, panel.hex);
                panel.clear_selection();
            }
            let mut copy_action: Option<String> = None;
            let mut clear_sel = false;
            if let Some(log) = panel.logs.get(&ch) {
                let hex_mode = panel.hex;
                let text_rows = log.rows();
                let hex_rows = log.raw.len().div_ceil(16);
                let total_rows = if hex_mode { hex_rows } else { text_rows };
                let sel = panel
                    .sel_anchor
                    .zip(panel.sel_head)
                    .and_then(|(a, b)| norm_selection(a, b, total_rows));
                let has_sel = sel.is_some();
                ui.horizontal_wrapped(|ui| {
                    ui.weak(format!(
                        "通道 #{ch} · {} 行 · {} 字节",
                        log.lines.len(),
                        log.total
                    ));
                    if log.dropped > 0 {
                        ui.colored_label(pal().amber, format!("已丢弃 {} 行早期日志", log.dropped));
                    }
                    if let Some((lo, hi)) = sel {
                        ui.colored_label(pal().blue, format!("已选第 {}–{} 行", lo + 1, hi + 1));
                    }
                    if ui
                        .add_enabled(has_sel, Button::new("复制选中"))
                        .on_hover_text("复制选中的行到剪贴板（也可按 Ctrl+C）")
                        .clicked()
                    {
                        if let Some((lo, hi)) = sel {
                            copy_action = Some(if hex_mode {
                                hex_export_range(log, lo, hi)
                            } else {
                                log.export_range(lo, hi)
                            });
                        }
                    }
                    if ui
                        .add_enabled(total_rows > 0, Button::new("复制全部"))
                        .on_hover_text("复制当前通道保留的全部日志到剪贴板（也可在日志区按 Ctrl+A 后 Ctrl+C）")
                        .clicked()
                    {
                        copy_action = Some(if hex_mode {
                            hex_export_range(log, 0, total_rows.saturating_sub(1))
                        } else {
                            log.export()
                        });
                    }
                    if has_sel && ui.small_button("取消选择").clicked() {
                        clear_sel = true;
                    }
                });
                if panel.scroll_view.width() > 0. && total_rows > 0 {
                    ui.weak(
                        "按住左键跨行拖选，拖到上/下边缘自动滚动；向上滚离底部暂停跟随，向下滚回底部恢复跟随；Ctrl+A 全选，Ctrl+C 复制",
                    );
                }
            }
            if clear_sel {
                panel.clear_selection();
            }

            // Selection follows mode/rows and handles Ctrl+A / Ctrl+C while pointer is over the log.
            let pointer_pos = ui.input(|i| i.pointer.latest_pos());
            let in_view = pointer_pos
                .is_some_and(|p| panel.scroll_view.width() > 0. && panel.scroll_view.contains(p));
            let rows_now = panel.logs.get(&ch).map(|log| {
                if panel.hex {
                    log.raw.len().div_ceil(16)
                } else {
                    log.rows()
                }
            }).unwrap_or(0);
            if in_view && !ui.ctx().wants_keyboard_input() {
                let (ctrl_c, ctrl_a) = ui.input(|i| {
                    let cmd = i.modifiers.command && !i.modifiers.shift && !i.modifiers.alt;
                    (
                        cmd && i.key_pressed(egui::Key::C),
                        cmd && i.key_pressed(egui::Key::A),
                    )
                });
                if ctrl_a && rows_now > 0 {
                    panel.sel_anchor = Some(0);
                    panel.sel_head = Some(rows_now - 1);
                }
                if ctrl_c {
                    if let Some(log) = panel.logs.get(&ch) {
                        let range = panel
                            .sel_anchor
                            .zip(panel.sel_head)
                            .and_then(|(a, b)| norm_selection(a, b, rows_now));
                        if let Some((lo, hi)) = range {
                            copy_action = Some(if panel.hex {
                                hex_export_range(log, lo, hi)
                            } else {
                                log.export_range(lo, hi)
                            });
                        } else if rows_now > 0 {
                            copy_action = Some(if panel.hex {
                                hex_export_range(log, 0, rows_now - 1)
                            } else {
                                log.export()
                            });
                        }
                    }
                }
            }

            let mouse_up = ui.input(|i| !i.pointer.button_down(egui::PointerButton::Primary));
            let follow = panel.follow;
            let hex_mode = panel.hex;
            let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
            let mut auto_offset: Option<f32> = None;
            if let Some(log) = panel.logs.get(&ch) {
                let total_rows = if hex_mode {
                    log.raw.len().div_ceil(16)
                } else {
                    log.rows()
                };
                let max_scroll = panel.max_scroll_y;
                if panel.selecting {
                    if let Some(pos) = pointer_pos {
                        if let Some(next_y) = edge_scroll(
                            pos.y,
                            panel.scroll_view,
                            panel.scroll_y,
                            max_scroll,
                            row_height,
                            total_rows,
                        ) {
                            auto_offset = Some(next_y);
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
                        }
                    }
                }
            }
            let sel_range = panel
                .sel_anchor
                .zip(panel.sel_head)
                .and_then(|(a, b)| norm_selection(a, b, rows_now));
            let text_color = ui.visuals().text_color();
            let sel_bg = ui.visuals().selection.bg_fill;
            let font = egui::FontId::monospace(13.);
            let char_width = ui.fonts(|f| f.glyph_width(&font, 'M'));
            let mut new_anchor: Option<usize> = None;
            let mut clicked_row = false;

            if let Some(log) = panel.logs.get(&ch) {
                // While drag-selecting, suspend stick_to_bottom so edge_scroll's offset
                // is not overwritten by egui's sticky-bottom logic (scroll_stuck_to_end
                // is only cleared by egui's own input scrolling, not by offset setters).
                // On release (selecting=false), stick_to_bottom(follow) resumes ONLY if
                // the current offset is at the bottom: upward drag-selecting stays where
                // it ended, downward drag-selecting to the bottom stays pinned.
                let mut scroll = ScrollArea::both()
                    .auto_shrink([false, false])
                    .stick_to_bottom(follow && !panel.selecting);
                if let Some(y) = auto_offset {
                    scroll = scroll.vertical_scroll_offset(y);
                }
                let level_colors = panel.level_colors && !panel.hex;
                let output = if panel.hex {
                    scroll.show_rows(ui, row_height, rows_now, |ui, range| {
                        let painter = ui.painter().clone();
                        for r in range {
                            paint_log_row(
                                ui,
                                &painter,
                                r,
                                &hex_row(log, r),
                                row_height,
                                char_width,
                                sel_range,
                                text_color,
                                sel_bg,
                                &font,
                                false,
                                &mut new_anchor,
                                &mut clicked_row,
                            );
                        }
                    })
                } else {
                    scroll.show_rows(ui, row_height, rows_now, |ui, range| {
                        let painter = ui.painter().clone();
                        for i in range {
                            paint_log_row(
                                ui,
                                &painter,
                                i,
                                &log.line_at(i),
                                row_height,
                                char_width,
                                sel_range,
                                text_color,
                                sel_bg,
                                &font,
                                level_colors,
                                &mut new_anchor,
                                &mut clicked_row,
                            );
                        }
                    })
                };
                let effective_offset = auto_offset.unwrap_or(output.state.offset.y);
                panel.scroll_view = output.inner_rect;
                panel.scroll_y = effective_offset;
                panel.max_scroll_y = (output.content_size.y - output.inner_rect.height()).max(0.);
                if let Some(anchor) = new_anchor {
                    panel.sel_anchor = Some(anchor);
                    panel.sel_head = Some(anchor);
                    panel.selecting = true;
                } else if clicked_row {
                    panel.clear_selection();
                }
                // Extend by pointer position so rows entered after the drag origin are included.
                if panel.selecting {
                    if let Some(pos) = pointer_pos {
                        panel.sel_head = Some(row_at_pointer(
                            pos.y,
                            output.inner_rect.top(),
                            output.inner_rect.height(),
                            effective_offset,
                            row_height,
                            rows_now,
                        ));
                    }
                }
            } else {
                ui.add_space(8.);
                if current.is_some() {
                    ui.weak("等待 RTT 数据…");
                }
            }
            if mouse_up {
                panel.selecting = false;
            }
            if let Some(text) = copy_action {
                if !text.is_empty() {
                    let lines = text.lines().count();
                    ui.ctx().copy_text(text);
                    self.note(Tone::Info, format!("RTT：已复制 {lines} 行到剪贴板"));
                }
            }
        } else {
            ui.add_space(8.);
            if panel.attached {
                ui.weak("目标没有可用的 RTT 上行通道。");
            } else {
                ui.weak(
                    "点击「启动 RTT」会自动连接所选探针（热附着，不复位、不暂停目标）并附加 RTT；\n\
                     RTT 只通过 SWD 读写目标 RAM，不需要 SWO 引脚，附加后仍可暂停、设断点和单步调试。\n\
                     目标固件需集成 SEGGER RTT，控制块位于可访问 RAM。",
                );
            }
        }
        if let Some(addr) = start {
            if connected {
                command = Some(Command::RttAttach(addr));
            } else if probes_empty {
                self.rtt_pending = Some(RttPending::Scan(addr));
                command = Some(Command::Scan);
            } else if let Some(probe) = probe {
                if !chip.is_empty() {
                    self.rtt_pending = Some(RttPending::Connect(addr));
                    command = Some(Command::Attach(probe, chip, speed));
                }
            }
        }
        if let Some(cmd) = command {
            self.submit(cmd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_log_splits_lines_and_keeps_partial() {
        let mut log = ChannelLog::default();
        log.push(b"hel");
        assert!(log.lines.is_empty());
        assert_eq!(log.rows(), 1);
        log.push(b"lo\r\nworld");
        assert_eq!(log.lines.len(), 1);
        assert_eq!(log.lines[0], "hello");
        assert_eq!(log.rows(), 2);
        log.push(b"\n");
        assert_eq!(log.lines.len(), 2);
        assert_eq!(log.lines[1], "world");
        assert_eq!(log.export(), "hello\nworld\n");
        assert_eq!(log.export_range(1, 1), "world\n");
        assert_eq!(log.export_range(0, 99), "hello\nworld\n");
        assert_eq!(log.export_range(3, 5), "");
    }

    #[test]
    fn rtt_selection_and_edge_scroll_behave() {
        assert_eq!(norm_selection(5, 2, 10), Some((2, 5)));
        assert_eq!(norm_selection(0, 99, 10), Some((0, 9)));
        assert_eq!(norm_selection(0, 1, 0), None);
        let view = egui::Rect::from_min_max(egui::pos2(0., 100.), egui::pos2(400., 300.));
        // Inside middle: no auto-scroll.
        assert_eq!(edge_scroll(200., view, 0., 4800., 18., 300), None);
        // Drag above top edge: scroll up toward row 0.
        let y = edge_scroll(90., view, 360., 4800., 18., 300).unwrap();
        assert!(y < 360.);
        assert_eq!(row_at_pointer(90., view.top(), view.height(), y, 18., 300), (y / 18.) as usize);
        // Clamp at top.
        assert_eq!(edge_scroll(10., view, 2., 4800., 18., 300), Some(0.));
        // Clamp exactly at max_scroll so native stick_to_bottom re-engages.
        assert_eq!(edge_scroll(395., view, 4795., 4800., 18., 300), Some(4800.));
        // Drag below bottom edge: scroll down and map pointer beyond bottom to last visible row.
        let y2 = edge_scroll(315., view, 0., 4800., 18., 300).unwrap();
        assert!(y2 > 0.);
        let bottom_row = row_at_pointer(315., view.top(), view.height(), y2, 18., 300);
        assert!(bottom_row > (y2 / 18.) as usize);
        assert!(bottom_row < 300);
        // Pointer below all rows never underflows and clamps to last row.
        assert_eq!(row_at_pointer(5., view.top(), view.height(), 0., 18., 10), 0);
        assert_eq!(row_at_pointer(9999., view.top(), view.height(), 0., 18., 10), 9);
    }

    #[test]
    fn log_level_reads_leading_bracket_tags() {
        assert_eq!(
            log_level("[2][I][LOG] ==== RTT log init ===="),
            Some(LogLevel::Info)
        );
        assert_eq!(
            log_level("[5003][W][TCP] eth0 netif/link is DOWN"),
            Some(LogLevel::Warn)
        );
        assert_eq!(log_level("[12][E][ETH] link failed"), Some(LogLevel::Error));
        assert_eq!(log_level("[9][D][APP] detail"), Some(LogLevel::Debug));
        assert_eq!(log_level("[F] fatal"), Some(LogLevel::Error));
        assert_eq!(log_level("[INFO] started"), Some(LogLevel::Info));
        assert_eq!(log_level("[error] failed"), Some(LogLevel::Error));
        assert_eq!(log_level("[WARN] warn"), Some(LogLevel::Warn));
        assert_eq!(log_level("[DEBUG] dbg"), Some(LogLevel::Debug));
        // Plain lines and lowercase/brackets in the body are not treated as level tags.
        assert_eq!(log_level("===================================================="), None);
        assert_eq!(log_level("[i] lowercase single letter"), None);
        assert_eq!(log_level("[1][2][3] value became [W] later"), None);
        assert_eq!(log_level("[1][2][3][I] fourth tag is message body"), None);
    }

    #[test]
    fn drag_select_scroll_keeps_position_after_upward_release_and_pins_bottom_on_downward() {
        let ctx = egui::Context::default();
        let row_h = 20.0_f32;
        let run_frame = |rows: usize, follow: bool, selecting: bool, offset_set: Option<f32>| -> (f32, f32) {
            let mut out = (0.0, 0.0);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0., 0.),
                    egui::vec2(600., 320.),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut s = ScrollArea::vertical()
                        .id_salt("rtt-scroll-test")
                        .stick_to_bottom(follow && !selecting);
                    if let Some(y) = offset_set {
                        s = s.vertical_scroll_offset(y);
                    }
                    let r = s.show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.allocate_exact_size(
                            egui::vec2(200., rows as f32 * row_h),
                            egui::Sense::hover(),
                        );
                    });
                    out = (
                        r.state.offset.y,
                        (r.content_size.y - r.inner_rect.height()).max(0.),
                    );
                });
            });
            out
        };

        // Control check: old behavior (stick_to_bottom stays true during edge-scroll offset
        // override) ignores the upward offset and stays at the bottom.
        let (old_off, old_max) = run_frame(200, true, false, None);
        assert!(old_max > 1000.);
        let (old_after, _) = run_frame(200, true, false, Some(old_off - 150.0));
        assert!(
            (old_after - old_max).abs() < 0.5,
            "sanity: without suspending stick_to_bottom, offset override is overridden"
        );

        // Start pinned to bottom with fixed logic.
        let (_, _) = run_frame(200, true, false, None);
        let (initial_off, mut max_off) = run_frame(200, true, false, None);
        assert!((initial_off - max_off).abs() < 0.5, "initially pinned at bottom");

        // Drag upward to the top edge repeatedly (selecting=true suspends stick_to_bottom).
        let mut off = initial_off;
        for _ in 0..8 {
            let target = (off - 150.0).max(0.0);
            (off, _) = run_frame(200, true, true, Some(target));
        }
        assert!(
            off < initial_off - 1000.0,
            "upward edge scroll must move viewport up from {initial_off}, got {off}"
        );

        // Release without offset override and grow content: must STAY put, not jump back down.
        (off, _) = run_frame(210, true, false, None);
        let stayed = off;
        assert!(
            (stayed - off).abs() < 1.0 && stayed < initial_off - 1000.0,
            "after upward release must not snap back to bottom, before={off} after={stayed}"
        );
        (off, _) = run_frame(220, true, false, None);
        assert!(
            (off - stayed).abs() < 1.0,
            "keeps position as more logs arrive while scrolled up"
        );

        // Now drag downward to exact bottom while selecting, then release and grow content:
        // must stay pinned to the new bottom (follows new logs).
        (off, max_off) = run_frame(210, true, true, Some(stayed + 1.0));
        let mut cur = off;
        for _ in 0..40 {
            let target = (cur + 150.0).min(max_off);
            (cur, max_off) = run_frame(210, true, true, Some(target));
            if (target - max_off).abs() < 0.01 {
                break;
            }
        }
        (cur, max_off) = run_frame(210, true, false, None);
        assert!((cur - max_off).abs() < 0.5, "downward drag to bottom should be at bottom");
        // Grow content by 5 rows (100px) -> pinned to new bottom.
        (cur, max_off) = run_frame(215, true, false, None);
        assert!(
            (cur - max_off).abs() < 0.5,
            "after downward drag to bottom, new logs must keep following bottom: cur={cur} max={max_off}"
        );
    }

    #[test]
    fn hex_export_matches_row_format() {
        let mut log = ChannelLog::default();
        log.push(&[0x41, 0x42, 0x0a, 0x00]);
        let s = hex_row(&log, 0);
        assert!(s.starts_with("00000000  41 42 0A 00"));
        assert!(s.ends_with("  AB.."));
        assert!(hex_export_range(&log, 0, 0).ends_with('\n'));
    }

    #[test]
    fn channel_log_caps_lines_and_raw_ring() {
        let mut log = ChannelLog::default();
        for i in 0..MAX_LINES + 10 {
            log.push(format!("{i}\n").as_bytes());
        }
        assert_eq!(log.lines.len(), MAX_LINES);
        assert_eq!(log.dropped, 10);
        log.clear();
        log.push(&vec![b'a'; MAX_RAW + 100]);
        assert_eq!(log.raw.len(), MAX_RAW);
        assert_eq!(log.base, 100);
    }
}
