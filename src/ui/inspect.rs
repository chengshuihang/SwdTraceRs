use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Inspector {
    pub registers: Vec<(String, Option<u32>)>,
    pub stack: Vec<Frame>,
    frame: usize,
    locals: Variables,
    pub values: BTreeMap<String, Value>,
    expr: String,
    pub members: Option<(String, Members)>,
    edit: Option<(isize, String, Editable, String)>,
    address: String,
    count: usize,
    bytes: Option<(u64, Vec<u8>)>,
    replacement: String,
    peripheral: String,
    pub peripheral_value: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

impl Inspector {
    pub fn invalidate(&mut self) {
        self.registers.clear();
        self.stack.clear();
        self.set_frame(0, vec![]);
        self.bytes = None;
        self.replacement.clear();
        self.peripheral_value.clear();
    }
    pub fn set_frame(&mut self, i: usize, rows: Variables) {
        self.frame = i;
        self.locals = rows;
        self.values.clear();
        self.members = None;
        self.edit = None;
    }
    pub fn memory(&mut self, at: u64, bytes: Vec<u8>) {
        self.replacement = hex(&bytes);
        self.bytes = Some((at, bytes));
    }
    pub fn prepare(&mut self, i: isize, expr: String, old: Editable) {
        let text = old.text.clone();
        self.edit = Some((i, expr, old, text));
    }
}

impl Desk {
    pub(super) fn registers(&mut self, ui: &mut Ui) {
        if self.inspect.registers.is_empty() {
            ui.weak("目标暂停后读取内核寄存器。");
            return;
        }
        ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("regs")
                .striped(true)
                .min_col_width(78.)
                .show(ui, |ui| {
                    for (label, value) in &self.inspect.registers {
                        ui.colored_label(BLUE, label);
                        ui.monospace(
                            value
                                .map(|n| format!("0x{n:08X}"))
                                .unwrap_or_else(|| "—".into()),
                        );
                        ui.end_row();
                    }
                });
        });
    }
    pub(super) fn stack(&mut self, ui: &mut Ui) {
        if self.inspect.stack.is_empty() {
            ui.weak("加载 DWARF 并暂停后查看调用栈。");
            return;
        }
        let mut select = None;
        ScrollArea::both().show(ui, |ui| {
            for (i, row) in self.inspect.stack.iter().enumerate() {
                let title = format!("#{i:<2}   {:08X}   {}", row.pc, row.name);
                if ui
                    .selectable_label(self.inspect.frame == i, title)
                    .on_hover_text(&row.location)
                    .clicked()
                {
                    select = Some((i, row.pc))
                }
            }
        });
        if let Some((i, pc)) = select {
            if self.stopped() {
                self.follow(pc);
                self.act(Action::Frame(i))
            }
        }
    }
    pub(super) fn locals(&mut self, ui: &mut Ui) {
        ui.weak(format!(
            "栈帧 #{}   ·   {} 个变量",
            self.inspect.frame,
            self.inspect.locals.len()
        ));
        ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("locals").striped(true).show(ui, |ui| {
                for (name, ty, value) in &self.inspect.locals {
                    if ui.link(name).on_hover_text("填入表达式面板").clicked() {
                        self.inspect.expr = name.clone()
                    }
                    ui.weak(ty);
                    ui.monospace(value);
                    ui.end_row();
                }
            });
        });
    }
    pub(super) fn expressions(&mut self, ui: &mut Ui) {
        // Keep the field editable while a command is in flight so focus is not dropped.
        let editable = self.state.halted() && self.image.is_some();
        let ready = editable && !self.busy;
        let s = &mut self.inspect;
        let frame = if s.stack.is_empty() {
            -1
        } else {
            s.frame as isize
        };
        let mut action = None;
        let mut write = None;
        let r = ui.add_enabled(
            editable,
            egui::TextEdit::singleline(&mut s.expr)
                .hint_text("变量、对象成员或算术表达式")
                // Handle Enter here so IME confirmation neither submits nor drops focus.
                .return_key(None::<egui::KeyboardShortcut>),
        );
        let enter = r.has_focus()
            && !ime_committing(ui)
            && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal_wrapped(|ui| {
            let expr = s.expr.trim().to_owned();
            if ui.add_enabled(ready, Button::new("求值")).clicked() || (enter && ready) {
                action = Some(Action::Evaluate(frame, expr.clone()))
            }
            if ui.add_enabled(ready, Button::new("展开")).clicked() {
                action = Some(Action::Expand(frame, expr.clone()))
            }
            if ui.add_enabled(ready, Button::new("准备修改")).clicked() {
                action = Some(Action::Prepare(frame, expr))
            }
        });
        if let Some((_, expr, old, input)) = &mut s.edit {
            ui.colored_label(
                AMBER,
                format!(
                    "{expr}  {} @ 0x{:08X}  原值 {}",
                    old.ty, old.address, old.text
                ),
            );
            ui.text_edit_singleline(input);
            ui.horizontal(|ui| {
                if ui.button("放弃").clicked() {
                    write = Some(false)
                }
                if ui.add_enabled(ready, Button::new("写入变量")).clicked() {
                    write = Some(true)
                }
            });
        }
        ScrollArea::both().show(ui, |ui| {
            for (key, v) in &s.values {
                ui.horizontal(|ui| {
                    if ui.link(key).clicked() {
                        s.expr = key.clone();
                        action = Some(if v.children {
                            Action::Expand(frame, key.clone())
                        } else {
                            Action::Evaluate(frame, key.clone())
                        });
                    }
                    ui.weak(&v.ty);
                    ui.monospace(&v.text);
                });
            }
            if let Some((key, m)) = &s.members {
                ui.separator();
                ui.colored_label(BLUE, format!("{key}   {}", m.ty));
                for row in &m.rows {
                    ui.horizontal(|ui| {
                        if ui.link(&row.path).clicked() {
                            s.expr = row.path.clone();
                            if row.value.children {
                                action = Some(Action::Expand(frame, row.path.clone()))
                            }
                        }
                        ui.weak(&row.value.ty);
                        ui.monospace(&row.value.text);
                    });
                }
                if m.truncated {
                    ui.weak("仅显示部分成员");
                }
            }
        });
        if let Some(yes) = write {
            if let Some((i, key, old, text)) = s.edit.take() {
                if yes {
                    self.confirm(
                        format!("{key} @ 0x{:08X}\n{} → {text}", old.address, old.text),
                        Action::Write(i, key, old, text),
                    )
                }
            }
        } else if let Some(a) = action {
            self.act(a)
        }
    }

    pub(super) fn memory(&mut self, ui: &mut Ui) {
        let ready = self.stopped();
        let s = &mut self.inspect;
        let map = &self.target;
        if s.count == 0 {
            if let Some(r) = map.default_region() {
                s.address = format!("0x{:08X}", r.range.start);
                s.count = (r.range.end - r.range.start).min(64) as usize;
            } else {
                ui.weak("芯片目录未提供可读 RAM 或 Flash 区域。");
                return;
            }
        }
        let mut read = false;
        let mut write = None;
        let parse = |text: &str| {
            let text = text.trim();
            u64::from_str_radix(
                text.strip_prefix("0x")
                    .or_else(|| text.strip_prefix("0X"))
                    .unwrap_or(text),
                16,
            )
            .ok()
        };
        let before = (s.address.clone(), s.count);
        ui.horizontal_wrapped(|ui| {
            let current = parse(&s.address).and_then(|at| map.region(at, 1));
            ComboBox::from_id_salt("memory-region")
                .width(132.)
                .truncate()
                .selected_text(current.map_or("选择区域", |r| &r.name))
                .show_ui(ui, |ui| {
                    for r in &map.regions {
                        let label = format!(
                            "{}   {:08X}–{:08X}   {}",
                            r.name,
                            r.range.start,
                            r.range.end - 1,
                            if r.writable { "读写" } else { "只读" }
                        );
                        if ui
                            .selectable_label(current.is_some_and(|c| c.range == r.range), label)
                            .clicked()
                        {
                            s.address = format!("0x{:08X}", r.range.start);
                            s.count = s.count.min((r.range.end - r.range.start) as usize);
                        }
                    }
                });
            ui.label("地址");
            ui.add(egui::TextEdit::singleline(&mut s.address).desired_width(110.));
            ui.add(
                egui::DragValue::new(&mut s.count)
                    .range(1..=4096)
                    .suffix(" 字节"),
            );
            let valid = parse(&s.address).is_some_and(|at| map.readable(at, s.count));
            read = ui
                .add_enabled(ready && valid, Button::new("读取"))
                .on_disabled_hover_text(if !valid {
                    "地址或长度超出当前芯片的可读区域"
                } else {
                    "请先连接并暂停目标"
                })
                .clicked();
            if !valid {
                ui.colored_label(AMBER, "请输入单个可读区域内的地址和长度");
            }
        });
        if before.0 != s.address || before.1 != s.count {
            s.bytes = None;
            s.replacement.clear();
        }
        if let Some((base, bytes)) = &s.bytes {
            if bytes.len() <= 256 && map.writable(*base, bytes.len()) {
                ui.horizontal_wrapped(|ui| {
                    ui.label("新字节");
                    ui.add(
                        egui::TextEdit::singleline(&mut s.replacement)
                            .desired_width(260.)
                            .font(egui::TextStyle::Monospace),
                    );
                    if ui.add_enabled(ready, Button::new("写入 RAM")).clicked() {
                        let data = s.replacement.split_whitespace().collect::<String>();
                        write = Some((
                            format!(
                                "从 0x{base:08X} 开始修改 {} 字节\n{} → {data}",
                                bytes.len(),
                                hex(bytes)
                            ),
                            Action::WriteMemory(*base, data, hex(bytes)),
                        ));
                    }
                });
            }
            ScrollArea::both().show(ui, |ui| {
                for (i, line) in bytes.chunks(16).enumerate() {
                    let data = line
                        .iter()
                        .map(|n| format!("{n:02X}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let ascii: String = line
                        .iter()
                        .map(|&n| if n.is_ascii_graphic() { n as char } else { '.' })
                        .collect();
                    ui.monospace(format!(
                        "{:08X}   {data:<47}   {ascii}",
                        base + 16 * i as u64
                    ));
                }
            });
        } else {
            ui.weak("暂停后可读取所选芯片的 RAM 或 Flash，单次最多写入 256 字节可写 RAM。");
        }
        if read {
            let count = s.count;
            s.bytes = None;
            if let Some(at) = parse(&s.address) {
                self.act(Action::ReadMemory(at, count))
            }
        } else if let Some((message, action)) = write {
            self.confirm(message, action)
        }
    }

    pub(super) fn peripheral(&mut self, ui: &mut Ui) {
        if self.svd_panel(ui) {
            return;
        }
        if !self.target.builtin_gpio() {
            ui.weak("请导入该芯片的 CMSIS-SVD 文件。");
            return;
        }
        let ready = self.stopped();
        let name = &mut self.inspect.peripheral;
        if name.is_empty() {
            *name = "RCC.AHB4ENR".to_owned();
        }
        ComboBox::from_id_salt("gpio")
            .selected_text(name.clone())
            .show_ui(ui, |ui| {
                ui.selectable_value(name, "RCC.AHB4ENR".into(), "RCC.AHB4ENR");
                for port in 'A'..='E' {
                    for reg in ["MODER", "OTYPER", "OSPEEDR", "PUPDR"] {
                        let key = format!("GPIO{port}.{reg}");
                        ui.selectable_value(name, key.clone(), key);
                    }
                }
            });
        let selected = name.clone();
        if ui.add_enabled(ready, Button::new("读取寄存器")).clicked() {
            self.inspect.peripheral_value.clear();
            self.act(Action::Peripheral(selected))
        }
        ui.monospace(&self.inspect.peripheral_value);
        ui.weak("仅手动读取。GPIO 时钟关闭时跳过访问。");
    }
}
