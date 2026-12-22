mod chip_picker;
mod editor;
mod inspect;
mod peripherals;
mod program;
mod rtt;
mod toolbar;
mod traces;

use crate::{debug::*, image::Image};
use eframe::egui::{self, Button, Color32 as Color, ComboBox, RichText, ScrollArea, Ui};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use rfd::FileDialog;
use std::{
    collections::{BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

const BLUE: Color = Color::from_rgb(56, 189, 248);
const GREEN: Color = Color::from_rgb(52, 211, 153);
const RED: Color = Color::from_rgb(248, 113, 113);
const AMBER: Color = Color::from_rgb(251, 191, 36);
const MUTED: Color = Color::from_rgb(153, 163, 178);
const CANVAS: Color = Color::from_rgb(10, 14, 18);

// While an IME is composing, Enter confirms the composition instead of the field.
pub(super) fn ime_committing(ui: &Ui) -> bool {
    ui.input(|i| {
        i.events.iter().any(|event| match event {
            egui::Event::Ime(egui::ImeEvent::Preedit(text)) => !text.is_empty(),
            egui::Event::Ime(egui::ImeEvent::Commit(_)) => true,
            _ => false,
        })
    })
}

fn theme(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "JetBrains".into(),
        FontData::from_static(include_bytes!("../../assets/JetBrainsMono-Regular.ttf")).into(),
    );
    fonts
        .families
        .get_mut(&FontFamily::Monospace)
        .unwrap()
        .insert(0, "JetBrains".into());
    for path in [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("CJK".into(), FontData::from_owned(bytes).into());
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.get_mut(&family).unwrap().push("CJK".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color::from_rgb(18, 22, 27);
    v.window_fill = v.panel_fill;
    v.extreme_bg_color = CANVAS;
    v.selection.bg_fill = Color::from_rgb(20, 75, 107);
    v.hyperlink_color = BLUE;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(7., 4.);
        s.spacing.button_padding = egui::vec2(9., 5.);
        s.text_styles
            .insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.));
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Files,
    Breakpoints,
    Source,
    Stack,
    Registers,
    Globals,
    Plot,
    Locals,
    Expressions,
    Memory,
    Peripheral,
    Log,
    Rtt,
}

fn layout() -> DockState<Tab> {
    use Tab::*;
    let mut dock = DockState::new(vec![Files, Breakpoints]);
    let tree = dock.main_surface_mut();
    let [_, center] = tree.split_right(NodeIndex::root(), 0.17, vec![Source]);
    let [center, right] = tree.split_right(center, 0.70, vec![Globals, Expressions]);
    tree.split_below(right, 0.52, vec![Registers, Stack, Locals, Peripheral]);
    tree.split_below(center, 0.65, vec![Plot, Memory, Log, Rtt]);
    dock
}

pub struct App {
    dock: DockState<Tab>,
    desk: Desk,
}
struct Confirm {
    epoch: u64,
    text: String,
    action: Action,
}

enum RttPending {
    Scan(Option<u64>),
    Connect(Option<u64>),
}

struct Desk {
    worker: Worker,
    toolbar: toolbar::Toolbar,
    program: Option<program::Dialog>,
    entry: String,
    peripherals: peripherals::Panel,
    rtt: rtt::Panel,
    rtt_pending: Option<RttPending>,
    busy: bool,
    failed: bool,
    probes: Vec<Probe>,
    selected: usize,
    chip: String,
    speed: u32,
    actual: u32,
    state: State,
    epoch: u64,
    target: Arc<TargetMap>,
    picker: chip_picker::Picker,
    image: Option<Arc<Image>>,
    breakpoints: BTreeSet<u64>,
    editor: editor::Editor,
    inspect: inspect::Inspector,
    traces: traces::Traces,
    log: VecDeque<(Color, String)>,
    confirmation: Option<Confirm>,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        theme(ctx);
        let mut desk = Desk::new(ctx);
        desk.submit(Command::Scan);
        Self {
            dock: layout(),
            desk,
        }
    }
}

impl Desk {
    fn new(ctx: &egui::Context) -> Self {
        let default_chip = "STM32H743VI";
        let target = Arc::new(TargetMap::for_target(
            &catalog::resolve(default_chip).expect("bundled default target"),
        ));
        Self {
            worker: Worker::start(ctx.clone()),
            toolbar: Default::default(),
            program: None,
            entry: "main".into(),
            peripherals: Default::default(),
            rtt: Default::default(),
            rtt_pending: None,
            busy: false,
            failed: false,
            probes: vec![],
            selected: 0,
            chip: default_chip.into(),
            speed: 4000,
            actual: 0,
            state: State::Detached,
            epoch: 0,
            target,
            picker: Default::default(),
            image: None,
            breakpoints: BTreeSet::new(),
            editor: Default::default(),
            inspect: Default::default(),
            traces: Default::default(),
            log: VecDeque::new(),
            confirmation: None,
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let desk = &mut self.desk;
        desk.receive();
        egui::TopBottomPanel::top("controls").show(ctx, |ui| {
            ui.add_space(4.);
            desk.toolbar(ui, &mut self.dock);
            ui.add_space(4.);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if desk.busy {
                    ui.spinner();
                }
                match &desk.state {
                    State::Detached => {
                        ui.colored_label(MUTED, "未连接");
                    }
                    State::Running => {
                        ui.colored_label(GREEN, "运行中");
                    }
                    State::Unknown => {
                        ui.colored_label(RED, "状态未知");
                    }
                    State::Halted { pc, sp, reason } => {
                        ui.colored_label(AMBER, reason);
                        ui.monospace(format!("PC {pc:08X}   SP {sp:08X}"));
                    }
                }
                if desk.connected() {
                    ui.label(format!("SWD  {} kHz", desk.actual));
                }
                ui.separator();
                if let Some((color, msg)) = desk.log.back() {
                    ui.add(egui::Label::new(RichText::new(msg).color(*color)).truncate())
                        .on_hover_text(msg);
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            DockArea::new(&mut self.dock)
                .show_close_buttons(false)
                .show_inside(ui, desk);
        });
        desk.toolbar.show_shortcuts(ctx);
        desk.toolbar.show_about(ctx);
        desk.confirm_dialog(ctx);
        desk.program_dialog(ctx, &mut self.dock);
    }
}

impl Desk {
    fn connected(&self) -> bool {
        self.state != State::Detached
    }
    fn stopped(&self) -> bool {
        self.state.halted() && !self.busy
    }
    fn note(&mut self, color: Color, text: impl Into<String>) {
        if self.log.len() >= 300 {
            self.log.pop_front();
        }
        self.log.push_back((color, text.into()));
    }
    fn submit(&mut self, cmd: Command) {
        if self.busy || self.confirmation.is_some() {
            return;
        }
        if self.worker.send(cmd) {
            self.busy = true
        } else {
            self.note(RED, "调试线程不可用")
        }
    }
    fn act(&mut self, action: Action) {
        self.submit(Command::Stopped(self.epoch, action))
    }
    // One-click RTT start: scan if needed, hot-attach, then attach RTT.
    fn advance_rtt_start(&mut self) -> bool {
        match self.rtt_pending.take() {
            Some(RttPending::Scan(addr)) => {
                if self.probes.is_empty() {
                    self.note(RED, "未发现可用探针，无法启动 RTT");
                    false
                } else if self.chip.trim().is_empty() {
                    self.note(RED, "请先选择目标芯片，无法启动 RTT");
                    false
                } else {
                    self.rtt_pending = Some(RttPending::Connect(addr));
                    self.submit(Command::Attach(
                        self.probes[self.selected].clone(),
                        self.chip.trim().to_owned(),
                        self.speed,
                    ));
                    true
                }
            }
            Some(RttPending::Connect(addr)) => {
                if self.connected() {
                    self.submit(Command::RttAttach(addr));
                    true
                } else {
                    self.note(RED, "连接目标失败，无法启动 RTT");
                    false
                }
            }
            None => false,
        }
    }
    fn confirm(&mut self, text: String, action: Action) {
        if self.confirmation.is_none() {
            self.confirmation = Some(Confirm {
                epoch: self.epoch,
                text,
                action,
            });
        }
    }
    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirmation else { return };
        let mut answer = None;
        egui::Window::new("确认目标操作")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
            .show(ctx, |ui| {
                ui.set_max_width(510.);
                ui.colored_label(AMBER, &c.text);
                ui.horizontal(|ui| {
                    if ui.button("取消").clicked() {
                        answer = Some(false)
                    }
                    if ui.button("确认执行").clicked() {
                        answer = Some(true)
                    }
                });
            });
        if let Some(yes) = answer {
            let c = self.confirmation.take().unwrap();
            if yes {
                self.submit(Command::Stopped(c.epoch, c.action))
            }
        }
    }
    fn receive(&mut self) {
        use std::sync::mpsc::TryRecvError;
        loop {
            let ev = match self.worker.events.try_recv() {
                Ok(ev) => ev,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.failed {
                        self.failed = true;
                        self.busy = false;
                        self.state = State::Detached;

                        self.confirmation = None;
                        self.note(RED, "调试线程已终止，请重新启动程序");
                    }
                    break;
                }
            };
            match ev {
                Event::Done => {
                    self.busy = false;
                    if !self.advance_rtt_start() {
                        let builtin = self.target.builtin_gpio();
                        if let Some(action) =
                            self.peripherals.take_auto_action(&self.chip, builtin)
                        {
                            self.act(action);
                        }
                    }
                }
                Event::Error(msg) => self.note(RED, msg),
                Event::Notice(msg) => self.note(BLUE, msg),
                Event::Probes(probes) => {
                    self.probes = probes;
                    self.selected = 0;
                    self.note(MUTED, format!("发现 {} 个探针", self.probes.len()));
                }
                Event::InvalidateImage => {
                    self.image = None;
                    self.editor = Default::default();
                    self.inspect.invalidate();
                    self.traces = Default::default();
                    self.breakpoints.clear();
                }
                Event::Assembly(at, bytes) => {
                    self.image
                        .get_or_insert_with(|| Image::machine("目标内存".into()));
                    self.editor.live_assembly(at, bytes);
                }
                Event::Loaded(image) => {
                    self.note(
                        GREEN,
                        format!(
                            "已索引 {} 个文件，{} 个全局标量",
                            image.files.len(),
                            image.globals.len()
                        ),
                    );
                    self.editor = Default::default();
                    self.traces = Default::default();
                    self.image = Some(image);
                    self.open_first();
                }
                Event::Attached(map, actual) => {
                    self.chip = map.chip.clone();
                    self.target = map;
                    self.actual = actual;
                    self.traces = Default::default();
                    self.inspect.invalidate();
                    self.peripherals.reset_session();
                    self.rtt.reset_session();
                    self.note(
                        GREEN,
                        format!(
                            "{}  已连接 · {:?} · {} 个可读内存区",
                            self.chip,
                            self.target.core_type,
                            self.target.regions.len()
                        ),
                    );
                }
                Event::State(state, epoch) => {
                    self.epoch = epoch;
                    self.confirmation = None;
                    self.inspect.invalidate();
                    let halted = state.halted();
                    self.peripherals.on_state(halted);
                    self.traces.stale = true;
                    self.state = state;
                    match &self.state {
                        State::Detached => {
                            self.breakpoints.clear();
                            self.traces.live = false;
                            self.rtt.on_detached();
                        }
                        State::Halted { pc, .. } => self.follow(u64::from(*pc)),
                        _ => {}
                    }
                }
                Event::Breakpoints(set) => self.breakpoints = set,
                Event::Registers(rows) => self.inspect.registers = rows,
                Event::Stack(rows) => self.inspect.stack = rows,
                Event::Locals(i, rows) => self.inspect.set_frame(i, rows),
                Event::Memory(at, bytes) => self.inspect.memory(at, bytes),
                Event::Peripherals(values) => self.peripherals.apply(values),
                Event::Value(expr, v) => {
                    self.inspect.values.insert(expr, v);
                }
                Event::Members(expr, m) => self.inspect.members = Some((expr, m)),
                Event::Prepared(i, expr, old) => self.inspect.prepare(i, expr, old),
                Event::Watch(ids, live, interval) => self.traces.configure(ids, live, interval),
                Event::Sample {
                    time,
                    values,
                    running,
                } => {
                    if let Some(img) = &self.image {
                        self.traces.push(img, time, values, running)
                    }
                }
                Event::RttAttached { ptr, up, down } => {
                    self.rtt.on_attached(ptr, up, down);
                }
                Event::RttDetached => self.rtt.on_detached(),
                Event::RttData { channel, data } => self.rtt.push(channel, &data),
                Event::RttError(msg) => {
                    self.note(RED, msg.clone());
                    self.rtt.set_error(msg);
                }
            }
        }
    }
}

impl TabViewer for Desk {
    type Tab = Tab;
    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        use Tab::*;
        match tab {
            Files => "源文件",
            Breakpoints => "断点",
            Source => "源码 / 反汇编",
            Stack => "调用栈",
            Registers => "寄存器",
            Globals => "全局变量",
            Plot => "实时波形",
            Locals => "局部变量",
            Expressions => "表达式",
            Memory => "内存",
            Peripheral => "外设",
            Log => "日志",
            Rtt => "RTT 日志",
        }
        .into()
    }
    fn scroll_bars(&self, _: &Tab) -> [bool; 2] {
        [false, false]
    }
    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        use Tab::*;
        ui.add_space(3.);
        match tab {
            Files => self.files(ui),
            Breakpoints => self.breakpoint_list(ui),
            Source => self.source(ui),
            Stack => self.stack(ui),
            Registers => self.registers(ui),
            Globals => self.globals(ui),
            Plot => self.plot(ui),
            Locals => self.locals(ui),
            Expressions => self.expressions(ui),
            Memory => self.memory(ui),
            Peripheral => self.peripheral(ui),
            Log => {
                ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for (i, (c, s)) in self.log.iter().enumerate() {
                        ui.colored_label(*c, format!("{:03}   {s}", i + 1));
                    }
                });
            }
            Rtt => self.rtt_panel(ui),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_traffic_is_detected_for_enter_handling() {
        let ctx = egui::Context::default();
        let run = |events: Vec<egui::Event>| {
            let mut busy = None;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    busy = Some(ime_committing(ui));
                });
            });
            busy.unwrap()
        };
        assert!(!run(vec![]));
        assert!(run(vec![egui::Event::Ime(egui::ImeEvent::Commit(
            "uw".into()
        ))]));
        assert!(run(vec![egui::Event::Ime(egui::ImeEvent::Preedit(
            "u".into()
        ))]));
        assert!(!run(vec![egui::Event::Ime(egui::ImeEvent::Preedit(
            String::new()
        ))]));
    }
}
