//! DWARF Watch paths and explicitly requested, verified scalar SRAM edits.
use super::{encode_hex, read_scalar, TargetMap};
use anyhow::{bail, ensure, Context, Result};
use probe_rs::{Core, Error, MemoryInterface};
use probe_rs_debug::{
    stack_frame::StackFrameInfo,
    variable::{Modifier, Variable, VariableLocation, VariableName, VariableType, VariableValue},
    variable_cache::VariableCache,
    DebugInfo, DebugRegisters, StackFrame,
};
pub struct Value {
    pub text: String,
    pub ty: String,
    pub children: bool,
}

pub struct Editable {
    pub text: String,
    pub ty: String,
    pub scope: String,
    pub address: u64,
    pub raw: String,
}

mod arithmetic;
pub(crate) mod members;
pub(crate) mod scalars;
use arithmetic::{Number, Selector as Part, Value as EvalValue};

fn name<'a>(src: &mut &'a str) -> Result<&'a str> {
    *src = src.trim_start();
    let n = src
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    ensure!(
        n != 0 && !src.as_bytes()[0].is_ascii_digit(),
        "expected C identifier"
    );
    let (head, tail) = src.split_at(n);
    *src = tail;
    Ok(head)
}

fn parse(mut src: &str) -> Result<(&str, Vec<Part<'_>>)> {
    ensure!(src.len() <= 256, "Watch expression too long");
    let root = name(&mut src)?;
    let mut parts = Vec::new();
    while !src.trim_start().is_empty() {
        ensure!(parts.len() < 8, "Watch expression nesting limit exceeded");
        src = src.trim_start();
        if let Some(rest) = src.strip_prefix('.') {
            src = rest;
            parts.push(Part::Member(name(&mut src)?));
        } else if let Some(rest) = src.strip_prefix('[') {
            let rest = rest.trim_start();
            let n = rest.bytes().take_while(u8::is_ascii_digit).count();
            ensure!(n > 0, "array index must be a decimal integer constant");
            let i: u64 = rest[..n].parse().context("array index too large")?;
            src = rest[n..]
                .trim_start()
                .strip_prefix(']')
                .context("expected closing ']'")?;
            parts.push(Part::Index(i));
        } else {
            bail!("only named variables, .member, and [constant] are supported");
        }
    }
    Ok((root, parts))
}

pub(super) struct WatchMemory<'a> {
    map: &'a TargetMap,
    core: &'a mut dyn MemoryInterface,
    remaining: usize,
}
impl<'a> WatchMemory<'a> {
    pub(super) fn new(core: &'a mut dyn MemoryInterface, map: &'a TargetMap) -> Self {
        Self {
            core,
            map,
            remaining: 32768,
        }
    }
    fn permit(&mut self, addr: u64, n: usize) -> std::result::Result<(), Error> {
        if n == 0 {
            return Ok(());
        }
        if n > self.remaining {
            return Err(Error::Other("Watch memory read budget exceeded".into()));
        }
        if !self.map.readable(addr, n) {
            return Err(Error::Other(
                "Watch reads RAM/Flash only; MMIO is not read".into(),
            ));
        }
        self.remaining -= n;
        Ok(())
    }
}
macro_rules! read {
    ($op: ident, $t: ty) => {
        fn $op(&mut self, addr: u64, data: &mut [$t]) -> std::result::Result<(), Error> {
            self.permit(addr, std::mem::size_of_val(data))?;
            if data.is_empty() {
                return Ok(());
            }
            self.core.$op(addr, data)
        }
    };
}
macro_rules! deny {
    ($op: ident, $t: ty) => {
        fn $op(&mut self, _: u64, _: &[$t]) -> std::result::Result<(), Error> {
            Err(Error::Other("Watch is read-only".into()))
        }
    };
}

impl MemoryInterface for WatchMemory<'_> {
    read!(read_8, u8);
    read!(read_16, u16);
    read!(read_32, u32);
    read!(read_64, u64);
    deny!(write_8, u8);
    deny!(write_16, u16);
    deny!(write_32, u32);
    deny!(write_64, u64);
    fn supports_native_64bit_access(&mut self) -> bool {
        self.core.supports_native_64bit_access()
    }
    fn supports_8bit_transfers(&self) -> std::result::Result<bool, Error> {
        self.core.supports_8bit_transfers()
    }
    fn flush(&mut self) -> std::result::Result<(), Error> {
        Ok(())
    }
}

fn child(
    cache: &VariableCache,
    parent: &Variable,
    name: &VariableName,
) -> Result<Option<Variable>> {
    let mut vars = cache
        .get_children(parent.variable_key())
        .filter(|v| &v.name == name);
    let first = vars.next().cloned();
    ensure!(vars.next().is_none(), "ambiguous DWARF name: {name}");
    Ok(first)
}

fn resolve(
    info: &DebugInfo,
    cache: &mut VariableCache,
    mem: &mut WatchMemory<'_>,
    context: StackFrameInfo<'_>,
    root: &str,
    path: &[Part<'_>],
    editing: bool,
) -> Result<Option<Variable>> {
    let mut p = cache.root_variable().clone();
    info.cache_deferred_variables(cache, mem, &mut p, context)?;
    let Some(mut v) = child(cache, &p, &VariableName::Named(root.into()))? else {
        return Ok(None);
    };
    for part in path {
        if editing {
            verify_location(&v, context.registers)?;
        }
        ensure!(
            v.is_valid(),
            "Watch value unavailable: {}",
            v.to_string(cache)
        );
        let selector = match part {
            Part::Deref => {
                ensure!(!editing, "pointer-derived values cannot be edited");
                let target = pointer_value(&v, mem, context.registers)?;
                // The probe-rs-debug deferred child must agree with the current
                // pointer value; never reuse a stale pointee after a Watch edit.
                ensure!(
                    target != 0 && mem.map.readable(target, 1),
                    "null or non-RAM/Flash pointer; not dereferenced"
                );
                info.cache_deferred_variables(cache, mem, &mut v, context)?;
                let mut candidates = cache
                    .get_children(v.variable_key())
                    .filter(|c| matches!(&c.name, VariableName::Named(n) if n.starts_with('*')));
                let child = candidates
                    .next()
                    .cloned()
                    .context("DWARF pointee unavailable")?;
                ensure!(
                    candidates.next().is_none()
                        && matches!(child.memory_location, VariableLocation::Address(a) if a == target),
                    "DWARF pointee location does not match the current pointer"
                );
                v = child;
                continue;
            }
            Part::Member(n) => {
                ensure!(
                    !matches!(v.type_name.inner(), VariableType::Pointer(_)),
                    "pointer dereference is not supported"
                );
                VariableName::Named((*n).into())
            }
            Part::Index(i) => {
                let VariableType::Array { count, .. } = v.type_name.inner() else {
                    bail!("indexing requires a fixed DWARF array (not a pointer)")
                };
                ensure!(
                    *i < *count as u64,
                    "array index out of range (length {count})"
                );
                VariableName::Indexed(*i)
            }
        };
        info.cache_deferred_variables(cache, mem, &mut v, context)?;
        v = child(cache, &v, &selector)?
            .with_context(|| format!("DWARF child unavailable: {selector}"))?;
    }
    ensure!(
        v.is_valid(),
        "Watch value unavailable: {}",
        v.to_string(cache)
    );
    if editing {
        verify_location(&v, context.registers)?;
    }
    Ok(Some(v))
}

fn register_alias(at: u64, regs: &DebugRegisters) -> bool {
    regs.0
        .iter()
        .filter_map(|r| r.value)
        .filter_map(|r| -> Option<u64> { r.try_into().ok() })
        .any(|v| v == at)
}

fn pointer_value(v: &Variable, mem: &mut WatchMemory<'_>, regs: &DebugRegisters) -> Result<u64> {
    ensure!(
        matches!(v.type_name.inner(), VariableType::Pointer(_)),
        "dereference requires a DWARF pointer"
    );
    let VariableLocation::Address(at) = v.memory_location else {
        bail!("pointer has no memory location")
    };
    ensure!(
        at % 4 == 0 && !register_alias(at, regs),
        "pointer location is unaligned or may be register-only"
    );
    Ok(mem.read_word_32(at)? as u64)
}

fn leaf(
    v: Variable,
    cache: &VariableCache,
    mem: &mut WatchMemory<'_>,
    regs: &DebugRegisters,
    display: bool,
) -> Result<EvalValue<Value>> {
    let ty = v.type_name();
    if matches!(v.type_name.inner(), VariableType::Pointer(_)) {
        ensure!(display, "pointer arithmetic is not supported");
        let value = format!("{:#010x}", pointer_value(&v, mem, regs)?);
        return Ok(EvalValue::Path(Value {
            text: value,
            ty: ty.to_string(),
            children: false,
        }));
    }
    if matches!(
        v.type_name.inner(),
        VariableType::Struct(_) | VariableType::Array { .. }
    ) {
        ensure!(display, "aggregate cannot be used as a scalar operand");
        return Ok(EvalValue::Path(Value {
            text: ty.to_string(),
            ty: ty.to_string(),
            children: true,
        }));
    }
    let size = v.byte_size.and_then(|n| usize::try_from(n).ok());
    let scalar = size.and_then(|n| scalar_type(&v.type_name, n).ok().map(|k| (k, n)));
    let value =
        if let (Some((kind, n)), VariableLocation::Address(at)) = (scalar, &v.memory_location) {
            ensure!(
                !register_alias(*at, regs),
                "Watch location may be register-only"
            );
            let mut bytes = [0u8; 8];
            mem.read_8(*at, &mut bytes[..n])?;
            scalar_display(kind, &bytes[..n])
        } else {
            v.to_string(cache).chars().take(512).collect()
        };
    finish_leaf(value, &ty, scalar, display)
}

fn finish_leaf(
    value: String,
    ty: &str,
    scalar: Option<(Scalar, usize)>,
    display: bool,
) -> Result<EvalValue<Value>> {
    ensure!(
        !value.trim().is_empty()
            && !value.starts_with("Error:")
            && !value.starts_with("Unimplemented:"),
        "DWARF value unavailable"
    );
    if display {
        return Ok(EvalValue::Path(Value {
            text: value,
            ty: ty.to_string(),
            children: false,
        }));
    }
    let (kind, n) = scalar.context("arithmetic requires a supported numeric DWARF type")?;
    let bits = (n * 8) as u8;
    let value = match kind {
        Scalar::Signed => Number::Signed(value.parse()?, bits),
        Scalar::Unsigned => Number::Unsigned(value.parse()?, bits),
        Scalar::Bool => Number::Unsigned(
            match value.as_str() {
                "true" | "1" => 1,
                "false" | "0" => 0,
                _ => bail!("invalid DWARF bool value"),
            },
            1,
        ),
        Scalar::F32 => Number::F32(value.parse()?),
        Scalar::F64 => Number::F64(value.parse()?),
    };
    Ok(EvalValue::Number(value))
}

pub(super) fn evaluate(
    info: &DebugInfo,
    index: &scalars::Index,
    map: &TargetMap,
    core: &mut Core<'_>,
    frames: &mut [StackFrame],
    frame: isize,
    expr: &str,
) -> Result<Value> {
    let parsed = arithmetic::parse(expr)?;
    ensure!(frame >= -1, "invalid stack frame");
    ensure!(
        core.read_word_32(0xe000edf0)? & (1 << 17) != 0,
        "target is not halted"
    );
    let fresh = DebugRegisters(Vec::new());
    let global_context = StackFrameInfo {
        registers: &fresh,
        frame_base: None,
        canonical_frame_address: None,
    };
    let mut globals = info.create_static_scope_cache();
    let mut locals = if frame >= 0 {
        let f = frames
            .get_mut(frame as usize)
            .context("invalid stack frame")?;
        let ctx = StackFrameInfo {
            registers: &f.registers,
            frame_base: f.frame_base,
            canonical_frame_address: f.canonical_frame_address,
        };
        f.local_variables.as_ref().map(|cache| (cache.clone(), ctx))
    } else {
        None
    };
    let mut mem = WatchMemory::new(core, map);
    let value = evaluate_snapshot(
        info,
        index,
        &parsed,
        &mut mem,
        &mut locals,
        &mut globals,
        global_context,
        &fresh,
    )?;
    ensure!(
        core.read_word_32(0xe000edf0)? & (1 << 17) != 0,
        "target resumed during Watch read"
    );
    Ok(value)
}

fn evaluate_snapshot(
    info: &DebugInfo,
    index: &scalars::Index,
    parsed: &arithmetic::Parsed<'_>,
    mem: &mut WatchMemory<'_>,
    locals: &mut Option<(VariableCache, StackFrameInfo<'_>)>,
    globals: &mut VariableCache,
    global_context: StackFrameInfo<'_>,
    fresh: &DebugRegisters,
) -> Result<Value> {
    let value = parsed.evaluate(|root, path, display| {
        if let Some((cache, ctx)) = locals.as_mut() {
            if let Some(v) = resolve(info, cache, mem, *ctx, root, path, false)? {
                return leaf(v, cache, mem, ctx.registers, display);
            }
        }
        // Resolve frame names first, including failures for shadowing locals.
        // This index is never consulted by the edit path.
        if let Some(s) = index.get(root).filter(|_| path.is_empty()) {
            let mut bytes = [0; 8];
            mem.read_8(s.addr, &mut bytes[..s.size])?;
            let value = scalar_display(s.kind, &bytes[..s.size]);
            if display && s.declaration_only {
                return Ok(EvalValue::Path(Value {
                    text: value,
                    ty: s.ty.clone(),
                    children: false,
                }));
            }
            return finish_leaf(value, &s.ty, Some((s.kind, s.size)), display);
        }
        if let Some(value) = members::evaluate_global(index, root, path, display, mem)? {
            return Ok(value);
        }
        // Building probe-rs-debug's static cache expands every compilation unit.
        // A name no unit declares cannot resolve, so reject it before that cost.
        ensure!(index.has_static(root), "DWARF variable not found: {root}");
        let v = resolve(info, globals, mem, global_context, root, path, false)?
            .with_context(|| format!("DWARF variable not found: {root}"))?;
        leaf(v, globals, mem, fresh, display)
    })?;
    Ok(match value {
        EvalValue::Path(s) => s,
        EvalValue::Number(n) => {
            let (value, ty) = n.display();
            Value {
                text: value,
                ty: ty.to_string(),
                children: false,
            }
        }
    })
}

// probe-rs-debug 0.27 interprets a register-only DWARF location as if the
// register contents were an address. Reject all potential aliases, including
// the aggregate holding a selected member. An otherwise real address may
// be conservatively refused if a recovered register happens to equal it.
fn verify_location(v: &Variable, registers: &DebugRegisters) -> Result<u64> {
    let VariableLocation::Address(at) = v.memory_location else {
        bail!("Watch value has no writable memory location");
    };
    ensure!(
        !register_alias(at, registers),
        "Watch location may be register-only; memory write refused"
    );
    let mut ty = &v.type_name;
    while let VariableType::Modified(modifier, inner) = ty {
        ensure!(
            !matches!(modifier, Modifier::Const | Modifier::Atomic),
            "const/atomic Watch values cannot be changed"
        );
        ty = inner;
    }
    Ok(at)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scalar {
    Signed,
    Unsigned,
    Bool,
    F32,
    F64,
}

fn scalar_type(ty: &VariableType, n: usize) -> Result<Scalar> {
    let VariableType::Base(name) = ty.inner() else {
        bail!("only writable base scalars are supported");
    };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let kind = match name.as_str() {
        "bool" | "_Bool" if n == 1 => Scalar::Bool,
        "float" | "f32" if n == 4 => Scalar::F32,
        "double" | "f64" if n == 8 => Scalar::F64,
        "signed char" | "i8" if n == 1 => Scalar::Signed,
        "unsigned char" | "u8" if n == 1 => Scalar::Unsigned,
        "short" | "short int" | "signed short" | "signed short int" | "i16" if n == 2 => {
            Scalar::Signed
        }
        "unsigned short" | "short unsigned" | "unsigned short int" | "short unsigned int"
        | "u16"
            if n == 2 =>
        {
            Scalar::Unsigned
        }
        "int" | "signed" | "signed int" | "long" | "long int" | "signed long"
        | "signed long int" | "i32" | "isize"
            if n == 4 =>
        {
            Scalar::Signed
        }
        "unsigned" | "unsigned int" | "long unsigned" | "unsigned long" | "long unsigned int"
        | "unsigned long int" | "u32" | "usize"
            if n == 4 =>
        {
            Scalar::Unsigned
        }
        "long long" | "long long int" | "signed long long" | "signed long long int" | "i64"
            if n == 8 =>
        {
            Scalar::Signed
        }
        "long long unsigned"
        | "long long unsigned int"
        | "unsigned long long"
        | "unsigned long long int"
        | "u64"
            if n == 8 =>
        {
            Scalar::Unsigned
        }
        _ => bail!("unsupported scalar type or size: {name} ({n} bytes)"),
    };
    Ok(kind)
}

fn scalar_bytes(kind: Scalar, n: usize, input: &str) -> Result<Vec<u8>> {
    ensure!(input.len() <= 128, "Watch value too long");
    let input = input.trim();
    match kind {
        Scalar::Bool => Ok(vec![match input {
            "false" | "0" => 0,
            "true" | "1" => 1,
            _ => bail!("expected true, false, 0 or 1"),
        }]),
        Scalar::F32 => {
            let v: f32 = input.parse()?;
            ensure!(v.is_finite(), "expected a finite 32-bit float");
            Ok(v.to_le_bytes().to_vec())
        }
        Scalar::F64 => {
            let v: f64 = input.parse()?;
            ensure!(v.is_finite(), "expected a finite 64-bit float");
            Ok(v.to_le_bytes().to_vec())
        }
        Scalar::Signed | Scalar::Unsigned => {
            let (neg, digits) = if let Some(x) = input.strip_prefix('-') {
                (true, x)
            } else {
                (false, input.strip_prefix('+').unwrap_or(input))
            };
            let (digits, radix) = if let Some(x) = digits
                .strip_prefix("0x")
                .or_else(|| digits.strip_prefix("0X"))
            {
                (x, 16)
            } else if let Some(x) = digits
                .strip_prefix("0b")
                .or_else(|| digits.strip_prefix("0B"))
            {
                (x, 2)
            } else {
                (digits, 10)
            };
            ensure!(
                !digits.is_empty() && !digits.starts_with(['+', '-']),
                "expected one scalar integer"
            );
            let magnitude = u64::from_str_radix(digits, radix)? as i128;
            let value = if neg { -magnitude } else { magnitude };
            let bits = n * 8;
            let (min, max) = if kind == Scalar::Signed {
                (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
            } else {
                (0, (1i128 << bits) - 1)
            };
            ensure!(
                (min..=max).contains(&value),
                "value out of range for {bits}-bit scalar"
            );
            Ok((value as u64).to_le_bytes()[..n].to_vec())
        }
    }
}

pub(super) fn scalar_display(kind: Scalar, bytes: &[u8]) -> String {
    let mut fixed = [0; 8];
    fixed[..bytes.len()].copy_from_slice(bytes);
    let u = u64::from_le_bytes(fixed);
    match kind {
        Scalar::Signed => {
            let shift = 64 - bytes.len() * 8;
            (((u << shift) as i64) >> shift).to_string()
        }
        Scalar::Unsigned => u.to_string(),
        Scalar::Bool => (u != 0).to_string(),
        Scalar::F32 => f32::from_bits(u as u32).to_string(),
        Scalar::F64 => f64::from_bits(u).to_string(),
    }
}

fn ram_scalar(map: &TargetMap, at: u64, n: usize) -> bool {
    matches!(n, 1 | 2 | 4 | 8) && at % n as u64 == 0 && map.writable(at, n)
}

pub(super) fn verify_cache(core: &mut Core<'_>, map: &TargetMap, at: u64, n: usize) -> Result<()> {
    if map.check_dcache(at, n) {
        // SWD bypasses the core data cache. Never change cache state silently.
        let ccr = core
            .read_word_32(0xe000_ed14)
            .context("无法确认数据缓存状态")?;
        ensure!(
            ccr & (1 << 16) == 0,
            "数据缓存已启用，无法安全写入此 RAM 区域。可写入内存映射中明确标识的 TCM"
        );
    }
    Ok(())
}

pub(super) struct Write<'a> {
    pub value: &'a str,
    pub expected_addr: u64,
    pub expected_raw: &'a str,
}

fn edit_resolved(
    map: &TargetMap,
    core: &mut Core<'_>,
    cache: &mut VariableCache,
    mut v: Variable,
    scope: &str,
    write: Option<Write<'_>>,
) -> Result<Editable> {
    let VariableLocation::Address(at) = v.memory_location else {
        bail!("no writable memory location");
    };
    let n = usize::try_from(v.byte_size.context("unknown Watch value size")?)?;
    ensure!(
        ram_scalar(map, at, n),
        "只能修改当前芯片可写 RAM 中自然对齐的标量"
    );
    let kind = scalar_type(&v.type_name, n)?;
    let halted = |core: &mut Core<'_>| -> Result<bool> {
        Ok(core.read_word_32(0xe000edf0)? & (1 << 17) != 0)
    };
    ensure!(halted(core)?, "target resumed before Watch read");
    verify_cache(core, map, at, n)?;
    let old = read_scalar(core, at, n)?;
    ensure!(halted(core)?, "target resumed during Watch read");
    let bytes = if let Some(w) = write {
        ensure!(
            w.expected_addr == at && w.expected_raw == encode_hex(&old),
            "Watch location or value changed; inspect again before editing"
        );
        let next = scalar_bytes(kind, n, w.value)?;
        // This command performs exactly one typed scalar write. No retries,
        // automatic resumes, cache maintenance, or writes to a neighboring word.
        ensure!(halted(core)?, "target resumed before Watch write");
        verify_cache(core, map, at, n)?;
        if next != old {
            core.write_8(at, &next)
                .context("Watch write failed; read state before retrying")?;
            core.flush()
                .context("Watch write flush failed; result unconfirmed")?;
        }
        ensure!(
            halted(core)?,
            "target resumed after Watch write; result unconfirmed"
        );
        let observed =
            read_scalar(core, at, n).context("Watch write readback failed; result unconfirmed")?;
        ensure!(
            halted(core)? && observed == next,
            "Watch write readback mismatch; result unconfirmed"
        );
        let display = scalar_display(kind, &observed);
        v.set_value(VariableValue::Valid(display));
        cache.update_variable(&v)?;
        observed
    } else {
        old
    };
    Ok(Editable {
        text: scalar_display(kind, &bytes),
        ty: v.type_name().to_string(),
        scope: scope.to_owned(),
        address: at,
        raw: encode_hex(&bytes),
    })
}

pub(super) fn edit(
    info: &DebugInfo,
    index: &scalars::Index,
    map: &TargetMap,
    core: &mut Core<'_>,
    frames: &mut [StackFrame],
    frame: isize,
    expr: &str,
    scope: &str,
    write: Option<Write<'_>>,
) -> Result<Editable> {
    ensure!(
        matches!(scope, "auto" | "local" | "global"),
        "invalid Watch scope"
    );
    ensure!(
        write.is_none() || scope != "auto",
        "resolve scope before writing"
    );
    ensure!(
        frame >= -1 && (scope != "local" || frame >= 0),
        "invalid stack frame"
    );
    let (root, path) = parse(expr)?;
    ensure!(
        core.read_word_32(0xe000edf0)? & (1 << 17) != 0,
        "target is not halted"
    );
    if scope != "global" && frame >= 0 {
        let f = frames
            .get_mut(frame as usize)
            .context("invalid stack frame")?;
        if let Some(cache) = f.local_variables.as_mut() {
            let ctx = StackFrameInfo {
                registers: &f.registers,
                frame_base: f.frame_base,
                canonical_frame_address: f.canonical_frame_address,
            };
            let v = resolve(
                info,
                cache,
                &mut WatchMemory::new(core, map),
                ctx,
                root,
                &path,
                true,
            )?;
            if let Some(v) = v {
                return edit_resolved(map, core, cache, v, "local", write);
            }
        }
        ensure!(
            scope != "local",
            "local variable unavailable in selected frame"
        );
    }
    ensure!(
        !index.get(root).is_some_and(|v| v.declaration_only),
        "extern without a DWARF location is read-only"
    );
    // A static global must resolve without any live frame register values.
    // A register-based global location is therefore never writable.
    let regs = DebugRegisters(Vec::new());
    let ctx = StackFrameInfo {
        registers: &regs,
        frame_base: None,
        canonical_frame_address: None,
    };
    ensure!(index.has_static(root), "DWARF variable not found: {root}");
    let mut cache = info.create_static_scope_cache();
    let v = resolve(
        info,
        &mut cache,
        &mut WatchMemory::new(core, map),
        ctx,
        root,
        &path,
        true,
    )?
    .with_context(|| format!("DWARF variable not found: {root}"))?;
    edit_resolved(map, core, &mut cache, v, "global", write)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_write_values_and_ram_are_bounded() {
        assert_eq!(scalar_bytes(Scalar::Signed, 1, "-0x80").unwrap(), [0x80]);
        assert_eq!(scalar_bytes(Scalar::Unsigned, 2, "0b101").unwrap(), [5, 0]);
        assert_eq!(scalar_bytes(Scalar::Bool, 1, "true").unwrap(), [1]);
        assert_eq!(scalar_display(Scalar::Signed, &[0x80]), "-128");
        for bad in ["-129", "128", "0x+1", "0x", "--1", "1.0"] {
            assert!(scalar_bytes(Scalar::Signed, 1, bad).is_err(), "{bad}");
        }
        assert!(scalar_bytes(Scalar::Unsigned, 8, "18446744073709551616").is_err());
        assert!(scalar_bytes(Scalar::F32, 4, "inf").is_err());
        assert!(scalar_bytes(Scalar::F64, 8, "nan").is_err());
        let map = TargetMap::for_target(&crate::debug::catalog::resolve("STM32H743VI").unwrap());
        for (address, n) in [
            (0x0800_0000, 4),
            (0x4000_0000, 4),
            (0x2400_0001, 4),
            (0x3001_fffe, 4),
            (0x3800_0000, 3),
        ] {
            assert!(!ram_scalar(&map, address, n));
        }
        let f = TargetMap::for_target(&crate::debug::catalog::resolve("STM32F407VG").unwrap());
        assert!(ram_scalar(&f, 0x1000_0000, 4));
        assert!(!ram_scalar(&map, 0x1000_0000, 4));
        assert!(!ram_scalar(&f, 0x2400_0000, 4));
        assert!(ram_scalar(&map, 0x2000_0000, 8));
        assert!(map.readable(0x0800_0000, 4));
        assert!(!map.readable(0x3001_ffff, 2));
        assert!(!map.readable(0x4000_0000, 4));
    }
    #[test]
    fn bounded_paths() {
        assert!(
            matches!(parse(" dev . channel [ 12 ] .value ").unwrap(), ("dev", p) if matches!(p.as_slice(), [Part::Member("channel"), Part::Index(12), Part::Member("value")]))
        );
        for bad in [
            "x()",
            "*x",
            "x=1",
            "x->y",
            "x[i]",
            "x[-1]",
            "x[18446744073709551616]",
            "x.y.y.y.y.y.y.y.y.y",
            "0",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
