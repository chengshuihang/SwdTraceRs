use super::*;
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct Panel {
    catalog: Option<svd::Catalog>,
    loading: Option<mpsc::Receiver<anyhow::Result<svd::Catalog>>>,
    bound_chip: String,
    filter: String,
    selected: usize,
    error: String,
    pub(super) value: Option<(u64, u32)>,
}

impl Desk {
    pub(super) fn svd_panel(&mut self, ui: &mut Ui) -> bool {
        let panel = &mut self.peripherals;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(panel.loading.is_none(), Button::new("导入 SVD…"))
                .clicked()
            {
                if let Some(path) = FileDialog::new()
                    .add_filter("CMSIS-SVD", &["svd", "xml"])
                    .pick_file()
                {
                    let (tx, rx) = mpsc::channel();
                    let ctx = ui.ctx().clone();
                    panel.loading = Some(rx);
                    panel.error.clear();
                    std::thread::spawn(move || {
                        let _ = tx.send(svd::Catalog::load(&path));
                        ctx.request_repaint();
                    });
                }
            }
            if panel.catalog.is_some() && ui.button("卸载").clicked() {
                panel.catalog = None;
                panel.value = None;
                self.inspect.peripheral_value.clear();
            }
            if panel.loading.is_some() {
                ui.spinner();
            }
        });
        if let Some(rx) = panel.loading.as_ref() {
            match rx.try_recv() {
                Ok(result) => {
                    panel.loading = None;
                    match result {
                        Ok(catalog) => {
                            let prefix = catalog
                                .device
                                .trim_end_matches(['x', 'X', '*'])
                                .to_ascii_uppercase();
                            panel.bound_chip = if !prefix.is_empty()
                                && self.chip.to_ascii_uppercase().starts_with(&prefix)
                            {
                                self.chip.clone()
                            } else {
                                String::new()
                            };
                            panel.catalog = Some(catalog);
                            panel.filter.clear();
                            panel.selected = 0;
                            panel.value = None;
                        }
                        Err(e) => panel.error = format!("{e:#}"),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    panel.loading = None;
                    panel.error = "解析 SVD 失败".into();
                }
            }
        }
        if !panel.error.is_empty() {
            ui.colored_label(RED, &panel.error);
        }
        let Some(catalog) = &panel.catalog else {
            return false;
        };
        ui.colored_label(
            BLUE,
            format!(
                "{}  ·  {} 个寄存器",
                catalog.device,
                catalog.registers.len()
            ),
        );
        if panel.bound_chip != self.chip {
            ui.colored_label(AMBER, "请核对 SVD 与目标型号，确认前仅浏览。");
            if ui.button(format!("确认用于 {}", self.chip)).clicked() {
                panel.bound_chip = self.chip.clone();
            }
        }
        ui.add(egui::TextEdit::singleline(&mut panel.filter).hint_text("外设、寄存器或地址"));
        let filter = panel.filter.trim().to_ascii_lowercase();
        let matches = |r: &svd::Register| {
            filter.is_empty()
                || r.name.to_ascii_lowercase().contains(&filter)
                || format!("0x{:08x}", r.address).contains(&filter)
        };
        if !matches(&catalog.registers[panel.selected]) {
            let Some(i) = catalog.registers.iter().position(matches) else {
                ui.weak("无匹配寄存器");
                return true;
            };
            panel.selected = i;
            panel.value = None;
        }
        ComboBox::from_id_salt("svd-register")
            .width(ui.available_width())
            .truncate()
            .selected_text(&catalog.registers[panel.selected].name)
            .show_ui(ui, |ui| {
                for (i, r) in catalog
                    .registers
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| matches(r))
                {
                    if ui
                        .selectable_value(&mut panel.selected, i, &r.name)
                        .changed()
                    {
                        panel.value = None;
                    }
                }
            });
        let reg = &catalog.registers[panel.selected];
        let ready = self.state.halted()
            && !self.busy
            && panel.bound_chip == self.chip
            && reg.blocked.is_none();
        let mut read = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, Button::new("读取寄存器"))
                .on_hover_text("手动读取一次，请先确认外设时钟已启用")
                .clicked()
            {
                panel.value = None;
                read = Some(reg.clone());
            }
            ui.monospace(format!(
                "0x{:08X} · {} 位 · {}",
                reg.address, reg.bits, reg.access
            ));
        });
        if let Some(reason) = reg.blocked {
            ui.colored_label(AMBER, reason);
        }
        let value = panel.value.filter(|v| v.0 == reg.address).map(|v| v.1);
        if let Some(v) = value {
            ui.colored_label(GREEN, format!("0x{v:08X}"));
        }
        ScrollArea::vertical().show(ui, |ui| {
            ui.weak(&reg.description);
            for f in &reg.fields {
                let bits = if f.width == 1 {
                    format!("[{}]", f.offset)
                } else {
                    format!("[{}:{}]", f.offset + f.width - 1, f.offset)
                };
                let s = value
                    .map(|v| format!(" = 0x{:X}", f.value(v)))
                    .unwrap_or_default();
                ui.monospace(format!("{bits}  {}{s}", f.name))
                    .on_hover_text(&f.description);
            }
        });
        if let Some(r) = read {
            self.act(Action::SvdRead(r));
        }
        true
    }
}
