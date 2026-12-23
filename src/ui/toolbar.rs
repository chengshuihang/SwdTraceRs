use super::*;
use egui::{vec2, Key, KeyboardShortcut, Modifiers, Stroke};
mod icons;

#[derive(Default)]
pub(super) struct Toolbar {
    instruction: bool,
    help: bool,
    about: bool,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Tool {
    Scan,
    Attach,
    Detach,
    Open,
    Layout,
    Help,
    Pause,
    Continue,
    Mode,
    Into,
    Over,
    Out,
    Reset,
    Verify,
    Flash,
    Find,
    GoTo,
    Breakpoint,
    Follow,
}
use Tool::*;

const TOOLS: &[Tool] = &[
    Open, Scan, Attach, Detach, Pause, Into, Over, Out, Continue, Mode, Breakpoint, Follow, Find,
    GoTo, Reset, Verify, Flash, Layout, Help,
];

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Scan => "扫描",
            Attach => "热附着",
            Detach => "断开",
            Open => "打开 ELF",
            Layout => "重置布局",
            Help => "快捷键",
            Pause => "暂停",
            Continue => "继续",
            Mode => "切换步进模式",
            Into => "步入",
            Over => "步过",
            Out => "步出",
            Reset => "复位并暂停",
            Verify => "校验 HEX",
            Flash => "烧写…",
            Find => "查找源码",
            GoTo => "跳转到行",
            Breakpoint => "切换断点",
            Follow => "跟随 PC",
        }
    }

    fn key(self) -> KeyboardShortcut {
        let (mods, key) = match self {
            Scan => (Modifiers::NONE, Key::F2),
            Attach => (Modifiers::NONE, Key::F3),
            Detach => (Modifiers::SHIFT, Key::F3),
            Open => (Modifiers::CTRL, Key::O),
            Pause => (Modifiers::NONE, Key::F4),
            Into => (Modifiers::NONE, Key::F5),
            Over => (Modifiers::NONE, Key::F6),
            Out => (Modifiers::NONE, Key::F7),
            Continue => (Modifiers::NONE, Key::F8),
            Breakpoint => (Modifiers::CTRL | Modifiers::SHIFT, Key::B),
            Mode => (Modifiers::CTRL, Key::M),
            Follow => (Modifiers::ALT, Key::Home),
            Find => (Modifiers::CTRL | Modifiers::SHIFT, Key::R),
            GoTo => (Modifiers::CTRL, Key::L),
            Flash => (Modifiers::NONE, Key::F11),
            Verify => (Modifiers::CTRL, Key::F11),
            Reset => (Modifiers::CTRL | Modifiers::SHIFT, Key::F8),
            Layout => (Modifiers::CTRL | Modifiers::ALT, Key::L),
            Help => (Modifiers::CTRL | Modifiers::SHIFT, Key::L),
        };
        KeyboardShortcut::new(mods, key)
    }

    fn shortcut_text(self, ctx: &egui::Context) -> String {
        let text = ctx.format_shortcut(&self.key());
        if self == Breakpoint {
            format!("{text} / F9")
        } else {
            text
        }
    }

    fn hint(self, instruction: bool) -> &'static str {
        match self {
            Scan => "查找可用的 SWD 探针",
            Attach => "连接所选探针，不主动复位或暂停目标",
            Detach => "移除本次会话的断点并断开连接",
            Open => "加载 ELF / AXF 文件和调试符号",
            Pause => "暂停正在运行的目标",
            Continue => "从当前停机位置继续运行",
            Into if instruction => "执行一条机器指令，可进入函数",
            Over if instruction => "执行一条机器指令，遇到函数调用则在返回地址暂停",
            Into => "前进到下一处源码位置，可进入被调用函数",
            Over => "前进到下一处源码位置，跳过函数调用",
            Out => "运行到当前函数的返回位置，需要 DWARF 调用栈信息",
            Mode => "切换 F5、F6 的步进单位，不改变反汇编显示",
            Reset => "系统复位并暂停，运行中也可直接点击，不烧写 Flash",
            Verify => "选择 HEX 文件并校验片内 Flash",
            Flash => "先选择 ELF、HEX、S19、SREC 或 BIN，再确认烧写",
            Find => "按文件名或路径过滤源码",
            GoTo => "输入源码行号后按回车",
            Breakpoint => "点击选择一行源码后，添加或移除该行硬件断点",
            Follow => "定位到当前停机地址",
            Layout => "恢复默认面板布局",
            Help => "查看所有快捷键",
        }
    }

    fn accent(self) -> Color {
        match self {
            Attach | Continue => pal().green,
            Pause | Flash => pal().amber,
            Detach | Reset => pal().red,
            Into | Over | Out => pal().sky,
            Verify | Mode => pal().lilac,
            Open | Scan => pal().blue,
            _ => pal().slate,
        }
    }

    fn step(self, instruction: bool) -> Step {
        match (self, instruction) {
            (Into, true) => Step::Instruction,
            (Over, true) => Step::InstructionOver,
            (Into, false) => Step::Into,
            (Over, false) => Step::Over,
            (Out, _) => Step::Out,
            _ => unreachable!("not a step command"),
        }
    }
}

fn shortcut(event: &egui::Event) -> Option<Tool> {
    let egui::Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        ..
    } = event
    else {
        return None;
    };
    if *key == Key::F11 && modifiers.matches_exact(Modifiers::SHIFT) {
        return Some(Flash);
    }
    if *key == Key::F9 && modifiers.is_none() {
        return Some(Breakpoint);
    }
    TOOLS.iter().copied().find(|tool| {
        let binding = tool.key();
        binding.logical_key == *key && modifiers.matches_exact(binding.modifiers)
    })
}

fn pressed(ctx: &egui::Context) -> Option<Tool> {
    if ctx.wants_keyboard_input() || ctx.memory(|m| m.any_popup_open()) {
        return None;
    }
    ctx.input_mut(|i| {
        let mut action = None;
        i.events.retain(|event| {
            if let Some(tool) = shortcut(event) {
                action.get_or_insert(tool);
                false
            } else {
                true
            }
        });
        action
    })
}

impl Toolbar {
    pub(super) fn help_open(&self) -> bool {
        self.help || self.about
    }
    pub(super) fn show_shortcuts(&mut self, ctx: &egui::Context) {
        if !self.help {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.help = false;
            return;
        }
        egui::Window::new("快捷键一览")
            .open(&mut self.help)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
            .show(ctx, |ui| {
                ui.weak("F5 / F6 使用工具栏选中的步进模式。输入文字时暂停快捷键。");
                ScrollArea::vertical()
                    .max_height(ctx.screen_rect().height() * 0.68)
                    .show(ui, |ui| {
                        egui::Grid::new("keys")
                            .striped(true)
                            .spacing([20., 7.])
                            .show(ui, |ui| {
                                for &tool in TOOLS {
                                    ui.label(tool.label());
                                    ui.colored_label(tool.accent(), tool.shortcut_text(ctx));
                                    if tool == Into || tool == Over {
                                        ui.weak(if tool == Into {
                                            "进入调用，按源码行或指令前进"
                                        } else {
                                            "跳过调用，按源码行或指令前进"
                                        });
                                    } else {
                                        ui.weak(tool.hint(false));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            });
    }
    pub(super) fn show_about(&mut self, ctx: &egui::Context) {
        if !self.about {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.about = false;
            return;
        }
        egui::Window::new("关于 SwdTrace")
            .open(&mut self.about)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
            .show(ctx, |ui| {
                ui.heading(concat!("SwdTrace v", env!("CARGO_PKG_VERSION")));
                ui.weak("单核 Cortex-M SWD 调试器");
                ui.add_space(6.);
                ui.separator();
                egui::Grid::new("about-components")
                    .striped(true)
                    .spacing([20., 6.])
                    .show(ui, |ui| {
                        for (name, version) in [
                            ("probe-rs", "0.27.0"),
                            ("probe-rs-debug", "0.27.0"),
                            ("eframe / egui", "0.31.1"),
                            ("egui_dock", "0.16.0"),
                            ("capstone", "0.13.0"),
                            ("svd-parser", "0.14.10"),
                            ("gimli", "0.31.1"),
                            ("object", "0.36.7"),
                            ("rfd", "0.15.4"),
                            ("anyhow", "1"),
                        ] {
                            ui.label(name);
                            ui.monospace(version);
                            ui.end_row();
                        }
                    });
                ui.separator();
                ui.weak(
                    "界面字体 JetBrains Mono 依据 SIL Open Font License 1.1 分发（assets/OFL.txt）。",
                );
                ui.weak("其它第三方组件遵循各自的许可证。");
            });
    }
}

fn pick_elf() -> Option<PathBuf> {
    FileDialog::new()
        .add_filter("ARM ELF", &["elf", "axf", "out"])
        .pick_file()
}

impl Desk {
    // Missing source mappings must not turn a step-over into an instruction step-into.
    fn instruction_only(&self) -> bool {
        if let State::Halted { pc, .. } = &self.state {
            !self
                .image
                .as_ref()
                .is_some_and(|img| img.has_debug && img.location((*pc).into()).is_some())
        } else {
            false
        }
    }

    fn verify_blocker(&self) -> Option<&'static str> {
        if self.confirmation.is_some() {
            Some("请先处理当前确认窗口")
        } else if self.toolbar.help {
            Some("请先关闭快捷键一览")
        } else if self.toolbar.about {
            Some("请先关闭关于窗口")
        } else if self.failed {
            Some("调试线程不可用")
        } else if self.busy {
            Some("请等待当前操作完成")
        } else if !self.connected() {
            Some("请先连接目标芯片")
        } else if self.traces.live {
            Some("请先停止采样")
        } else if !self.state.halted() {
            Some("请先暂停目标芯片（F4）")
        } else if !self.breakpoints.is_empty() {
            Some("请先移除本会话的硬件断点")
        } else {
            None
        }
    }

    fn available(&self, tool: Tool) -> bool {
        if self.confirmation.is_some()
            || ((self.toolbar.help || self.toolbar.about) && tool != Help)
        {
            return false;
        }
        if matches!(tool, Flash | Layout | Help) {
            return true;
        }
        if self.failed || self.busy {
            return false;
        }
        match tool {
            Scan => !self.connected(),
            Attach => {
                !self.connected()
                    && self.probes.get(self.selected).is_some()
                    && !self.chip.trim().is_empty()
            }
            Detach => self.connected(),
            Open => !self.traces.live && self.breakpoints.is_empty(),
            Continue => self.state.halted(),
            Pause => self.state == State::Running,
            Mode => !self.instruction_only(),
            Into => self.state.halted(),
            Over => self.state.halted(),
            Out => self.state.halted() && self.image.as_ref().is_some_and(|img| img.has_debug),
            Reset => {
                matches!(self.state, State::Running | State::Halted { .. }) && !self.traces.live
            }
            Flash => true,
            Verify => self.verify_blocker().is_none(),
            Find => self.image.as_ref().is_some_and(|img| !img.files.is_empty()),
            GoTo => self.editor.has_file(),
            Breakpoint => self.connected() && self.editor.selected_breakpoint().is_some(),
            Follow => self.image.is_some() && self.state.halted(),
            Layout | Help => true,
        }
    }

    fn execute_tool(&mut self, tool: Tool, dock: &mut DockState<Tab>) {
        if !self.available(tool) {
            return;
        }
        match tool {
            Scan => self.submit(Command::Scan),
            Attach => self.submit(Command::Attach(
                self.probes[self.selected].clone(),
                self.chip.trim().to_owned(),
                self.speed,
            )),
            Detach => self.submit(Command::Disconnect),
            Open => {
                if let Some(path) = pick_elf() {
                    self.submit(Command::Load(path))
                }
            }
            Layout => *dock = layout(),
            Help => self.toolbar.help = !self.toolbar.help,
            Pause => self.submit(Command::Halt),
            Continue => self.act(Action::Resume),
            Mode => self.toolbar.instruction = !self.toolbar.instruction,
            Into | Over | Out => self.act(Action::Step(
                tool.step(self.instruction_only() || self.toolbar.instruction),
            )),
            Reset => {
                let stop = if self.entry.trim().is_empty() {
                    "复位入口（汇编）"
                } else {
                    self.entry.trim()
                };
                let text = if self.state == State::Running {
                    format!("目标正在运行，复位并停在 {stop}？找不到符号时停在复位入口。")
                } else {
                    format!("复位并停在 {stop}？找不到符号时停在复位入口。")
                };
                self.confirm(text, Action::Reset(self.entry.clone()))
            }
            Verify => {
                if let Some(path) = FileDialog::new()
                    .add_filter("Intel HEX", &["hex", "ihex", "ihx"])
                    .pick_file()
                {
                    self.act(Action::Verify(path))
                }
            }
            Flash => self.pick_firmware(),
            Find | GoTo | Follow => {
                let tab = if tool == Find {
                    Tab::Files
                } else {
                    Tab::Source
                };
                if let Some(location) = dock.find_tab(&tab) {
                    dock.set_active_tab(location)
                }
                if tool == Follow {
                    if let State::Halted { pc, .. } = self.state {
                        self.follow(pc.into())
                    }
                } else {
                    self.editor.focus_input(tool == Find)
                }
            }
            Breakpoint => {
                if let Some(at) = self.editor.selected_breakpoint() {
                    self.submit(Command::Breakpoint(at, !self.breakpoints.contains(&at)))
                }
            }
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui, dock: &mut DockState<Tab>) {
        let mut action = if self.program.is_none() {
            pressed(ui.ctx())
        } else {
            None
        };
        let forced = self.instruction_only();
        let instruction = forced || self.toolbar.instruction;
        let button = |desk: &Desk, ui: &mut Ui, tool: Tool, action: &mut Option<Tool>| {
            if icons::button(ui, tool, desk, instruction) {
                *action = Some(tool)
            }
        };
        ui.spacing_mut().button_padding = vec2(8., 4.);
        ui.spacing_mut().item_spacing = vec2(5., 5.);
        ui.spacing_mut().interact_size.y = 26.;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("SwdTrace").size(19.).strong().color(pal().blue));
            ui.separator();
            button(self, ui, Scan, &mut action);
            ui.add_enabled_ui(self.available(Scan), |ui| {
                ComboBox::from_id_salt("probe")
                    .width(194.)
                    .truncate()
                    .selected_text(
                        self.probes
                            .get(self.selected)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "未发现探针".into()),
                    )
                    .show_ui(ui, |ui| {
                        for (i, p) in self.probes.iter().enumerate() {
                            ui.selectable_value(&mut self.selected, i, p.to_string());
                        }
                    });
                self.chip_picker(ui);
                ui.scope(|ui| {
                    if ui.is_enabled() {
                        ui.visuals_mut().override_text_color = Some(pal().amber)
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.speed)
                            .range(1..=50000)
                            .suffix(" kHz"),
                    );
                });
            });
            button(
                self,
                ui,
                if self.connected() { Detach } else { Attach },
                &mut action,
            );
            ui.separator();
            button(self, ui, Open, &mut action);
            button(self, ui, Layout, &mut action);
            let mut open_help = false;
            let mut open_about = false;
            ui.menu_button(RichText::new("帮助").color(pal().muted), |ui| {
                if ui.button("快捷键一览").clicked() {
                    open_help = true;
                    ui.close_menu();
                }
                if ui.button("关于 SwdTrace").clicked() {
                    open_about = true;
                    ui.close_menu();
                }
            })
            .response
            .on_hover_text("快捷键与版本信息");
            if open_help {
                self.toolbar.help = true;
            }
            if open_about {
                self.toolbar.about = true;
            }
            let mut chosen_appearance = None;
            ui.menu_button(RichText::new("外观").color(pal().muted), |ui| {
                for mode in [
                    theme::Appearance::Light,
                    theme::Appearance::Dark,
                    theme::Appearance::System,
                ] {
                    if ui
                        .radio_value(&mut self.appearance, mode, mode.label())
                        .clicked()
                    {
                        chosen_appearance = Some(mode);
                        ui.close_menu();
                    }
                }
            })
            .response
            .on_hover_text("选择界面外观：浅色 / 深色 / 跟随 Windows 系统");
            if let Some(mode) = chosen_appearance {
                self.appearance = mode;
                theme::apply_appearance(ui.ctx(), mode);
                theme::save(mode);
            }
            if let Some(img) = &self.image {
                let name = img.path.file_name().unwrap_or_default().to_string_lossy();
                ui.add(egui::Label::new(RichText::new(&*name).color(pal().muted)).truncate())
                    .on_hover_text(img.path.display().to_string());
            }
        });
        ui.horizontal_wrapped(|ui| {
            button(self, ui, Continue, &mut action);
            button(self, ui, Pause, &mut action);
            ui.separator();
            let hint = if forced {
                "当前停机位置没有可用的源码映射，F5 / F6 自动按指令步进"
            } else {
                "Ctrl+M 切换 F5 / F6 的步进单位，不改变反汇编显示"
            };
            ui.label("步进").on_hover_text(hint);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 1.;
                for (mode, label) in [(false, "源码"), (true, "指令")] {
                    let selected = instruction == mode;
                    let text = RichText::new(label).color(if selected { pal().sky } else { pal().muted });
                    let btn = Button::new(text)
                        .selected(selected)
                        .corner_radius(3.)
                        .fill(if selected {
                            ui.visuals().selection.bg_fill
                        } else {
                            Color::TRANSPARENT
                        });
                    let response = ui.add_enabled(
                        self.available(Mode) || (forced && selected),
                        btn,
                    );
                    if response.clicked() && !selected {
                        action = Some(Mode)
                    }
                    response.on_hover_text(hint).on_disabled_hover_text(hint);
                }
            });
            for tool in [Into, Over, Out] {
                button(self, ui, tool, &mut action)
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("停在");
                super::program::entry_input(
                    ui,
                    &mut self.entry,
                    self.image.as_ref().map(|img| &img.functions),
                );
            });
            for tool in [Reset, Verify, Flash] {
                button(self, ui, tool, &mut action)
            }
        });
        if let Some(tool) = action {
            self.execute_tool(tool, dock)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event(key: Key, mut modifiers: Modifiers, repeat: bool) -> egui::Event {
        // Windows sets both flags for the Ctrl key.
        modifiers.command = modifiers.ctrl;
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        }
    }

    #[test]
    fn shortcuts_are_unambiguous_and_ignore_key_repeat() {
        for &tool in TOOLS {
            let binding = tool.key();
            let event = |repeat| key_event(binding.logical_key, binding.modifiers, repeat);
            assert_eq!(shortcut(&event(false)), Some(tool));
            assert_eq!(shortcut(&event(true)), None);
        }
        assert_eq!(
            shortcut(&key_event(Key::F9, Modifiers::NONE, false)),
            Some(Breakpoint)
        );
        assert_eq!(
            shortcut(&key_event(Key::F11, Modifiers::SHIFT, false)),
            Some(Flash)
        );
    }

    #[test]
    fn about_window_blocks_tools_like_shortcuts() {
        let mut desk = Desk::new(&egui::Context::default());
        assert!(!desk.toolbar.help_open());
        assert!(desk.available(Layout));
        desk.toolbar.about = true;
        assert!(desk.toolbar.help_open());
        assert!(!desk.available(Layout));
        assert!(desk.available(Help));
        desk.toolbar.about = false;
        assert!(!desk.toolbar.help_open());
        assert!(desk.available(Layout));
    }

    #[test]
    fn firmware_picker_works_without_a_paused_session() {
        let mut desk = Desk::new(&egui::Context::default());
        assert!(desk.available(Flash) && !desk.available(Verify));
        desk.state = State::Running;
        desk.traces.live = true;
        desk.breakpoints.insert(0x0800_0000);
        assert!(desk.available(Flash) && !desk.available(Verify));
        desk.busy = true;
        assert!(desk.available(Flash));
        assert_eq!(
            shortcut(&key_event(Key::F11, Modifiers::CTRL, false)),
            Some(Verify)
        );
    }

    #[test]
    fn reset_is_available_while_running_but_not_during_sampling() {
        let mut desk = Desk::new(&egui::Context::default());
        assert!(!desk.available(Reset));
        desk.state = State::Running;
        assert!(desk.available(Reset));
        desk.traces.live = true;
        assert!(!desk.available(Reset));
        desk.traces.live = false;
        desk.state = State::Halted {
            pc: 0x0800_0000,
            sp: 0,
            reason: String::new(),
        };
        assert!(desk.available(Reset));
        desk.state = State::Unknown;
        assert!(!desk.available(Reset));
    }

    #[test]
    fn step_modes_keep_into_and_over_distinct() {
        assert_eq!(Into.step(false), Step::Into);
        assert_eq!(Over.step(false), Step::Over);
        assert_eq!(Into.step(true), Step::Instruction);
        assert_eq!(Over.step(true), Step::InstructionOver);
        assert_eq!(Out.step(true), Out.step(false));
    }

    #[test]
    fn toolbar_respects_target_state_and_source_availability() {
        let ctx = egui::Context::default();
        let mut desk = Desk::new(&ctx);
        let mut dock = layout();
        let mut frame = |desk: &mut Desk, event| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1400., 800.),
                )),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("controls").show(ctx, |ui| desk.toolbar(ui, &mut dock));
            });
        };
        assert!(!desk.available(Continue) && !desk.available(Pause));
        frame(&mut desk, key_event(Key::F8, Modifiers::NONE, false));
        assert!(!desk.busy);
        frame(&mut desk, key_event(Key::M, Modifiers::CTRL, false));
        assert!(desk.toolbar.instruction);
        desk.state = State::Running;
        assert!(!desk.available(Continue) && desk.available(Pause));
        desk.state = State::Halted {
            pc: 0x0800_0000,
            sp: 0,
            reason: String::new(),
        };
        desk.toolbar.instruction = false;
        assert!(desk.available(Continue) && !desk.available(Pause));
        assert!(desk.instruction_only() && !desk.available(Mode));
        assert!(desk.available(Over) && !desk.available(Out));
        desk.busy = true;
        assert!(!desk.available(Continue) && !desk.available(Over));
    }
}
