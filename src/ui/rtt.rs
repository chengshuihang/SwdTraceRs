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
        let mut out = self.lines.iter().cloned().collect::<Vec<_>>().join("\n");
        if !self.pending.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&String::from_utf8_lossy(&self.pending));
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }
}

#[derive(Default)]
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
    error: String,
    logs: BTreeMap<usize, ChannelLog>,
    down_input: String,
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
                ui.colored_label(GREEN, format!("已附加 @ 0x{:08X}", panel.ptr));
            } else {
                ui.weak("未附加");
            }
            if busy {
                ui.spinner();
            }
        });

        if !panel.error.is_empty() {
            ui.colored_label(RED, &panel.error);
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
                ui.checkbox(&mut panel.follow, "自动滚动");
                ui.checkbox(&mut panel.hex, "HEX");
                if ui.button("清空").clicked() {
                    if let Some(ch) = ups.get(panel.selected_up).map(|c| c.number) {
                        if let Some(log) = panel.logs.get_mut(&ch) {
                            log.clear();
                        }
                    }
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
            if let Some(log) = panel.logs.get(&ch) {
                ui.horizontal_wrapped(|ui| {
                    ui.weak(format!(
                        "通道 #{ch} · {} 行 · {} 字节",
                        log.lines.len(),
                        log.total
                    ));
                    if log.dropped > 0 {
                        ui.colored_label(AMBER, format!("已丢弃 {} 行早期日志", log.dropped));
                    }
                });
                let follow = panel.follow;
                let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                if panel.hex {
                    let rows = log.raw.len().div_ceil(16);
                    ScrollArea::both()
                        .auto_shrink([false, false])
                        .stick_to_bottom(follow)
                        .show_rows(ui, row_height, rows, |ui, range| {
                            for r in range {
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
                                    ascii.push(if b.is_ascii_graphic() {
                                        b as char
                                    } else {
                                        '.'
                                    });
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{:08X}  {hex:<47}  {ascii}",
                                            log.base + start as u64
                                        ))
                                        .monospace(),
                                    )
                                    .extend(),
                                );
                            }
                        });
                } else {
                    let pending = if log.pending.is_empty() {
                        None
                    } else {
                        Some(String::from_utf8_lossy(&log.pending).into_owned())
                    };
                    let rows = log.rows();
                    ScrollArea::both()
                        .auto_shrink([false, false])
                        .stick_to_bottom(follow)
                        .show_rows(ui, row_height, rows, |ui, range| {
                            for i in range {
                                let text = match log.lines.get(i) {
                                    Some(line) => line.as_str(),
                                    None => pending.as_deref().unwrap_or(""),
                                };
                                ui.add(
                                    egui::Label::new(RichText::new(text).monospace()).extend(),
                                );
                            }
                        });
                }
            } else {
                ui.add_space(8.);
                ui.weak("等待 RTT 数据…");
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
