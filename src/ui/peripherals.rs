use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{mpsc, Arc};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Radix {
    #[default]
    Hex,
    Bin,
    Dec,
}

#[derive(Default, Clone)]
pub(super) struct ReadEntry {
    pub value: Option<u32>,
    pub prev: Option<u32>,
    pub error: Option<String>,
    pub stale: bool,
}

impl ReadEntry {
    fn changed(&self) -> bool {
        matches!((self.value, self.prev), (Some(a), Some(b)) if a != b)
    }
}

#[derive(Default)]
pub(super) struct Panel {
    catalog: Option<Arc<svd::Catalog>>,
    loading: Option<mpsc::Receiver<anyhow::Result<svd::Catalog>>>,
    bound_chip: String,
    filter: String,
    error: String,
    expanded: BTreeSet<String>,
    expanded_regs: BTreeSet<String>,
    pinned: BTreeSet<String>,
    values: BTreeMap<String, ReadEntry>,
    auto_refresh: bool,
    auto_pending: bool,
    radix: Radix,
}

enum CatalogRef {
    Owned(Arc<svd::Catalog>),
    Builtin(&'static svd::Catalog),
}

impl std::ops::Deref for CatalogRef {
    type Target = svd::Catalog;
    fn deref(&self) -> &svd::Catalog {
        match self {
            Self::Owned(c) => c,
            Self::Builtin(c) => c,
        }
    }
}

impl Panel {
    pub(super) fn reset_session(&mut self) {
        self.values.clear();
        self.auto_pending = false;
    }

    pub(super) fn on_chip_changed(&mut self) {
        self.values.clear();
        self.bound_chip.clear();
        self.auto_pending = false;
    }

    pub(super) fn on_state(&mut self, halted: bool) {
        for entry in self.values.values_mut() {
            entry.stale = true;
        }
        if halted && self.auto_refresh {
            self.auto_pending = true;
        }
    }

    pub(super) fn apply(&mut self, results: Vec<PeripheralValue>) {
        for r in results {
            let entry = self.values.entry(r.key).or_default();
            match r.value {
                Ok(v) => {
                    entry.prev = entry.value;
                    entry.value = Some(v);
                    entry.error = None;
                    entry.stale = false;
                }
                Err(msg) => {
                    entry.error = Some(msg);
                    entry.stale = true;
                }
            }
        }
    }

    pub(super) fn take_auto_action(&mut self, chip: &str, builtin: bool) -> Option<Action> {
        if !self.auto_pending {
            return None;
        }
        self.auto_pending = false;
        if !self.auto_refresh {
            return None;
        }
        let (catalog, using_builtin) = match &self.catalog {
            Some(c) => {
                if self.bound_chip != chip {
                    return None;
                }
                (CatalogRef::Owned(c.clone()), false)
            }
            None if builtin => (CatalogRef::Builtin(crate::debug::svd::Catalog::builtin_gpio()), true),
            None => return None,
        };
        let mut regs = Vec::new();
        let mut seen = BTreeSet::new();
        for p in &catalog.peripherals {
            let open = self.expanded.contains(&p.name);
            for r in &p.registers {
                if (open || self.pinned.contains(&r.name)) && seen.insert(r.name.clone()) {
                    regs.push(r);
                }
            }
        }
        read_action(regs, using_builtin)
    }
}

fn read_action(regs: Vec<&svd::Register>, using_builtin: bool) -> Option<Action> {
    let regs: Vec<&svd::Register> = regs
        .into_iter()
        .filter(|r| r.blocked.is_none())
        .collect();
    if regs.is_empty() {
        return None;
    }
    if using_builtin {
        Some(Action::Peripheral(
            regs.into_iter().map(|r| r.name.clone()).collect(),
        ))
    } else {
        Some(Action::SvdReadBatch(
            regs.into_iter().cloned().collect(),
        ))
    }
}

fn format_value(v: u32, radix: Radix) -> String {
    match radix {
        Radix::Hex => format!("0x{v:08X}"),
        Radix::Bin => format!("0b{v:032b}"),
        Radix::Dec => format!("{v}"),
    }
}

fn format_field(v: u32, f: &svd::Field, radix: Radix) -> String {
    match radix {
        Radix::Hex => format!("0x{v:X}"),
        Radix::Bin => format!("0b{v:0width$b}", width = f.width as usize),
        Radix::Dec => format!("{v}"),
    }
}

fn field_hover(f: &svd::Field) -> String {
    let mut text = if f.description.is_empty() {
        f.name.clone()
    } else {
        format!("{}\n{}", f.name, f.description)
    };
    for e in &f.enums {
        let value = e
            .value
            .map(|v| format!("{v}"))
            .unwrap_or_else(|| "其它".into());
        text.push_str(&format!("\n{value} = {}", e.name));
        if !e.description.is_empty() {
            text.push_str(&format!("：{}", e.description));
        }
    }
    text
}

fn value_widget(ui: &mut Ui, entry: Option<&ReadEntry>, radix: Radix) {
    match entry {
        None => {
            ui.monospace(RichText::new("—").color(pal().muted));
        }
        Some(entry) => {
            if let Some(v) = entry.value {
                let text = format_value(v, radix);
                let color = if entry.stale {
                    pal().muted
                } else if entry.changed() {
                    pal().amber
                } else {
                    pal().green
                };
                let resp = ui.monospace(RichText::new(text).color(color));
                if entry.changed() {
                    let old = entry.prev.map(|p| format_value(p, radix)).unwrap_or_default();
                    let _ = resp.on_hover_text(format!(
                        "较上次读取变化：{old} → {}",
                        format_value(v, radix)
                    ));
                } else if entry.stale {
                    let _ = resp.on_hover_text("停机现场已变化，显示的是上一次读取值");
                }
            } else {
                ui.monospace(RichText::new("—").color(if entry.error.is_some() {
                    pal().red
                } else {
                    pal().muted
                }));
            }
            if let Some(err) = &entry.error {
                ui.colored_label(pal().red, "读取失败").on_hover_text(err);
            }
        }
    }
}

fn peripheral_matches(p: &svd::Peripheral, filter: &str) -> bool {
    filter.is_empty()
        || p.name.to_ascii_lowercase().contains(filter)
        || p.description.to_ascii_lowercase().contains(filter)
        || format!("0x{:08x}", p.base_address).contains(filter)
}

fn register_matches(r: &svd::Register, filter: &str) -> bool {
    filter.is_empty()
        || r.name.to_ascii_lowercase().contains(filter)
        || r.short_name.to_ascii_lowercase().contains(filter)
        || format!("0x{:08x}", r.address).contains(filter)
}

impl Desk {
    pub(super) fn svd_panel(&mut self, ui: &mut Ui) -> bool {
        let stopped = self.state.halted() && !self.busy;
        let builtin_gpio = self.target.builtin_gpio();
        let chip = self.chip.clone();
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
                panel.bound_chip.clear();
                panel.filter.clear();
                panel.expanded.clear();
                panel.expanded_regs.clear();
                panel.pinned.clear();
                panel.values.clear();
                panel.auto_pending = false;
            }
            if panel.loading.is_some() {
                ui.spinner();
            }
            if panel.catalog.is_some() || builtin_gpio {
                ui.separator();
                ui.checkbox(&mut panel.auto_refresh, "停机自动刷新").on_hover_text(
                    "目标每次停机时自动读取已展开外设与关注寄存器中无副作用的项；默认保持手动读取",
                );
                ComboBox::from_id_salt("svd-radix")
                    .selected_text(match panel.radix {
                        Radix::Hex => "十六进制",
                        Radix::Bin => "二进制",
                        Radix::Dec => "十进制",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut panel.radix, Radix::Hex, "十六进制");
                        ui.selectable_value(&mut panel.radix, Radix::Bin, "二进制");
                        ui.selectable_value(&mut panel.radix, Radix::Dec, "十进制");
                    });
                if ui
                    .add_enabled(!panel.expanded.is_empty(), Button::new("全部折叠"))
                    .clicked()
                {
                    panel.expanded.clear();
                }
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
                                && chip.to_ascii_uppercase().starts_with(&prefix)
                            {
                                chip.clone()
                            } else {
                                String::new()
                            };
                            panel.catalog = Some(Arc::new(catalog));
                            panel.filter.clear();
                            panel.expanded.clear();
                            panel.expanded_regs.clear();
                            panel.pinned.clear();
                            panel.values.clear();
                            panel.auto_pending = false;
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
            ui.colored_label(pal().red, &panel.error);
        }
        let (catalog, using_builtin) = match &panel.catalog {
            Some(c) => (CatalogRef::Owned(c.clone()), false),
            None if builtin_gpio => (
                CatalogRef::Builtin(crate::debug::svd::Catalog::builtin_gpio()),
                true,
            ),
            None => {
                ui.weak("请导入该芯片的 CMSIS-SVD 文件。");
                return false;
            }
        };
        let bound = using_builtin || panel.bound_chip == chip;
        let ready = stopped && bound;

        if using_builtin {
            ui.colored_label(
                pal().blue,
                format!(
                    "{}  ·  {} 个寄存器  ·  内置只读 GPIO 视图",
                    catalog.device,
                    catalog.register_count()
                ),
            );
            ui.weak("仅手动读取。GPIO 时钟关闭时跳过访问。");
        } else {
            ui.colored_label(
                pal().blue,
                format!(
                    "{}  ·  {} 个外设  ·  {} 个寄存器",
                    catalog.device,
                    catalog.peripherals.len(),
                    catalog.register_count()
                ),
            );
            if panel.bound_chip != chip {
                ui.colored_label(pal().amber, "请核对 SVD 与目标型号，确认前仅浏览。");
                if ui.button(format!("确认用于 {chip}")).clicked() {
                    panel.bound_chip = chip.clone();
                }
            }
        }
        ui.add(
            egui::TextEdit::singleline(&mut panel.filter)
                .hint_text("外设、寄存器或地址")
                .desired_width(f32::INFINITY),
        );
        let filter = panel.filter.trim().to_ascii_lowercase();
        let mut action = None;

        if !panel.pinned.is_empty() {
            ui.horizontal(|ui| {
                ui.strong("关注");
                ui.weak(format!("{} 个寄存器", panel.pinned.len()));
            });
            for key in panel.pinned.iter().cloned().collect::<Vec<_>>() {
                let Some(reg) = catalog.find(&key) else {
                    continue;
                };
                ui.horizontal(|ui| {
                    if ui
                        .add(Button::new("★").frame(false))
                        .on_hover_text("取消关注")
                        .clicked()
                    {
                        panel.pinned.remove(&key);
                    }
                    ui.monospace(&reg.name)
                        .on_hover_text(if reg.description.is_empty() {
                            reg.name.clone()
                        } else {
                            reg.description.clone()
                        });
                    value_widget(ui, panel.values.get(&key), panel.radix);
                    let can_read = ready && reg.blocked.is_none();
                    if ui
                        .add_enabled(can_read, Button::new("读"))
                        .on_disabled_hover_text(if ready {
                            reg.blocked.unwrap_or("不可读取")
                        } else {
                            "请先连接并暂停目标，且确认 SVD 型号匹配"
                        })
                        .clicked()
                    {
                        panel.auto_pending = false;
                        action = read_action(vec![reg], using_builtin);
                    }
                    if let Some(reason) = reg.blocked {
                        ui.colored_label(pal().amber, "不可读").on_hover_text(reason);
                    }
                });
            }
            ui.separator();
        }

        let mut shown = false;
        ScrollArea::vertical().show(ui, |ui| {
            for p in &catalog.peripherals {
                let p_match = peripheral_matches(p, &filter);
                if !filter.is_empty()
                    && !p_match
                    && !p.registers.iter().any(|r| register_matches(r, &filter))
                {
                    continue;
                }
                shown = true;
                let open = if filter.is_empty() {
                    panel.expanded.contains(&p.name)
                } else {
                    true
                };
                ui.horizontal(|ui| {
                    let arrow = if open { "▾" } else { "▸" };
                    if ui
                        .add(Button::new(arrow).frame(false))
                        .on_hover_text("展开/折叠外设")
                        .clicked()
                    {
                        if panel.expanded.contains(&p.name) {
                            panel.expanded.remove(&p.name);
                        } else {
                            panel.expanded.insert(p.name.clone());
                        }
                    }
                    let mut head = ui.strong(&p.name);
                    if !p.description.is_empty() {
                        head = head.on_hover_text(&p.description);
                    }
                    let _ = head;
                    ui.monospace(format!("@ 0x{:08X}", p.base_address));
                    let readable: Vec<&svd::Register> = p
                        .registers
                        .iter()
                        .filter(|r| r.blocked.is_none())
                        .collect();
                    if ui
                        .add_enabled(
                            ready && !readable.is_empty(),
                            Button::new("读取整组"),
                        )
                        .on_hover_text("读取本组全部可读寄存器，自动跳过只写及有副作用的寄存器")
                        .on_disabled_hover_text(if !ready {
                            "请先连接并暂停目标，且确认 SVD 型号匹配"
                        } else {
                            "该外设没有可读寄存器"
                        })
                        .clicked()
                    {
                        panel.auto_pending = false;
                        action = read_action(readable, using_builtin);
                    }
                });
                if !open {
                    continue;
                }
                let show_all = filter.is_empty() || p_match;
                ui.indent(format!("periph-{}", p.name), |ui| {
                    for r in &p.registers {
                        if !show_all && !register_matches(r, &filter) {
                            continue;
                        }
                        let reg_open = panel.expanded_regs.contains(&r.name);
                        ui.horizontal(|ui| {
                            if r.fields.is_empty() {
                                ui.add_space(16.);
                            } else if ui
                                .add(Button::new(if reg_open { "▾" } else { "▸" }).frame(false))
                                .on_hover_text("展开/折叠位域")
                                .clicked()
                            {
                                if reg_open {
                                    panel.expanded_regs.remove(&r.name);
                                } else {
                                    panel.expanded_regs.insert(r.name.clone());
                                }
                            }
                            let pinned = panel.pinned.contains(&r.name);
                            if ui
                                .add(Button::new(if pinned { "★" } else { "☆" }).frame(false))
                                .on_hover_text(if pinned {
                                    "取消关注"
                                } else {
                                    "关注此寄存器"
                                })
                                .clicked()
                            {
                                if pinned {
                                    panel.pinned.remove(&r.name);
                                } else {
                                    panel.pinned.insert(r.name.clone());
                                }
                            }
                            ui.monospace(&r.short_name)
                                .on_hover_text(format!(
                                    "{}  @ 0x{:08X}  {} 位  {}\n{}",
                                    r.name, r.address, r.bits, r.access, r.description
                                ));
                            ui.weak(format!("+0x{:X}", r.offset));
                            value_widget(ui, panel.values.get(&r.name), panel.radix);
                            if let Some(reason) = r.blocked {
                                ui.colored_label(pal().amber, "不可读").on_hover_text(reason);
                            }
                            let can_read = ready && r.blocked.is_none();
                            if ui
                                .add_enabled(can_read, Button::new("读"))
                                .on_disabled_hover_text(if !ready {
                                    "请先连接并暂停目标，且确认 SVD 型号匹配"
                                } else {
                                    r.blocked.unwrap_or("不可读取")
                                })
                                .clicked()
                            {
                                panel.auto_pending = false;
                                action = read_action(vec![r], using_builtin);
                            }
                        });
                        if reg_open {
                            let entry = panel.values.get(&r.name);
                            let val = entry.and_then(|e| e.value);
                            let prev = entry.and_then(|e| e.prev);
                            let stale = entry.is_some_and(|e| e.stale);
                            ui.indent(format!("fields-{}", r.name), |ui| {
                                if !r.description.is_empty() {
                                    ui.weak(&r.description);
                                }
                                if r.fields.is_empty() {
                                    ui.weak("该寄存器没有位域定义");
                                }
                                for f in &r.fields {
                                    let bits = if f.width == 1 {
                                        format!("[{}]", f.offset)
                                    } else {
                                        format!("[{}:{}]", f.offset + f.width - 1, f.offset)
                                    };
                                    ui.horizontal(|ui| {
                                        ui.monospace(format!("{bits:>7}  {}", f.name))
                                            .on_hover_text(field_hover(f));
                                        match val {
                                            Some(v) => {
                                                let fv = f.value(v);
                                                let changed = prev
                                                    .is_some_and(|p| f.value(p) != fv);
                                                let color = if stale {
                                                    pal().muted
                                                } else if changed {
                                                    pal().amber
                                                } else {
                                                    pal().green
                                                };
                                                let resp = ui.monospace(
                                                    RichText::new(format_field(
                                                        fv,
                                                        f,
                                                        panel.radix,
                                                    ))
                                                    .color(color),
                                                );
                                                if changed {
                                                    let old = prev
                                                        .map(|p| {
                                                            format_field(
                                                                f.value(p),
                                                                f,
                                                                panel.radix,
                                                            )
                                                        })
                                                        .unwrap_or_default();
                                                    let _ = resp.on_hover_text(format!(
                                                        "较上次读取变化：{old} → {}",
                                                        format_field(fv, f, panel.radix)
                                                    ));
                                                }
                                                if let Some(meaning) = f.meaning(fv) {
                                                    ui.colored_label(
                                                        if changed { pal().amber } else { pal().blue },
                                                        meaning,
                                                    );
                                                }
                                            }
                                            None => {
                                                ui.monospace(
                                                    RichText::new("—").color(pal().muted),
                                                );
                                            }
                                        }
                                    });
                                }
                            });
                        }
                    }
                });
            }
            if !shown {
                ui.weak("无匹配寄存器");
            }
        });
        if let Some(a) = action {
            self.act(a);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_entries_track_changes_errors_and_staleness() {
        let mut panel = Panel::default();
        panel.apply(vec![PeripheralValue {
            key: "GPIOA.MODER".into(),
            value: Ok(0x1234),
        }]);
        let e = panel.values.get("GPIOA.MODER").unwrap();
        assert_eq!(e.value, Some(0x1234));
        assert!(!e.changed());
        assert!(!e.stale);

        panel.on_state(true);
        assert!(panel.values.get("GPIOA.MODER").unwrap().stale);
        panel.apply(vec![PeripheralValue {
            key: "GPIOA.MODER".into(),
            value: Ok(0x5678),
        }]);
        let e = panel.values.get("GPIOA.MODER").unwrap();
        assert_eq!(e.value, Some(0x5678));
        assert_eq!(e.prev, Some(0x1234));
        assert!(e.changed());
        assert!(!e.stale);

        panel.apply(vec![PeripheralValue {
            key: "GPIOA.MODER".into(),
            value: Err("GPIO clock is disabled".into()),
        }]);
        let e = panel.values.get("GPIOA.MODER").unwrap();
        assert_eq!(e.value, Some(0x5678));
        assert!(e.error.is_some());
        assert!(e.stale);
    }
}
