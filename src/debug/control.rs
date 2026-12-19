use super::*;
use probe_rs::flashing::FlashLoader;
use reset_latch::ResetLatch;
use std::{fs::File, io::Read};
pub(super) fn state(core: &mut Core<'_>) -> Result<&'static str> {
    Ok(match core.status()? {
        CoreStatus::Halted(_) => "halted",
        CoreStatus::Running | CoreStatus::Sleeping => "running",
        _ => "unknown",
    })
}
// STM32H743 only (checked by the session owner).
// This path never writes Flash, PC, or SP; it uses the standard Cortex-M
// system-reset request and vector catch under the single SWD session lock.
pub(super) fn verified_reset(core: &mut Core<'_>) -> Result<String> {
    const AIRCR: u64 = 0xE000_ED0C;
    const DHCSR: u64 = 0xE000_EDF0;
    const DEMCR: u64 = 0xE000_EDFC;
    const VC_CORERESET: u32 = 1;
    if state(core)? != "halted" {
        core.halt(Duration::from_millis(500))
            .context("cannot halt prior to reset")?;
    }
    let pc_id = core.program_counter();
    let before: u32 = core.read_core_reg(pc_id)?;
    let saved_demcr = core.read_word_32(DEMCR)?;
    let prigroup = core.read_word_32(AIRCR)? & (7 << 8);
    let result = (|| -> Result<String> {
        core.write_word_32(DEMCR, saved_demcr | VC_CORERESET)?;
        core.flush()?;
        // Discard any earlier reset indication before issuing this request.
        let _ = core.read_word_32(DHCSR)?;
        core.write_word_32(AIRCR, 0x05FA_0004 | prigroup)?;
        core.flush()?;
        let start = Instant::now();
        let mut observed = ResetLatch::default();
        let mut last_read_error = String::new();
        while start.elapsed() < Duration::from_millis(1500) {
            match core.read_word_32(DHCSR) {
                Ok(bits) if observed.observe(bits) => {
                    ensure!(
                        state(core)? == "halted",
                        "core did not remain halted after reset"
                    );
                    let after: u32 = core.read_core_reg(pc_id)?;
                    return Ok(format!("halted 0x{before:08x} 0x{after:08x}"));
                }
                Ok(_) => {}
                Err(e) => {
                    last_read_error = e.to_string();
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
        bail!(
            "SYSRESETREQ: {} (pre-reset PC 0x{before:08x}){}",
            if observed.seen_reset {
                "new reset seen, no confirmed halt"
            } else {
                "no new reset event observed"
            },
            if last_read_error.is_empty() {
                String::new()
            } else {
                format!("; last read: {last_read_error}")
            }
        );
    })();
    // Restore the original vector-catch bit even when reset is unconfirmed.
    let restore = (|| -> Result<()> {
        let current = core.read_word_32(DEMCR)?;
        core.write_word_32(
            DEMCR,
            (current & !VC_CORERESET) | (saved_demcr & VC_CORERESET),
        )?;
        core.flush()?;
        Ok(())
    })();
    match (result, restore) {
        (Ok(s), Ok(())) => Ok(s),
        (Err(e), Ok(())) => Err(e),
        (Ok(_), Err(e)) => Err(e.context("could not restore reset vector catch")),
        (Err(e), Err(r)) => {
            Err(e.context(format!("also failed to restore reset vector catch: {r}")))
        }
    }
}

pub(super) fn image_loader(session: &Session, path: &std::path::Path) -> Result<FlashLoader> {
    let mut loader = session.target().flash_loader();
    let mut image = String::new();
    File::open(path)?
        .take(5_000_001)
        .read_to_string(&mut image)?;
    ensure!(image.len() <= 5_000_000, "IHEX image too large");
    let mut upper = 0;
    let mut end = 0;
    let mut eof = false;
    for line in ihex::Reader::new(&image) {
        ensure!(!eof, "records after IHEX end marker");
        match line? {
            ihex::Record::ExtendedLinearAddress(a) => upper = u64::from(a) << 16,
            ihex::Record::Data { offset, value } => {
                let at = upper + u64::from(offset);
                ensure!(
                    within(FLASH, at, value.len()) && at >= end,
                    "IHEX record outside internal Flash or overlapping"
                );
                loader.add_data(at, &value)?;
                end = at + value.len() as u64;
            }
            ihex::Record::EndOfFile => eof = true,
            _ => bail!("unexpected IHEX record"),
        }
    }
    ensure!(eof && end != 0, "empty or truncated IHEX image");
    Ok(loader)
}

pub(super) fn clear_owned(core: &mut Core<'_>, owned: &mut BTreeSet<u64>, at: u64) -> Result<()> {
    if !owned.contains(&at) {
        return Ok(());
    }
    if core.hw_breakpoints()?.contains(&Some(at)) {
        core.clear_hw_breakpoint(at)?;
        core.flush()?;
        ensure!(
            !core.hw_breakpoints()?.contains(&Some(at)),
            "hardware breakpoint removal readback mismatch"
        );
    }
    owned.remove(&at);
    Ok(())
}
// For an explicitly requested step, a temporary comparator may run the
// callee or the rest of a frame. Never clear a pre-existing comparator.
// Let a blocked task return without freezing the scheduler.
const SOURCE_RETURN_WAIT: Duration = Duration::from_millis(3600);

fn temporary_step_hit(old: bool, at: u64, pc: u64, breakpoint: bool) -> bool {
    !old && (pc & !1) == at && breakpoint
}

fn finish_temporary(
    owned: &mut BTreeSet<u64>,
    at: u64,
    old: bool,
    cleanup: impl FnOnce(&mut BTreeSet<u64>, u64) -> Result<()>,
) -> Result<()> {
    if old {
        return Ok(());
    }
    cleanup(owned, at).context("临时断点清理未确认，请检查断点面板")
}

fn run_to(core: &mut Core<'_>, owned: &mut BTreeSet<u64>, at: u64) -> Result<bool> {
    ensure!(
        at % 2 == 0 && within(FLASH, at, 2),
        "step destination is outside internal Flash"
    );
    let pc: u32 = core.read_core_reg(core.program_counter())?;
    if u64::from(pc) == at {
        return Ok(false);
    }
    let old = core.hw_breakpoints()?.contains(&Some(at));
    if !old {
        core.set_hw_breakpoint(at)?;
        owned.insert(at);
    }
    let execution = (|| -> Result<bool> {
        core.flush()?;
        ensure!(
            core.hw_breakpoints()?.contains(&Some(at)),
            "temporary step breakpoint readback mismatch"
        );
        core.run()?;
        if core.wait_for_core_halted(SOURCE_RETURN_WAIT).is_err() {
            core.halt(Duration::from_millis(450))?;
            bail!("source step did not reach a stopping point before the deadline (3600 ms)");
        }
        let stopped: u32 = core.read_core_reg(core.program_counter())?;
        Ok(temporary_step_hit(
            old,
            at,
            u64::from(stopped),
            matches!(
                core.status()?,
                CoreStatus::Halted(HaltReason::Breakpoint(_))
            ),
        ))
    })();
    finish_temporary(owned, at, old, |set, addr| clear_owned(core, set, addr))?;
    execution
}
// Thumb-2 prefixes 11101, 11110 and 11111 consume a second halfword.
// Read it only for wide instructions, so a narrow instruction at the edge of
// the allowed region does not require an out-of-region memory read.
fn thumb_width(first: [u8; 2]) -> usize {
    if u16::from_le_bytes(first) >> 11 >= 0b11101 {
        4
    } else {
        2
    }
}

fn instruction_return_address(bytes: &[u8], pc: u64) -> Result<Option<u64>> {
    use capstone::prelude::*;
    let cs = Capstone::new()
        .arm()
        .mode(arch::arm::ArchMode::Thumb)
        .build()
        .map_err(|e| anyhow!("Thumb decoder: {e}"))?;
    let decoded = cs
        .disasm_count(bytes, pc, 1)
        .map_err(|e| anyhow!("Thumb instruction: {e}"))?;
    let inst = decoded
        .iter()
        .next()
        .context("unable to decode instruction at PC; target left paused")?;
    ensure!(
        inst.bytes().len() == bytes.len(),
        "inconsistent Thumb instruction width"
    );
    use capstone::arch::arm::ArmInsn;
    Ok(matches!(inst.id().0, x if x == ArmInsn::ARM_INS_BL as u32 || x == ArmInsn::ARM_INS_BLX as u32)
        .then(||pc+inst.bytes().len() as u64))
}

pub(super) fn instruction_step_over(
    core: &mut Core<'_>,
    owned: &mut BTreeSet<u64>,
) -> Result<bool> {
    let pc: u32 = core.read_core_reg(core.program_counter())?;
    let at = u64::from(pc) & !1;
    let readable = |n| {
        [FLASH, DTCM, AXI, D2, D3]
            .into_iter()
            .any(|r| within(r, at, n))
    };
    ensure!(
        readable(2),
        "instruction address is outside supported memory; target left paused"
    );
    let mut bytes = [0u8; 4];
    core.read_8(at, &mut bytes[..2])?;
    let width = thumb_width([bytes[0], bytes[1]]);
    if width == 4 {
        ensure!(
            readable(4),
            "wide instruction crosses supported memory boundary; target left paused"
        );
        core.read_8(at + 2, &mut bytes[2..])?;
    }
    if let Some(next) = instruction_return_address(&bytes[..width], at)? {
        // run_to validates the return address and preserves existing comparators.
        run_to(core, owned, next)
    } else {
        core.step()?;
        Ok(false)
    }
}

pub(super) fn source_step(
    core: &mut Core<'_>,
    owned: &mut BTreeSet<u64>,
    debug: &DebugInfo,
    mode: Step,
) -> Result<bool> {
    use capstone::prelude::*;
    if mode == Step::Out {
        let handler = exception_handler_for_core(core.core_type());
        let isa = core.instruction_set().ok();
        let regs = DebugRegisters::from_core(core);
        let frames = debug.unwind(core, regs, handler.as_ref(), isa)?;
        let caller = frames
            .iter()
            .filter(|f| !f.is_inlined)
            .nth(1)
            .context("caller frame unavailable")?;
        let addr: u64 = caller.pc.try_into()?;
        return run_to(core, owned, addr & !1);
    }
    let cs = Capstone::new()
        .arm()
        .mode(arch::arm::ArchMode::Thumb)
        .build()
        .map_err(|e| anyhow!("Thumb decoder: {e}"))?;
    let mut pc: u32 = core.read_core_reg(core.program_counter())?;
    let first = debug
        .get_source_location(u64::from(pc))
        .and_then(|l| l.line.map(|n| (l.path, n)));
    if first.is_none() {
        if mode == Step::Over {
            return instruction_step_over(core, owned);
        }
        core.step()?;
        return Ok(false);
    }
    let started = Instant::now();
    let mut internal_stop = false;
    for _ in 0..96 {
        let a = u64::from(pc) & !1;
        let mut jumped = false;
        if mode == Step::Over && within(FLASH, a, 4) {
            let mut bytes = [0u8; 4];
            core.read_8(a, &mut bytes)?;
            if let Ok(v) = cs.disasm_count(&bytes, a, 1) {
                if let Some(i) = v.iter().next() {
                    if matches!(i.mnemonic(), Some("bl" | "blx")) {
                        let next = a + i.bytes().len() as u64;
                        internal_stop = run_to(core, owned, next)?;
                        pc = core.read_core_reg(core.program_counter())?;
                        if !internal_stop {
                            return Ok(false);
                        }
                        jumped = true;
                    }
                }
            }
        }
        if !jumped {
            internal_stop = false;
            core.step()?;
            pc = core.read_core_reg(core.program_counter())?;
            if matches!(
                core.status()?,
                CoreStatus::Halted(HaltReason::Breakpoint(_))
            ) {
                return Ok(false);
            }
        }
        let position = debug
            .get_source_location(u64::from(pc))
            .and_then(|l| l.line.map(|n| (l.path, n)));
        if position.is_some() && position != first {
            return Ok(internal_stop);
        }
        if started.elapsed() > Duration::from_millis(250) {
            break;
        }
    }
    Ok(internal_stop)
}

#[cfg(test)]
mod tests {
    #[test]
    fn instruction_step_over_handles_direct_indirect_and_non_call() {
        use super::{instruction_return_address, thumb_width};
        let at = 0x0801_8b7a;
        let bl = [0xeb, 0xf7, 0x2e, 0xfd];
        assert_eq!(thumb_width([bl[0], bl[1]]), 4);
        assert_eq!(instruction_return_address(&bl, at).unwrap(), Some(at + 4));
        let blx = [0x98, 0x47]; // BLX r3
        assert_eq!(thumb_width(blx), 2);
        assert_eq!(instruction_return_address(&blx, at).unwrap(), Some(at + 2));
        assert_eq!(
            instruction_return_address(&[0xf6, 0xe7], at + 4).unwrap(),
            None
        ); // loop branch
        assert_eq!(
            instruction_return_address(&[0x4f, 0xf4, 0x7a, 0x70], at - 4).unwrap(),
            None
        );
        assert!(instruction_return_address(&bl[..2], at).is_err());
    }

    #[test]
    fn temporary_comparator_hit_is_not_an_external_breakpoint() {
        let destination = 0x0800_0100;
        assert!(super::temporary_step_hit(
            false,
            destination,
            destination | 1,
            true
        ));
        assert!(!super::temporary_step_hit(
            true,
            destination,
            destination,
            true
        ));
        assert!(!super::temporary_step_hit(
            false,
            destination,
            destination + 2,
            true
        ));
        assert!(!super::temporary_step_hit(
            false,
            destination,
            destination,
            false
        ));
    }

    use super::*;
    #[test]
    fn temp_cleanup_preserves_external_and_tracks_unconfirmed_comparators() {
        let at = 0x0800_0120;
        let mut set = BTreeSet::from([at]);
        finish_temporary(&mut set, at, true, |_, _| {
            panic!("must preserve existing breakpoint")
        })
        .unwrap();
        assert!(finish_temporary(&mut set, at, false, |_, _| bail!("lost SWD")).is_err());
        assert!(set.contains(&at));
        finish_temporary(&mut set, at, false, |set, at| {
            set.remove(&at);
            Ok(())
        })
        .unwrap();
        assert!(set.is_empty());
    }
    #[test]
    fn rejects_memory_edges() {
        assert!(within(DTCM, 0x2001_fffc, 4));
        assert!(!within(DTCM, 0x2001_fffd, 4));
        assert!(!within(FLASH, u64::MAX, 4));
        assert!(!within(FLASH, 0x0800_0000, 0));
    }
}
