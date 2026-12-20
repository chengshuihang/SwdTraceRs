use super::*;
use crate::image::{self, Instruction};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver},
};

struct Row {
    line: u64,
    address: Option<u64>,
    asm: bool,
    text: String,
}

#[derive(Default)]
pub(super) struct Editor {
    filter: String,
    live: Option<(u64, Vec<u8>)>,
    focus_filter: bool,
    focus_line: bool,
    selected: Option<usize>,
    mixed: bool,
    goto: String,
    file: Option<usize>,
    paths: BTreeMap<usize, PathBuf>,
    rows: Vec<Row>,
    request: Option<Receiver<anyhow::Result<Vec<Row>>>>,
    message: String,
    target: Option<u64>,
    jump: Option<usize>,
    bookmarks: BTreeMap<usize, f32>,
    restore: Option<f32>,
}

impl Editor {
    pub(super) fn live_assembly(&mut self, at: u64, data: Vec<u8>) {
        self.request = None;
        self.file = None;
        self.selected = None;
        self.jump = Some(0);
        self.target = Some(at);
        self.message = "当前 PC 没有可解码的 Thumb 指令".into();
        self.rows = match image::disassemble(at, &data) {
            Ok(code) => code.into_iter().map(asm_row).collect(),
            Err(e) => {
                self.message = e.to_string();
                vec![]
            }
        };
        self.live = Some((at, data));
    }

    pub(super) fn focus_input(&mut self, filter: bool) {
        self.focus_filter = filter;
        self.focus_line = !filter;
    }
    pub(super) fn has_file(&self) -> bool {
        self.file.is_some()
    }
    pub(super) fn selected_breakpoint(&self) -> Option<u64> {
        let row = self.rows.get(self.selected?)?;
        row.breakpoint()
    }
}

impl Row {
    fn breakpoint(&self) -> Option<u64> {
        self.address.filter(|at| *at % 2 == 0)
    }
}

fn asm_row(i: Instruction) -> Row {
    Row {
        line: i.line,
        address: Some(i.address),
        asm: true,
        text: format!("{:<14} {}", i.bytes, i.text),
    }
}

fn build(
    image: &Image,
    id: Option<usize>,
    local: Option<PathBuf>,
    mixed: bool,
    pc: u64,
) -> anyhow::Result<Vec<Row>> {
    let Some(id) = id else {
        return Ok(image
            .instructions([[pc, pc.saturating_add(256), 0]])?
            .into_iter()
            .map(asm_row)
            .collect());
    };
    let path = &image.files[id];
    let spans = &image.rows[path];
    let filename = local.unwrap_or_else(|| PathBuf::from(path));
    let source = match image::source(&filename) {
        Ok(lines) => lines,
        Err(e) => {
            if pc != 0 {
                let asm = build(image, None, None, false, pc)?;
                if !asm.is_empty() {
                    return Ok(asm);
                }
            }
            anyhow::bail!("{}  ·  {e}，请定位源文件", filename.display());
        }
    };
    let mut first = BTreeMap::new();
    for &[start, _, line] in spans {
        first.entry(line).or_insert(start);
    }
    let mut assembly: BTreeMap<u64, Vec<Row>> = BTreeMap::new();
    if mixed {
        // Decode only ELF sections. No SWD access and no UI thread work per instruction.
        for chunk in spans.chunks(128) {
            for ins in image.instructions(chunk.iter().copied())? {
                assembly.entry(ins.line).or_default().push(asm_row(ins));
            }
        }
    }
    let mut rows = Vec::with_capacity(source.len());
    for (i, text) in source.into_iter().enumerate() {
        let line = i as u64 + 1;
        rows.push(Row {
            line,
            address: first.get(&line).copied(),
            asm: false,
            text,
        });
        if let Some(mut asm) = assembly.remove(&line) {
            rows.append(&mut asm)
        }
    }
    Ok(rows)
}

impl Desk {
    pub(super) fn open_first(&mut self) {
        let Some(image) = &self.image else { return };
        let file = image
            .files
            .iter()
            .position(|s| s.rsplit('/').next() == Some("main.c"))
            .or_else(|| (!image.files.is_empty()).then_some(0));
        if file.is_some() {
            self.open(file, None)
        } else {
            self.editor.message = "镜像没有源码行表，暂停后可查看 PC 附近的反汇编".into()
        }
    }
    pub(super) fn follow(&mut self, pc: u64) {
        let Some(img) = &self.image else { return };
        let file = img.location(pc).map(|p| p.0);
        if file.is_some()
            && file == self.editor.file
            && self.editor.request.is_some()
            && self.editor.target.is_some()
        {
            self.editor.target = Some(pc);
            return;
        }
        if file.is_some()
            && file == self.editor.file
            && !self.editor.rows.is_empty()
            && (!self.editor.rows[0].asm
                || self
                    .editor
                    .rows
                    .iter()
                    .any(|row| row.address == Some(pc & !1)))
        {
            self.editor.target = Some(pc);
        } else {
            self.open(file, Some(pc))
        }
    }
    fn open(&mut self, file: Option<usize>, pc: Option<u64>) {
        let Some(image) = self.image.clone() else {
            return;
        };
        let ed = &mut self.editor;
        if file.is_none() {
            if let Some((at, data)) = &ed.live {
                if Some(*at) == pc {
                    ed.live_assembly(*at, data.clone());
                    return;
                }
            }
        }
        ed.file = file;
        ed.rows.clear();
        ed.selected = None;
        ed.target = pc;
        ed.jump = None;
        ed.restore = file
            .and_then(|id| ed.bookmarks.get(&id).copied())
            .or(Some(0.));
        if file.is_none() && image.is_machine() {
            ed.request = None;
            ed.message = "等待目标指令数据…".into();
            return;
        }
        ed.message = "正在读取源码与符号…".into();
        let local = file.map(|i| {
            ed.paths
                .entry(i)
                .or_insert_with(|| image.source_path(i))
                .clone()
        });
        let mixed = ed.mixed;
        let (tx, rx) = mpsc::channel();
        ed.request = Some(rx);
        std::thread::spawn(move || {
            let rows = build(&image, file, local, mixed, pc.unwrap_or_default() & !1);
            let _ = tx.send(rows);
        });
    }
    pub(super) fn files(&mut self, ui: &mut Ui) {
        let Some(img) = self.image.clone().filter(|img| !img.files.is_empty()) else {
            ui.weak("打开带 DWARF 的 ELF 查看源码。");
            return;
        };
        let filter =
            ui.add(egui::TextEdit::singleline(&mut self.editor.filter).hint_text("过滤文件路径"));
        if std::mem::take(&mut self.editor.focus_filter) {
            filter.request_focus();
        }
        let filter = filter.on_hover_text("查找源码   Ctrl+Shift+R");
        let key = self.editor.filter.to_lowercase();
        ScrollArea::both().show(ui, |ui| {
            for (i, path) in img.files.iter().enumerate() {
                if !key.is_empty() && !path.to_lowercase().contains(&key) {
                    continue;
                }
                let name = path.rsplit('/').next().unwrap_or(path);
                if ui
                    .selectable_label(self.editor.file == Some(i), name)
                    .on_hover_text(path)
                    .clicked()
                {
                    ui.memory_mut(|m| m.surrender_focus(filter.id));
                    self.open(Some(i), None)
                }
            }
        });
    }
    pub(super) fn breakpoint_list(&mut self, ui: &mut Ui) {
        if self.breakpoints.is_empty() {
            ui.weak("点击源码或汇编左侧圆点设置硬件断点。");
        }
        ScrollArea::both().show(ui, |ui| {
            for at in self.breakpoints.clone() {
                ui.horizontal(|ui| {
                    if ui.link(format!("0x{at:08X}")).clicked() {
                        self.follow(at)
                    }
                    if ui.add_enabled(!self.busy, Button::new("移除")).clicked() {
                        self.submit(Command::Breakpoint(at, false))
                    }
                });
            }
        });
    }
    pub(super) fn source(&mut self, ui: &mut Ui) {
        let Some(image) = self.image.clone() else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.32);
                ui.heading("打开 ARM ELF / AXF");
                ui.weak("离线浏览源码与 Thumb 反汇编，连接探针后可设置硬件断点。");
                if ui
                    .add_enabled(!self.busy, Button::new("选择文件"))
                    .clicked()
                {
                    if let Some(path) = FileDialog::new()
                        .add_filter("ELF", &["elf", "axf", "out"])
                        .pick_file()
                    {
                        self.submit(Command::Load(path))
                    }
                }
            });
            return;
        };
        let pc = match &self.state {
            State::Halted { pc, .. } => Some(u64::from(*pc) & !1),
            _ => None,
        };
        let file = self.editor.file;
        ui.horizontal_wrapped(|ui| {
            if let Some(i) = file {
                let path = self
                    .editor
                    .paths
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(&image.files[i]));
                let label = path.display().to_string();
                ui.add(egui::Label::new(RichText::new(&label).color(BLUE)).truncate())
                    .on_hover_text(label);
                if !self.editor.rows.is_empty() && self.editor.rows[0].asm {
                    ui.colored_label(AMBER, "源码未找到，显示汇编");
                }
                if ui.checkbox(&mut self.editor.mixed, "内联汇编").changed() {
                    self.open(file, None)
                }
                if ui.button("定位文件").clicked() {
                    if let Some(local) = FileDialog::new().pick_file() {
                        self.editor.paths.insert(i, local);
                        self.open(file, pc);
                    }
                }
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.editor.goto)
                        .desired_width(55.)
                        .hint_text("行号")
                        .return_key(None::<egui::KeyboardShortcut>),
                );
                if std::mem::take(&mut self.editor.focus_line) {
                    self.editor.goto.clear();
                    field.request_focus();
                }
                let enter = field.has_focus()
                    && !ime_committing(ui)
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .button("跳转")
                    .on_hover_text("跳转到行   Ctrl+L")
                    .clicked()
                    || enter
                {
                    if let Ok(line) = self.editor.goto.parse::<u64>() {
                        self.editor.jump = self
                            .editor
                            .rows
                            .iter()
                            .position(|r| !r.asm && r.line == line);
                        self.editor.selected = self.editor.jump;
                    }
                }
            }
            if file.is_none() {
                ui.colored_label(BLUE, "Thumb 反汇编");
            }
            if let Some(at) = pc {
                if ui.button("跟随 PC").clicked() {
                    self.follow(at)
                }
                if ui.button("仅反汇编").clicked() {
                    self.open(None, Some(at))
                }
            }
        });
        let can_toggle = !self.busy
            && self.connected()
            && self.confirmation.is_none()
            && !self.toolbar.help_open();
        let ed = &mut self.editor;
        if let Some(rx) = ed.request.as_ref() {
            use mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(Ok(rows)) => {
                    ed.rows = rows;
                    ed.message = "此处没有可显示的指令".into();
                    ed.request = None;
                }
                Ok(Err(e)) => {
                    ed.message = e.to_string();
                    ed.request = None;
                }
                Err(TryRecvError::Disconnected) => {
                    ed.message = "读取任务中断".into();
                    ed.request = None;
                }
                Err(TryRecvError::Empty) => ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_millis(30)),
            }
        }
        if ed.rows.is_empty() {
            ui.weak(&ed.message);
            return;
        }
        if let Some(at) = ed.target.take() {
            let loc = image.location(at);
            ed.jump = ed
                .rows
                .iter()
                .position(|r| r.asm && r.address == Some(at))
                .or_else(|| {
                    ed.rows
                        .iter()
                        .position(|r| !r.asm && loc == ed.file.map(|i| (i, r.line)))
                });
        }
        let pc_line = pc.and_then(|at| image.location(at));
        let mut toggle = None;
        ui.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::both()
            .id_salt("listing")
            .auto_shrink([false, false]);
        if let Some(row) = ed.jump.take() {
            scroll = scroll
                .vertical_scroll_offset((row as f32 * 21. - ui.available_height() * 0.4).max(0.))
        } else if let Some(offset) = ed.restore.take() {
            scroll = scroll.vertical_scroll_offset(offset)
        }
        ed.restore = None;
        let output = scroll.show_rows(ui, 21., ed.rows.len(), |ui, visible| {
            let painter = ui.painter().clone();
            for n in visible {
                let row = &ed.rows[n];
                let width = (row.text.len() as f32 * 8. + 175.).max(ui.available_width());
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 21.), egui::Sense::hover());
                let row_hit = ui.interact(
                    egui::Rect::from_min_max(rect.min + egui::vec2(19., 0.), rect.max),
                    ui.id().with(("line", n)),
                    egui::Sense::click(),
                );
                if row_hit.clicked() {
                    ed.selected = Some(n);
                }
                if ed.selected == Some(n) {
                    painter.rect_filled(rect, 0., Color::from_rgb(20, 48, 71));
                }
                let active = if row.asm {
                    pc.is_some() && pc == row.address
                } else {
                    pc_line.is_some() && pc_line == ed.file.map(|id| (id, row.line))
                };
                let at = |x| egui::pos2(rect.left() + x, rect.center().y);
                if active {
                    painter.rect_filled(rect, 0., Color::from_rgb(65, 57, 29));
                }
                if ed.selected == Some(n) {
                    painter.rect_filled(
                        egui::Rect::from_min_size(rect.min, egui::vec2(2., rect.height())),
                        0.,
                        BLUE,
                    );
                }
                let draw = |x, s: &str, color| {
                    painter.text(
                        at(x),
                        egui::Align2::LEFT_CENTER,
                        s,
                        egui::FontId::monospace(13.),
                        color,
                    );
                };
                if active {
                    draw(18., ">", AMBER)
                }
                if !row.asm {
                    draw(30., &format!("{:5}", row.line), MUTED)
                }
                if let Some(addr) = row.address {
                    draw(
                        79.,
                        &format!("{addr:08X}"),
                        if active { AMBER } else { BLUE },
                    );
                    if row.breakpoint().is_some() {
                        let set = self.breakpoints.contains(&addr);
                        let hit = ui.interact(
                            egui::Rect::from_center_size(at(9.), egui::vec2(18., 20.)),
                            ui.id().with(n),
                            egui::Sense::click(),
                        );
                        painter.circle_filled(
                            at(9.),
                            if set { 5. } else { 3. },
                            if set || hit.hovered() {
                                RED
                            } else {
                                Color::from_gray(71)
                            },
                        );
                        let hit = hit.on_hover_text("切换断点   Ctrl+Shift+B / F9");
                        if hit.clicked() {
                            ed.selected = Some(n);
                        }
                        if can_toggle && hit.clicked() {
                            toggle = Some((addr, !set))
                        }
                    }
                }
                let color = if row.asm {
                    GREEN
                } else if row.text.trim_start().starts_with("//") {
                    MUTED
                } else if row.text.trim_start().starts_with('#') {
                    AMBER
                } else {
                    Color::from_gray(210)
                };
                draw(if row.asm { 173. } else { 158. }, &row.text, color);
            }
        });
        if let Some(id) = ed.file {
            ed.bookmarks.insert(id, output.state.offset.y);
        }
        if let Some((at, set)) = toggle {
            self.submit(Command::Breakpoint(at, set))
        }
    }
}
