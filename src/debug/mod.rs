//! All probe-rs objects stay on a single worker, including DWARF frame caches.
pub mod catalog;
mod target_map;
pub use target_map::TargetMap;
mod control;
mod firmware;
pub mod svd;
pub use firmware::{default_base, read_firmware, FlashFormat, ProgramRequest};
mod inspection;
mod reset_latch;
mod watch_expr;
mod worker;

use crate::image::Image;
use anyhow::{anyhow, bail, ensure, Context, Result};
use probe_rs::{
    probe::{list::Lister, DebugProbeInfo, WireProtocol},
    Core, CoreInterface, CoreStatus, HaltReason, MemoryInterface, Permissions, Session,
};
use probe_rs_debug::{exception_handler_for_core, DebugInfo, DebugRegisters, StackFrame};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
pub use watch_expr::{members::Members, Editable, Value};
pub use worker::Worker;

fn within(region: std::ops::Range<u64>, start: u64, n: usize) -> bool {
    n != 0
        && region.contains(&start)
        && start.checked_add(n as u64).is_some_and(|e| e <= region.end)
}

fn read_scalar(core: &mut Core<'_>, address: u64, n: usize) -> Result<Vec<u8>> {
    Ok(match n {
        4 if address % 4 == 0 => core.read_word_32(address)?.to_le_bytes().to_vec(),
        2 if address % 2 == 0 => core.read_word_16(address)?.to_le_bytes().to_vec(),
        _ => {
            let mut bytes = vec![0; n];
            core.read_8(address, &mut bytes)?;
            bytes
        }
    })
}

fn encode_hex(data: &[u8]) -> String {
    data.iter().map(|x| format!("{x:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<String>,
    pub interface: Option<u8>,
    pub name: String,
}

impl From<&DebugProbeInfo> for Probe {
    fn from(p: &DebugProbeInfo) -> Self {
        Self {
            vid: p.vendor_id,
            pid: p.product_id,
            serial: p.serial_number.clone(),
            interface: p.hid_interface,
            name: p.identifier.clone(),
        }
    }
}

impl std::fmt::Display for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}  {:04X}:{:04X}  {}",
            self.name,
            self.vid,
            self.pid,
            self.serial.as_deref().unwrap_or("")
        )
    }
}

#[derive(Clone)]
pub struct Global {
    pub name: String,
    pub ty: String,
    pub address: u64,
    pub width: usize,
    kind: watch_expr::Scalar,
}

impl Global {
    pub fn display(&self, bytes: &[u8]) -> String {
        watch_expr::scalar_display(self.kind, bytes)
    }
    pub fn numeric(&self, bytes: &[u8]) -> f64 {
        let mut raw = [0; 8];
        raw[..bytes.len()].copy_from_slice(bytes);
        let n = u64::from_le_bytes(raw);
        use watch_expr::Scalar::*;
        match self.kind {
            F32 => f32::from_bits(n as u32) as f64,
            F64 => f64::from_bits(n),
            Bool => (n != 0) as u8 as f64,
            Signed => {
                let shift = 64 - bytes.len() * 8;
                (((n << shift) as i64) >> shift) as f64
            }
            Unsigned => n as f64,
        }
    }
}

pub struct Symbols {
    info: Option<DebugInfo>,
    index: watch_expr::scalars::Index,
    warning: Option<String>,
}

impl Symbols {
    pub fn new(data: &[u8]) -> Self {
        let mut errors = Vec::new();
        let info = DebugInfo::from_raw(data)
            .map_err(|e| errors.push(format!("DWARF: {e}")))
            .ok();
        let index = watch_expr::scalars::build(data).unwrap_or_else(|e| {
            errors.push(format!("变量索引: {e}"));
            Default::default()
        });
        Self {
            info,
            index,
            warning: (!errors.is_empty()).then(|| errors.join(" / ")),
        }
    }
    pub fn globals(&self) -> Vec<Global> {
        self.index.globals()
    }
    pub(crate) fn has_debug(&self) -> bool {
        self.info.is_some()
    }
    fn debug(&self) -> Result<&DebugInfo> {
        self.info.as_ref().context("缺少 DWARF 调试信息")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Instruction,
    InstructionOver,
    Into,
    Over,
    Out,
}

pub enum Command {
    Scan,
    Program(ProgramRequest),
    Load(PathBuf),
    Attach(Probe, String, u32),
    Disconnect,
    Halt,
    Breakpoint(u64, bool),
    Watch(Vec<usize>, bool, u32),
    RttAttach(Option<u64>),
    RttDetach,
    RttSend(usize, Vec<u8>),
    // A delayed click must never resume, step or write at a subsequent stop.
    Stopped(u64, Action),
}

pub enum Action {
    Resume,
    Step(Step),
    Reset(String),
    Frame(usize),
    ReadMemory(u64, usize),
    WriteMemory(u64, String, String),
    Peripheral(Vec<String>),
    SvdReadBatch(Vec<svd::Register>),
    Evaluate(isize, String),
    Expand(isize, String),
    Prepare(isize, String),
    Write(isize, String, Editable, String),
    Verify(PathBuf),
}

#[derive(Clone, Debug)]
pub struct PeripheralValue {
    pub key: String,
    pub value: Result<u32, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RttChannelInfo {
    pub number: usize,
    pub name: Option<String>,
    pub size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Detached,
    Running,
    Halted { pc: u32, sp: u32, reason: String },
    Unknown,
}

impl State {
    pub fn halted(&self) -> bool {
        matches!(self, Self::Halted { .. })
    }
}

pub struct Frame {
    pub pc: u64,
    pub name: String,
    pub location: String,
}

pub type Variables = Vec<(String, String, String)>;
pub enum Event {
    Probes(Vec<Probe>),
    Loaded(Arc<Image>),
    InvalidateImage,
    Assembly(u64, Vec<u8>),
    Attached(Arc<TargetMap>, u32),
    State(State, u64),
    Breakpoints(BTreeSet<u64>),
    Registers(Vec<(String, Option<u32>)>),
    Stack(Vec<Frame>),
    Locals(usize, Variables),
    Memory(u64, Vec<u8>),
    Peripherals(Vec<PeripheralValue>),
    Value(String, Value),
    Members(String, Members),
    Prepared(isize, String, Editable),
    Watch(Vec<usize>, bool, u32),
    Sample {
        time: Instant,
        values: Vec<Vec<u8>>,
        running: bool,
    },
    RttAttached {
        ptr: u64,
        up: Vec<RttChannelInfo>,
        down: Vec<RttChannelInfo>,
    },
    RttDetached,
    RttData {
        channel: usize,
        data: Vec<u8>,
    },
    RttError(String),
    Notice(String),
    Error(String),
    Done,
}

struct Device {
    session: Session,
    owned: BTreeSet<u64>,
    map: Arc<TargetMap>,
}

impl Device {
    fn open(selected: Probe, name: &str, khz: u32) -> Result<(Self, u32)> {
        ensure!((1..=50000).contains(&khz), "SWD 频率超出范围");
        let target = catalog::resolve(name)?;
        let map = Arc::new(TargetMap::for_target(&target));
        let probes = Lister::new().list_all();
        let mut matches = probes.iter().filter(|p| Probe::from(*p) == selected);
        let info = matches.next().context("探针已断开，请重新扫描")?;
        ensure!(matches.next().is_none(), "探针标识重复，无法唯一定位");
        let mut probe = info.open()?;
        probe.select_protocol(WireProtocol::Swd)?;
        let actual = probe.set_speed(khz)?;
        let session = probe
            .attach(target, Permissions::default())
            .context("SWD 热附着失败")?;
        Ok((
            Self {
                session,
                map,
                owned: BTreeSet::new(),
            },
            actual,
        ))
    }

    fn snapshot(&mut self) -> Result<State> {
        let mut core = self.session.core(0)?;
        Ok(match core.status()? {
            CoreStatus::Running | CoreStatus::Sleeping => State::Running,
            CoreStatus::Halted(reason) => {
                let pc: u32 = core.read_core_reg(core.program_counter())?;
                let sp: u32 = core.read_core_reg(core.stack_pointer())?;
                let reason = match reason {
                    HaltReason::Breakpoint(_) if self.owned.contains(&(u64::from(pc) & !1)) => {
                        "硬件断点".into()
                    }
                    HaltReason::Breakpoint(_) => "外部断点".into(),
                    HaltReason::Request => "暂停".into(),
                    HaltReason::Step => "单步".into(),
                    other => format!("{other:?}"),
                };
                State::Halted { pc, sp, reason }
            }
            _ => State::Unknown,
        })
    }

    fn breakpoint(&mut self, at: u64, enable: bool) -> Result<()> {
        ensure!(
            at % 2 == 0 && self.map.executable(at, 2),
            "断点地址必须位于当前芯片的可执行区域"
        );
        let mut core = self.session.core(0)?;
        if !enable {
            return control::clear_owned(&mut core, &mut self.owned, at);
        }
        let existing = core.hw_breakpoints()?;
        if existing.contains(&Some(at)) {
            ensure!(self.owned.contains(&at), "其他会话已占用此断点");
        } else {
            ensure!(
                existing.iter().any(Option::is_none),
                "所有硬件断点槽均已占用"
            );
            core.set_hw_breakpoint(at)?;
            self.owned.insert(at);
            core.flush()?;
            if !core.hw_breakpoints()?.contains(&Some(at)) {
                self.owned.remove(&at);
                bail!("硬件断点读回不一致");
            }
        }
        Ok(())
    }

    fn cleanup(&mut self) -> Result<()> {
        if self.owned.is_empty() {
            return Ok(());
        }
        let mut core = self.session.core(0)?;
        let mut errors = Vec::new();
        for at in self.owned.clone() {
            if let Err(e) = control::clear_owned(&mut core, &mut self.owned, at) {
                errors.push(format!("{at:#010X}: {e}"));
            }
        }
        ensure!(errors.is_empty(), "断点清理失败 {}", errors.join(", "));
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_samples_and_bounds() {
        let map = TargetMap::for_target(&catalog::resolve("STM32H743VI").unwrap());
        let mut g = Global {
            name: "x".into(),
            ty: "i16".into(),
            width: 2,
            address: 0x3001_fffe,
            kind: watch_expr::Scalar::Signed,
        };
        assert!(map.sampleable(&g));
        let f = TargetMap::for_target(&catalog::resolve("STM32F407VG").unwrap());
        assert!(!f.sampleable(&g));
        let ccm = Global {
            name: "counter".into(),
            ty: "u32".into(),
            address: 0x1000_0000,
            width: 4,
            kind: watch_expr::Scalar::Unsigned,
        };
        assert!(f.sampleable(&ccm));
        assert!(!map.sampleable(&ccm));
        assert_eq!(g.numeric(&[0xfe, 0xff]), -2.);
        g.address += 1;
        assert!(!map.sampleable(&g));
    }
}
