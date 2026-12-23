use super::*;
use std::collections::BTreeMap;
use std::sync::mpsc;
type Functions = BTreeMap<String, u64>;
type Import = anyhow::Result<(Vec<u8>, Functions)>;

pub(super) struct Dialog {
    path: PathBuf,
    format: FlashFormat,
    loading: Option<mpsc::Receiver<Import>>,
    data: Option<Import>,
    entry: String,
    base: String,
    chip: String,
}

fn parse_base(text: &str) -> Option<u64> {
    let text = text.trim();
    let s = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u32::from_str_radix(s, 16).ok().map(u64::from)
}

pub(super) fn entry_input(ui: &mut Ui, entry: &mut String, functions: Option<&Functions>) {
    ui.add(
        egui::TextEdit::singleline(entry)
            .desired_width(95.)
            .hint_text("复位入口"),
    )
    .on_hover_text("输入函数名或 0x 地址。留空停在复位入口，不执行启动代码。");
    ComboBox::from_id_salt("entry")
        .width(22.)
        .selected_text("")
        .show_ui(ui, |ui| {
            ui.selectable_value(entry, String::new(), "复位入口（汇编）");
            for name in ["main", "Reset_Handler"] {
                ui.selectable_value(entry, name.to_owned(), name);
            }
            if let Some(functions) = functions {
                let query = entry.to_ascii_lowercase();
                for name in functions
                    .keys()
                    .filter(|s| {
                        !matches!(s.as_str(), "main" | "Reset_Handler")
                            && (matches!(query.as_str(), "main" | "reset_handler" | "")
                                || s.to_ascii_lowercase().contains(&query))
                    })
                    .take(150)
                {
                    ui.selectable_value(entry, name.clone(), name);
                }
            }
        })
        .response
        .on_hover_text("选择停点，可输入部分函数名筛选");
}

impl Desk {
    pub(super) fn pick_firmware(&mut self) {
        let Some(path) = FileDialog::new()
            .add_filter(
                "固件",
                &[
                    "elf", "axf", "out", "hex", "ihex", "ihx", "s19", "s28", "s37", "srec",
                    "srecord", "mot", "s68", "s32", "bin",
                ],
            )
            .add_filter("ARM ELF", &["elf", "axf", "out"])
            .add_filter("Intel HEX", &["hex", "ihex", "ihx"])
            .add_filter(
                "Motorola S-record",
                &["s19", "s28", "s37", "srec", "srecord", "mot", "s68", "s32"],
            )
            .add_filter("Binary", &["bin"])
            .pick_file()
        else {
            return;
        };
        let format = match FlashFormat::detect(&path) {
            Ok(v) => v,
            Err(e) => {
                self.note(Tone::Error, e.to_string());
                return;
            }
        };
        let base = if matches!(format, FlashFormat::Bin(_)) {
            default_base(self.chip.trim())
                .map(|a| format!("0x{a:08X}"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let (tx, rx) = mpsc::channel();
        let source = path.clone();
        std::thread::spawn(move || {
            let result = (|| -> Import {
                let bytes = read_firmware(&source, format)?;
                let functions = if format == FlashFormat::Elf {
                    crate::image::elf_functions(&crate::image::arm_elf(&bytes)?)
                } else {
                    Functions::new()
                };
                Ok((bytes, functions))
            })();
            let _ = tx.send(result);
        });
        self.program = Some(Dialog {
            path,
            loading: Some(rx),
            entry: self.entry.clone(),
            data: None,
            format,
            base,
            chip: self.chip.clone(),
        });
        if !self.connected() && self.probes.is_empty() && !self.busy {
            self.submit(Command::Scan)
        }
    }

    pub(super) fn program_dialog(&mut self, ctx: &egui::Context, dock: &mut DockState<Tab>) {
        let Some(mut dlg) = self.program.take() else {
            return;
        };
        if let Some(rx) = &dlg.loading {
            match rx.try_recv() {
                Ok(data) => {
                    dlg.data = Some(data);
                    dlg.loading = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(60))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    dlg.data = Some(Err(anyhow::anyhow!("读取文件失败")));
                    dlg.loading = None;
                }
            }
        }
        let response = egui::Modal::new(egui::Id::new("flash_dialog"))
            .show(ctx, |ui| self.program_content(ui, &mut dlg));
        let (start, cancel) = response.inner;
        if start {
            let Some(Ok((bytes, _))) = dlg.data else {
                return;
            };
            let attach = if self.connected() {
                None
            } else {
                Some((
                    self.probes[self.selected].clone(),
                    self.chip.trim().into(),
                    self.speed,
                ))
            };
            self.entry = dlg.entry.trim().into();
            if let Some(pos) = dock.find_tab(&Tab::Source) {
                dock.set_active_tab(pos);
            }
            self.submit(Command::Program(ProgramRequest {
                path: dlg.path,
                bytes,
                format: dlg.format,
                entry: self.entry.clone(),
                attach,
            }));
        } else if !cancel && !response.should_close() {
            self.program = Some(dlg);
        }
    }

    fn program_content(&mut self, ui: &mut Ui, dlg: &mut Dialog) -> (bool, bool) {
        ui.set_width(480.);
        ui.heading("烧写并校验");
        ui.add_space(6.);
        ui.colored_label(pal().blue, dlg.path.display().to_string());
        let functions = match &dlg.data {
            Some(Ok((bytes, functions))) => {
                ui.weak(format!("已导入 {} 字节", bytes.len()));
                Some(functions)
            }
            Some(Err(e)) => {
                ui.colored_label(pal().red, format!("导入失败  {e:#}"));
                None
            }
            None => {
                ui.label("正在导入文件…");
                None
            }
        };
        ui.separator();
        let mut ready =
            functions.is_some() && !self.busy && !self.failed && self.confirmation.is_none();
        if self.connected() {
            ui.label(format!("已连接   {}    {} kHz", self.chip, self.actual));
        } else {
            ui.horizontal(|ui| {
                ui.label("探针");
                ComboBox::from_id_salt("flash_probe")
                    .width(300.)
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
                if ui.add_enabled(!self.busy, Button::new("扫描")).clicked() {
                    self.submit(Command::Scan);
                    ready = false;
                }
            });
            ui.horizontal(|ui| {
                ui.label("芯片");
                self.chip_picker(ui);
                ui.add(
                    egui::DragValue::new(&mut self.speed)
                        .range(1..=50000)
                        .suffix(" kHz"),
                );
            });
            ready &= self.probes.get(self.selected).is_some() && !self.chip.trim().is_empty();
            if self.probes.is_empty() && !self.busy {
                ui.colored_label(pal().amber, "请连接 SWD 探针后点击扫描");
            }
        }
        if matches!(dlg.format, FlashFormat::Bin(_)) {
            if dlg.chip != self.chip {
                dlg.chip = self.chip.clone();
                dlg.base = default_base(self.chip.trim())
                    .map(|at| format!("0x{at:08X}"))
                    .unwrap_or_default();
            }
            ui.horizontal(|ui| {
                ui.label("BIN 起始地址");
                ui.add(
                    egui::TextEdit::singleline(&mut dlg.base)
                        .desired_width(135.)
                        .hint_text("0x…"),
                );
                if ui.button("芯片默认地址").clicked() {
                    dlg.base = default_base(self.chip.trim())
                        .map(|a| format!("0x{a:08X}"))
                        .unwrap_or_default();
                }
            });
            if let Some(a) = parse_base(&dlg.base) {
                dlg.format = FlashFormat::Bin(a)
            } else {
                ready = false;
                ui.colored_label(pal().amber, "请核对芯片型号并输入十六进制起始地址");
            }
        }
        ui.horizontal(|ui| {
            ui.label("复位后停在");
            entry_input(ui, &mut dlg.entry, functions);
        });
        let entry = dlg.entry.trim();
        if entry.is_empty() {
            ui.weak("停在复位入口并显示汇编，不运行启动代码。");
        } else if entry.starts_with("0x") || entry.starts_with("0X") {
            if parse_base(entry).is_none() {
                ui.colored_label(pal().red, "停点地址无效");
                ready = false;
            } else {
                ui.weak("复位后运行到指定的硬件断点。");
            }
        } else if let Some(at) = functions.and_then(|f| f.get(entry)) {
            ui.weak(format!("函数地址 0x{at:08X}，停机后自动定位源码。"));
        } else if functions.is_some() {
            ui.weak(format!(
                "未找到 {entry}，将停在复位入口并显示汇编。也可指定 0x 地址。"
            ));
        }
        ui.separator();
        ui.colored_label(
            pal().amber,
            "将暂停目标、停止采样并清除本会话断点。\n擦写涉及的 Flash 扇区，校验通过后复位。",
        );
        if self.busy {
            ui.label("正在等待当前操作完成…");
        }
        if self.failed {
            ui.colored_label(pal().red, "调试线程已停止，请重新启动程序");
        }
        ui.horizontal(|ui| {
            let cancel = ui.button("取消").clicked();
            let button = Button::new(RichText::new("确认烧写").color(pal().amber));
            (ui.add_enabled(ready, button).clicked(), cancel)
        })
        .inner
    }
}
