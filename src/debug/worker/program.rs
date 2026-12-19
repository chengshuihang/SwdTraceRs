use super::*;

fn stop_address(code: &TargetMap, entry: &str, image: Option<&Image>) -> Result<Option<u64>> {
    let entry = entry.trim();
    let at = if let Some(s) = entry
        .strip_prefix("0x")
        .or_else(|| entry.strip_prefix("0X"))
    {
        u64::from_str_radix(s, 16).context("复位停点地址格式错误")? & !1
    } else if let Some(&at) = image.and_then(|img| img.functions.get(entry)) {
        at
    } else {
        return Ok(None);
    };
    ensure!(
        code.executable(at, 2),
        "停点 0x{at:08X} 不在当前芯片可执行区域"
    );
    Ok(Some(at))
}

impl Engine {
    pub(super) fn program(&mut self, request: ProgramRequest) -> Result<()> {
        let ProgramRequest {
            path,
            bytes,
            format,
            attach,
            entry,
        } = request;
        if let Some((probe, chip, speed)) = attach {
            ensure!(self.device.is_none(), "连接已变化，请重新确认烧写");
            let (device, actual) = Device::open(probe, &chip, speed)?;
            let map = device.map.clone();
            self.device = Some(device);
            self.emit(Event::Attached(map, actual));
        }
        let dev = self.device.as_mut().context("请先选择探针")?;
        let loader = firmware::image_loader(&mut dev.session, &bytes, format)
            .with_context(|| format!("镜像加载失败  {}", path.display()))?;
        // Debug exactly the bytes we staged, even if the build replaces the file.
        let (image, symbols) = if format == FlashFormat::Elf {
            let (img, sym) = Image::from_elf(path.clone(), bytes)?;
            (img, Some(sym))
        } else {
            (Image::machine(path.clone()), None)
        };
        stop_address(&dev.map, &entry, Some(&image))?;
        {
            let mut core = dev.session.core(0)?;
            if control::state(&mut core)? != "halted" {
                core.halt(Duration::from_millis(750))?;
            }
            ensure!(control::state(&mut core)? == "halted", "目标暂停失败");
        }
        dev.cleanup()?;
        self.live = false;
        self.watch.clear();
        self.step_hit = None;
        self.symbols = None;
        self.image = None;
        self.frames.clear();
        self.emit(Event::InvalidateImage);
        let mut options = DownloadOptions::default();
        options.keep_unwritten_bytes = true;
        options.verify = true;
        let session = &mut self.device.as_mut().context("未连接")?.session;
        loader.commit(session, options).context("烧写或校验失败")?;
        self.image = Some(image.clone());
        self.symbols = symbols;
        self.emit(Event::Loaded(image));
        let notice = self
            .reset_stop(&entry)
            .context("烧写校验通过，复位或运行到停点失败")?;
        self.emit(Event::Notice(format!(
            "烧写校验通过  {notice}  {}",
            path.display()
        )));
        Ok(())
    }

    pub(super) fn reset_stop(&mut self, entry: &str) -> Result<String> {
        let dev = self.device.as_mut().context("未连接")?;
        let at = stop_address(&dev.map, entry, self.image.as_deref())?;
        let mut core = dev.session.core(0)?;
        if dev.map.chip == "STM32H743VI" {
            control::verified_reset(&mut core)?;
        } else {
            core.reset_and_halt(Duration::from_millis(1500))?;
        }
        let active = core.hw_breakpoints()?;
        dev.owned.retain(|at| active.contains(&Some(*at)));
        let Some(at) = at else {
            self.force_assembly = true;
            return Ok(if entry.trim().is_empty() {
                "已停在复位向量入口".into()
            } else {
                format!("找不到 {entry}，已停在复位入口（汇编）")
            });
        };
        control::run_to(&mut core, &mut dev.owned, &dev.map, at)?;
        let pc: u32 = core.read_core_reg(core.program_counter())?;
        ensure!(
            u64::from(pc) & !1 == at,
            "到达 {entry} 前在 0x{pc:08X} 暂停"
        );
        Ok(format!("已停在 {entry}  0x{at:08X}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reset_entry_uses_current_image_and_target() -> Result<()> {
        let code = TargetMap::for_target(&catalog::resolve("STM32F407VG")?);
        let mut image = Image::default();
        image.functions.insert("main".into(), 0x08000200);
        assert_eq!(stop_address(&code, "main", Some(&image))?, Some(0x08000200));
        assert_eq!(stop_address(&code, "main", None)?, None);
        assert_eq!(stop_address(&code, "", Some(&image))?, None);
        assert_eq!(stop_address(&code, "0x08004001", None)?, Some(0x08004000));
        assert!(stop_address(&code, "0x40000000", None).is_err());
        Ok(())
    }
}
