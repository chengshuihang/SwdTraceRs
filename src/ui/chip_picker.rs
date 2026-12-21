use super::*;

#[derive(Default)]
pub(super) struct Picker {
    popup: Option<egui::Id>,
    query: String,
    vendor: Option<&'static str>,
}

impl Desk {
    pub(super) fn chip_picker(&mut self, ui: &mut Ui) {
        let id = ui.id().with("target-picker");
        let opening = self.picker.popup != Some(id);
        let mut selected = None;
        let combo = ComboBox::from_id_salt("target-chip")
            .width(157.)
            .height(344.)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .truncate()
            .selected_text(RichText::new(&self.chip).color(BLUE))
            .show_ui(ui, |ui| {
                let picker = &mut self.picker;
                if opening {
                    picker.popup = Some(id);
                    picker.query.clear();
                    picker.vendor = None;
                }
                ui.set_width(446.);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut picker.query)
                        .desired_width(f32::INFINITY)
                        .hint_text("搜索型号或封装，例如 F407、H743VI、nRF52")
                        .return_key(None::<egui::KeyboardShortcut>),
                );
                if opening {
                    search.request_focus();
                }
                let enter = search.has_focus()
                    && !ime_committing(ui)
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let query = picker.query.trim().to_ascii_lowercase();
                let groups = catalog::targets();
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(184., 248.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.weak("芯片厂商");
                            ScrollArea::vertical()
                                .id_salt("vendors")
                                .max_height(222.)
                                .show(ui, |ui| {
                                    ui.selectable_value(&mut picker.vendor, None, "全部厂商");
                                    for (vendor, models) in groups {
                                        let chosen = picker.vendor == Some(vendor.as_str());
                                        if !chosen && !models.iter().any(|m| m.matches(&query)) {
                                            continue;
                                        }
                                        let r = ui.add(
                                            egui::Button::new(vendor)
                                                .selected(chosen)
                                                .frame(chosen)
                                                .truncate(),
                                        );
                                        if r.on_hover_text(vendor).clicked() {
                                            picker.vendor = Some(vendor);
                                        }
                                    }
                                });
                        },
                    );
                    ui.separator();
                    ui.vertical(|ui| {
                        let chips: Vec<_> = groups
                            .iter()
                            .filter(|(vendor, _)| {
                                picker.vendor.is_none_or(|v| v == vendor.as_str())
                            })
                            .flat_map(|(_, chips)| chips)
                            .filter(|chip| chip.matches(&query))
                            .collect();
                        ui.weak(format!("目标芯片  ·  {} 个型号", chips.len()));
                        if chips.is_empty() {
                            ui.label("无匹配型号");
                        }
                        if enter {
                            selected = if chips.len() == 1 {
                                Some(chips[0].name.as_str())
                            } else {
                                catalog::exact(&query)
                                    .filter(|n| chips.iter().any(|c| c.name == *n))
                            };
                            if selected.is_none() {
                                search.request_focus();
                            }
                        }
                        ScrollArea::vertical()
                            .id_salt(("chips", picker.vendor, &query))
                            .max_height(222.)
                            .show_rows(ui, 22., chips.len(), |ui, range| {
                                for i in range {
                                    let chip = chips[i];
                                    let current = chip.name == self.chip;
                                    let r = ui.add_sized(
                                        [ui.available_width(), 22.],
                                        egui::SelectableLabel::new(current, &chip.name),
                                    );
                                    if r.clicked() {
                                        selected = Some(chip.name.as_str());
                                    }
                                    r.on_hover_ui(|ui| {
                                        ui.strong(&chip.name);
                                        if !chip.packages.is_empty() {
                                            ui.label(chip.packages.join("  "));
                                        }
                                    });
                                }
                            });
                    });
                });
                if selected.is_some() {
                    search.surrender_focus();
                    ui.memory_mut(|mem| mem.close_popup());
                }
            });
        if combo.inner.is_none() && self.picker.popup == Some(id) {
            self.picker.popup = None;
        }
        combo
            .response
            .on_hover_text("按厂商筛选，或输入型号、封装名搜索")
            .on_disabled_hover_text("断开连接后可更换芯片");
        if let Some(name) =
            selected.filter(|name| *name != self.chip && !self.connected() && !self.busy)
        {
            match catalog::resolve(name) {
                Ok(target) => {
                    self.chip = name.into();
                    self.target = Arc::new(TargetMap::for_target(&target));
                    self.inspect = Default::default();
                    self.traces = Default::default();
                    self.peripherals.on_chip_changed();
                    self.note(
                        BLUE,
                        format!(
                            "{name}  ·  {:?}  ·  {} 个可读内存区",
                            self.target.core_type,
                            self.target.regions.len()
                        ),
                    );
                }
                Err(e) => self.note(RED, e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picker_filters_packages_and_only_commits_a_unique_match() {
        let ctx = egui::Context::default();
        let mut desk = Desk::new(&ctx);
        let frame = |desk: &mut Desk, events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        desk.chip_picker(ui);
                    });
                });
            });
        };
        let pos = egui::pos2(45., 16.);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut desk, vec![]);
        frame(&mut desk, vec![egui::Event::PointerMoved(pos), click(true)]);
        frame(&mut desk, vec![click(false)]);
        frame(&mut desk, vec![]);
        frame(&mut desk, vec![egui::Event::Text("stm32F407".into())]);
        assert_eq!(desk.picker.query, "stm32F407");
        frame(&mut desk, vec![enter(true)]);
        assert_eq!(desk.chip, "STM32H743VI");
        frame(&mut desk, vec![enter(false)]);
        frame(&mut desk, vec![egui::Event::Text("VGTx".into())]);
        frame(&mut desk, vec![enter(true)]);
        assert_eq!(desk.chip, "STM32F407VG");
        assert!(desk.target.writable(0x1000_0000, 4));
        assert!(!desk.target.readable(0x2400_0000, 4));
        assert!(!desk.busy);
    }
}
