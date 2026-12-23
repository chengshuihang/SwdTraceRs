use super::*;
mod program;
use probe_rs::flashing::DownloadOptions;
use probe_rs::rtt::{Rtt, ScanRegion};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};

const RTT_POLL_MS: u64 = 50;
const RTT_CHUNK: usize = 4096;
const RTT_MAX_PER_POLL: usize = 16 * 1024;

pub struct Worker {
    commands: Option<SyncSender<Command>>,
    pub events: Receiver<Event>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let (commands, rx) = mpsc::sync_channel(1);
        let (tx, events) = mpsc::sync_channel(256);
        let thread = thread::spawn(move || {
            let mut engine = Engine {
                tx,
                ctx,
                device: None,
                image: None,
                symbols: None,
                frames: Vec::new(),
                state: State::Detached,
                epoch: 0,
                watch: Vec::new(),
                live: false,
                interval: 30,
                step_hit: None,
                force_assembly: false,
                rtt: None,
                rtt_next: Instant::now(),
            };
            engine.run(rx);
        });
        Self {
            commands: Some(commands),
            events,
            thread: Some(thread),
        }
    }
    pub fn send(&self, cmd: Command) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|tx| tx.try_send(cmd).is_ok())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.commands.take());
        // Release a producer waiting on a full event queue before joining.
        self.events = mpsc::channel().1;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct Engine {
    tx: SyncSender<Event>,
    ctx: eframe::egui::Context,
    device: Option<Device>,
    image: Option<Arc<Image>>,
    symbols: Option<Symbols>,
    state: State,
    epoch: u64,
    frames: Vec<StackFrame>,
    watch: Vec<usize>,
    live: bool,
    interval: u32,
    step_hit: Option<u32>,
    force_assembly: bool,
    rtt: Option<Rtt>,
    rtt_next: Instant,
}

impl Engine {
    fn emit(&self, event: Event) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
    fn report(&self, error: anyhow::Error) {
        self.emit(Event::Error(format!("{error:#}")))
    }

    fn run(&mut self, rx: Receiver<Command>) {
        let mut next_poll = Instant::now();
        let mut next_sample = Instant::now();
        loop {
            let sampling = self.live && self.state == State::Running;
            let mut deadline = if sampling {
                next_sample.min(next_poll)
            } else {
                next_poll
            };
            if self.rtt.is_some() && self.device.is_some() {
                deadline = deadline.min(self.rtt_next);
            }
            let wait = if self.device.is_none() {
                Duration::from_secs(60)
            } else {
                deadline.saturating_duration_since(Instant::now())
            };
            match rx.recv_timeout(wait) {
                Ok(cmd) => {
                    if let Err(e) = self.execute(cmd) {
                        self.report(e)
                    }
                    self.refresh(false);
                    self.emit(Event::Done);
                    next_poll = Instant::now() + Duration::from_millis(70);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= next_poll {
                        self.refresh(false);
                        next_poll = Instant::now() + Duration::from_millis(70);
                    }
                    if self.live && self.state == State::Running && Instant::now() >= next_sample {
                        next_sample = Instant::now() + Duration::from_millis(self.interval.into());
                        if let Err(e) = self.sample(true) {
                            self.live = false;
                            self.emit(Event::Watch(self.watch.clone(), false, self.interval));
                            self.report(e);
                        }
                    }
                    if self.rtt.is_some()
                        && self.device.is_some()
                        && Instant::now() >= self.rtt_next
                    {
                        self.rtt_next = Instant::now() + Duration::from_millis(RTT_POLL_MS);
                        if let Err(e) = self.rtt_poll() {
                            self.detach_rtt(Some(format!("{e:#}")));
                        }
                    }
                }
            }
        }
    }

    fn attach_rtt(&mut self, address: Option<u64>) -> Result<()> {
        let dev = self.device.as_mut().context("未连接")?;
        let mut core = dev.session.core(0)?;
        let region = match address.or_else(|| self.image.as_ref().and_then(|img| img.rtt)) {
            Some(addr) => ScanRegion::Exact(addr),
            None => ScanRegion::Ram,
        };
        let rtt = Rtt::attach_region(&mut core, &region)
            .map_err(|e| anyhow!("RTT 附加失败：{e}"))?;
        let ptr = rtt.ptr();
        let up = rtt
            .up_channels
            .iter()
            .map(|c| RttChannelInfo {
                number: c.number(),
                name: c.name().map(str::to_owned),
                size: c.buffer_size(),
            })
            .collect();
        let down = rtt
            .down_channels
            .iter()
            .map(|c| RttChannelInfo {
                number: c.number(),
                name: c.name().map(str::to_owned),
                size: c.buffer_size(),
            })
            .collect();
        drop(core);
        self.rtt = Some(rtt);
        self.rtt_next = Instant::now();
        self.emit(Event::RttAttached { ptr, up, down });
        self.emit(Event::Notice(format!("RTT 已附加 @ 0x{ptr:08X}")));
        Ok(())
    }

    fn detach_rtt(&mut self, error: Option<String>) {
        if self.rtt.take().is_some() {
            self.emit(Event::RttDetached);
        }
        if let Some(msg) = error {
            self.emit(Event::RttError(msg));
        }
    }

    fn rtt_poll(&mut self) -> Result<()> {
        let Some(rtt) = self.rtt.as_mut() else {
            return Ok(());
        };
        let dev = self.device.as_mut().context("未连接")?;
        let mut core = dev.session.core(0)?;
        let mut chunks = Vec::new();
        for ch in rtt.up_channels.iter_mut() {
            let mut data = Vec::new();
            let mut buf = [0u8; RTT_CHUNK];
            while data.len() < RTT_MAX_PER_POLL {
                match ch.read(&mut core, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        data.extend_from_slice(&buf[..n]);
                        if n < buf.len() {
                            break;
                        }
                    }
                    Err(e) => bail!("RTT 读取失败：{e}"),
                }
            }
            if !data.is_empty() {
                chunks.push((ch.number(), data));
            }
        }
        drop(core);
        let mut sent = false;
        for (channel, data) in chunks {
            if self.tx.try_send(Event::RttData { channel, data }).is_ok() {
                sent = true;
            }
        }
        if sent {
            self.ctx.request_repaint_after(Duration::from_millis(16));
        }
        Ok(())
    }

    fn disconnect(&mut self) {
        self.detach_rtt(None);
        if let Some(mut device) = self.device.take() {
            if let Err(e) = device.cleanup() {
                self.report(e)
            }
        }
        self.live = false;
        self.watch.clear();
        self.step_hit = None;
        self.frames.clear();
        self.state = State::Detached;
        self.epoch += 1;
        self.emit(Event::State(self.state.clone(), self.epoch));
    }

    fn refresh(&mut self, force: bool) {
        let Some(dev) = self.device.as_mut() else {
            return;
        };
        let mut state = match dev.snapshot() {
            Ok(state) => state,
            Err(e) => {
                self.report(e.context("探针状态读取失败，结束会话"));
                self.disconnect();
                return;
            }
        };
        if let State::Halted { pc, reason, .. } = &mut state {
            if self.step_hit == Some(*pc) && reason == "外部断点" {
                *reason = "单步".into()
            }
        } else {
            self.step_hit = None;
        }
        if !force && state == self.state {
            return;
        }
        self.epoch += 1;
        self.state = state;
        self.frames.clear();
        self.emit(Event::State(self.state.clone(), self.epoch));
        let force_assembly = std::mem::take(&mut self.force_assembly);
        if let State::Halted { pc, .. } = self.state {
            let at = u64::from(pc) & !1;
            if force_assembly
                || self
                    .image
                    .as_ref()
                    .and_then(|img| img.location(at))
                    .is_none()
            {
                if let Some(dev) = self.device.as_mut() {
                    if let Some(size) = dev.map.window(at) {
                        let mut data = vec![0; size];
                        let read = dev
                            .session
                            .core(0)
                            .and_then(|mut core| core.read(at, &mut data));
                        match read {
                            Ok(()) => self.emit(Event::Assembly(at, data)),
                            Err(e) => self.report(anyhow!("无法读取 0x{at:08X} 处指令，{e}")),
                        }
                    } else {
                        self.emit(Event::Notice(format!("PC 0x{at:08X} 不在芯片可执行区")));
                    }
                }
            }
        }
        if self.state.halted() {
            if let Err(e) = self.sample(false) {
                self.report(e)
            }
            if let Err(e) = self.inspect_stop() {
                self.report(e)
            }
        }
    }

    fn inspect_stop(&mut self) -> Result<()> {
        let dev = self.device.as_mut().context("未连接")?;
        let mut core = dev.session.core(0)?;
        let registers = inspection::registers(&mut core);
        drop(core);
        match registers {
            Ok(regs) => self.emit(Event::Registers(regs)),
            Err(e) => self.report(e),
        }
        let Some(info) = self.symbols.as_ref().and_then(|s| s.info.as_ref()) else {
            return Ok(());
        };
        let mut core = self.device.as_mut().context("未连接")?.session.core(0)?;
        ensure!(control::state(&mut core)? == "halted", "CPU 已恢复运行");
        let handler = exception_handler_for_core(core.core_type());
        let isa = core.instruction_set().ok();
        let regs = DebugRegisters::from_core(&mut core);
        self.frames = info.unwind(&mut core, regs, handler.as_ref(), isa)?;
        self.frames.truncate(32);
        let rows = self
            .frames
            .iter()
            .map(|f| Frame {
                pc: f.pc.try_into().unwrap_or(0),
                name: f.function_name.clone(),
                location: f
                    .source_location
                    .as_ref()
                    .map(|l| {
                        format!(
                            "{}:{}",
                            l.path.to_path().to_string_lossy(),
                            l.line.unwrap_or(0)
                        )
                    })
                    .unwrap_or_default(),
            })
            .collect();
        drop(core);
        self.emit(Event::Stack(rows));
        if !self.frames.is_empty() {
            self.locals(0)?;
        }
        Ok(())
    }

    fn locals(&mut self, i: usize) -> Result<()> {
        let info = self.symbols.as_ref().context("未载入符号")?.debug()?;
        let dev = self.device.as_mut().context("未连接")?;
        let mut core = dev.session.core(0)?;
        ensure!(control::state(&mut core)? == "halted", "CPU 已恢复运行");
        let f = self.frames.get_mut(i).context("无效栈帧")?;
        let mut rows = Vec::new();
        if let Some(cache) = f.local_variables.as_mut() {
            let mut parent = cache.root_variable().clone();
            info.cache_deferred_variables(
                cache,
                &mut watch_expr::WatchMemory::new(&mut core, &dev.map),
                &mut parent,
                probe_rs_debug::stack_frame::StackFrameInfo {
                    registers: &f.registers,
                    frame_base: f.frame_base,
                    canonical_frame_address: f.canonical_frame_address,
                },
            )?;
            rows.extend(
                cache
                    .get_children(parent.variable_key())
                    .take(128)
                    .map(|v| {
                        (
                            v.name.to_string(),
                            v.type_name().to_string(),
                            v.to_string(cache).chars().take(512).collect::<String>(),
                        )
                    }),
            );
        }
        drop(core);
        self.emit(Event::Locals(i, rows));
        Ok(())
    }

    fn sample(&mut self, running: bool) -> Result<()> {
        if self.watch.is_empty() {
            return Ok(());
        }
        let img = self.image.as_ref().context("缺少 ELF")?;
        let dev = self.device.as_mut().context("未连接")?;
        let mut core = dev.session.core(0)?;
        let expected = if running { "running" } else { "halted" };
        if control::state(&mut core)? != expected {
            return Ok(());
        }
        let time = Instant::now();
        let mut values = Vec::with_capacity(self.watch.len());
        for &i in &self.watch {
            let g = img
                .globals
                .get(i)
                .filter(|g| dev.map.sampleable(g))
                .context("采样变量不在当前芯片的可读 RAM 内")?;
            values.push(read_scalar(&mut core, g.address, g.width)?);
        }
        if control::state(&mut core)? != expected {
            return Ok(());
        }
        drop(core);
        let sample = Event::Sample {
            time,
            values,
            running,
        };
        if running {
            // The GUI may be blocked by a file dialog. Do not block probe control on waveform data.
            if self.tx.try_send(sample).is_ok() {
                self.ctx.request_repaint_after(Duration::from_millis(16));
            }
        } else {
            self.emit(sample)
        }
        Ok(())
    }

    fn execute(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::Program(request) => {
                self.detach_rtt(None);
                let result = self.program(request);
                if let Some(dev) = &self.device {
                    self.emit(Event::Breakpoints(dev.owned.clone()));
                }
                self.refresh(true);
                result?;
            }
            Command::Scan => {
                ensure!(self.device.is_none(), "请先断开");
                self.emit(Event::Probes(
                    Lister::new().list_all().iter().map(Probe::from).collect(),
                ));
            }
            Command::Attach(probe, chip, speed) => {
                ensure!(self.device.is_none(), "请先断开");
                let (dev, actual) = Device::open(probe, &chip, speed)?;
                let map = dev.map.clone();
                self.device = Some(dev);
                self.emit(Event::Attached(map, actual));
            }
            Command::Disconnect => self.disconnect(),
            Command::Load(path) => {
                ensure!(!self.live, "请先停止采样");
                ensure!(
                    self.device.as_ref().is_none_or(|d| d.owned.is_empty()),
                    "切换 ELF 前请移除本会话断点"
                );
                let (image, symbols) = Image::load(path)?;
                if let Some(msg) = &symbols.warning {
                    self.emit(Event::Notice(msg.clone()))
                }
                self.image = Some(image.clone());
                self.symbols = Some(symbols);
                self.watch.clear();
                self.emit(Event::Loaded(image));
                self.refresh(true);
            }
            Command::Halt => {
                let mut core = self.device.as_mut().context("未连接")?.session.core(0)?;
                if control::state(&mut core)? == "running" {
                    core.halt(Duration::from_millis(600))?;
                }
            }
            Command::Breakpoint(at, set) => {
                let dev = self.device.as_mut().context("未连接")?;
                let result = dev.breakpoint(at, set);
                let owned = dev.owned.clone();
                self.emit(Event::Breakpoints(owned));
                result.context("断点操作未确认，请检查断点状态")?;
                self.emit(Event::Notice(format!(
                    "硬件断点 0x{at:08X} 已{}",
                    if set { "安装" } else { "移除" }
                )));
            }
            Command::Watch(ids, live, interval) => {
                let dev = self.device.as_ref().context("未连接")?;
                let image = self.image.as_ref().context("缺少 ELF")?;
                ensure!(
                    ids.len() <= 6 && (!live || !ids.is_empty()) && (1..=5000).contains(&interval),
                    "采样参数无效"
                );
                ensure!(
                    ids.iter()
                        .all(|&i| image.globals.get(i).is_some_and(|g| dev.map.sampleable(g))),
                    "仅允许采样当前芯片可读 RAM 中的标量"
                );
                self.watch = ids;
                self.live = live;
                self.interval = interval;
                self.emit(Event::Watch(self.watch.clone(), live, interval));
                if self.state.halted() {
                    self.sample(false)?
                }
            }
            Command::RttAttach(address) => {
                if let Err(e) = self.attach_rtt(address) {
                    self.detach_rtt(Some(format!("{e:#}")));
                }
            }
            Command::RttDetach => self.detach_rtt(None),
            Command::RttSend(channel, data) => {
                if self.rtt.is_none() {
                    self.emit(Event::RttError("RTT 尚未附加".into()));
                    return Ok(());
                }
                let result = (|| -> Result<Option<String>> {
                    let rtt = self.rtt.as_mut().expect("checked above");
                    let dev = self.device.as_mut().context("未连接")?;
                    let mut core = dev.session.core(0)?;
                    let Some(ch) = rtt.down_channel(channel) else {
                        return Ok(Some(format!("RTT 下行通道 #{channel} 不存在")));
                    };
                    let n = ch
                        .write(&mut core, &data)
                        .map_err(|e| anyhow!("RTT 发送失败：{e}"))?;
                    Ok((n < data.len()).then(|| {
                        format!(
                            "RTT 下行缓冲区空间不足，仅发送 {n}/{} 字节",
                            data.len()
                        )
                    }))
                })();
                match result {
                    Ok(Some(msg)) => self.emit(Event::RttError(msg)),
                    Ok(None) => {}
                    Err(e) => self.emit(Event::RttError(format!("{e:#}"))),
                }
            }
            Command::Stopped(token, op) => {
                self.refresh(false);
                if matches!(&op, Action::Reset(_)) {
                    // Reset-and-halt works from a running target too: halt briefly, then reset.
                    ensure!(self.epoch == token, "目标状态已变化，操作已取消");
                    ensure!(!self.live, "请先停止采样");
                    {
                        let dev = self.device.as_mut().context("未连接")?;
                        let mut core = dev.session.core(0)?;
                        if control::state(&mut core)? != "halted" {
                            core.halt(Duration::from_millis(600))?;
                        }
                        ensure!(control::state(&mut core)? == "halted", "目标暂停失败");
                    }
                    self.step_hit = None;
                    let Action::Reset(entry) = op else {
                        unreachable!()
                    };
                    let notice = self.reset_stop(&entry)?;
                    self.emit(Event::Notice(notice));
                    if let Some(dev) = &self.device {
                        self.emit(Event::Breakpoints(dev.owned.clone()));
                    }
                    self.refresh(true);
                    return Ok(());
                }
                ensure!(
                    self.state.halted() && self.epoch == token,
                    "停机现场已变化，操作已取消"
                );
                let refresh = matches!(
                    &op,
                    Action::Step(_)
                        | Action::Resume
                        | Action::Reset(_)
                        | Action::Write(..)
                        | Action::WriteMemory(..)
                );
                if refresh {
                    self.step_hit = None;
                }
                let check_breakpoints = matches!(&op, Action::Step(_) | Action::Reset(_));
                let result = self.stopped(op);
                if check_breakpoints {
                    if let Some(dev) = &self.device {
                        self.emit(Event::Breakpoints(dev.owned.clone()))
                    }
                }
                if refresh {
                    self.refresh(true);
                }
                result?;
            }
        }
        Ok(())
    }

    fn stopped(&mut self, op: Action) -> Result<()> {
        let dev = self.device.as_mut().context("未连接")?;
        ensure!(
            control::state(&mut dev.session.core(0)?)? == "halted",
            "目标未暂停"
        );
        if let Action::Frame(i) = op {
            return self.locals(i);
        }
        if let Action::Reset(entry) = op {
            ensure!(!self.live, "请先停止采样");
            let notice = self.reset_stop(&entry)?;
            self.emit(Event::Notice(notice));
            return Ok(());
        }
        if let Action::Verify(path) = op {
            ensure!(!self.live && dev.owned.is_empty(), "请先停止采样并移除断点");
            let bytes = read_firmware(&path, FlashFormat::Hex)?;
            let loader = firmware::image_loader(&mut dev.session, &bytes, FlashFormat::Hex)?;
            let mut core = dev.session.core(0)?;
            ensure!(control::state(&mut core)? == "halted", "目标未暂停");
            firmware::compare(&loader, |at, buf| Ok(core.read(at, buf)?))?;
            drop(core);
            self.emit(Event::Notice(format!("HEX 校验通过  {}", path.display())));
            return Ok(());
        }
        let mut core = dev.session.core(0)?;
        let event = match op {
            Action::Resume => {
                core.run()?;
                None
            }
            Action::SvdReadBatch(regs) => {
                let results = svd::read_batch(&regs, &mut core)
                    .into_iter()
                    .map(|(key, value)| PeripheralValue {
                        key,
                        value: value.map_err(|e| format!("{e:#}")),
                    })
                    .collect();
                Some(Event::Peripherals(results))
            }
            Action::Step(mode) => {
                let temporary = match mode {
                    Step::Instruction => {
                        core.step()?;
                        false
                    }
                    Step::InstructionOver => {
                        control::instruction_step_over(&mut core, &dev.map, &mut dev.owned)?
                    }
                    _ => control::source_step(
                        &mut core,
                        &dev.map,
                        &mut dev.owned,
                        self.symbols.as_ref().context("缺少 ELF")?.debug()?,
                        mode,
                    )?,
                };
                if temporary {
                    self.step_hit = Some(core.read_core_reg(core.program_counter())?);
                }
                None
            }
            Action::ReadMemory(at, n) => Some(Event::Memory(
                at,
                inspection::memory(&dev.map, &mut core, at, n)?,
            )),
            Action::WriteMemory(at, data, old) => {
                inspection::write_memory(&dev.map, &mut core, at, &data, &old)?;
                Some(Event::Notice(format!("0x{at:08X} 写入已读回验证")))
            }
            Action::Peripheral(names) => {
                ensure!(dev.map.builtin_gpio(), "请导入当前芯片的 SVD");
                let results = names
                    .into_iter()
                    .map(|name| {
                        let value = inspection::peripheral(&mut core, &name)
                            .map(|(_, v)| v)
                            .map_err(|e| format!("{e:#}"));
                        PeripheralValue { key: name, value }
                    })
                    .collect();
                Some(Event::Peripherals(results))
            }
            Action::Evaluate(i, expr) => {
                let s = self.symbols.as_ref().context("缺少 ELF")?;
                let v = watch_expr::evaluate(
                    s.debug()?,
                    &s.index,
                    &dev.map,
                    &mut core,
                    &mut self.frames,
                    i,
                    &expr,
                )?;
                Some(Event::Value(expr, v))
            }
            Action::Expand(i, expr) => {
                let s = self.symbols.as_ref().context("缺少 ELF")?;
                let m = watch_expr::members::expand(
                    &s.index,
                    &dev.map,
                    &mut core,
                    &self.frames,
                    i,
                    &expr,
                    "auto",
                )?;
                Some(Event::Members(expr, m))
            }
            Action::Prepare(i, expr) => {
                let s = self.symbols.as_ref().context("缺少 ELF")?;
                let edit = watch_expr::edit(
                    s.debug()?,
                    &s.index,
                    &dev.map,
                    &mut core,
                    &mut self.frames,
                    i,
                    &expr,
                    "auto",
                    None,
                )?;
                Some(Event::Prepared(i, expr, edit))
            }
            Action::Write(i, expr, old, value) => {
                let s = self.symbols.as_ref().context("缺少 ELF")?;
                let request = watch_expr::Write {
                    value: &value,
                    expected_addr: old.address,
                    expected_raw: &old.raw,
                };
                let result = watch_expr::edit(
                    s.debug()?,
                    &s.index,
                    &dev.map,
                    &mut core,
                    &mut self.frames,
                    i,
                    &expr,
                    &old.scope,
                    Some(request),
                )?;
                Some(Event::Notice(format!(
                    "{expr} = {}  已读回验证",
                    result.text
                )))
            }
            Action::Frame(_) | Action::Reset(_) | Action::Verify(_) => unreachable!(),
        };
        drop(core);
        if let Some(event) = event {
            self.emit(event)
        }
        Ok(())
    }
}
