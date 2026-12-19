//! Read just the selected DWARF object. No recursive static-cache walk,
//! implicit pointee reads, MMIO, register-as-address guesses or writes.
use super::*;

pub struct Member {
    pub path: String,
    pub value: Value,
}

pub struct Members {
    pub ty: String,
    pub rows: Vec<Member>,
    pub truncated: bool,
}
use gimli::{self as g, AttributeValue as A, UnitOffset as Off};
use probe_rs_debug::variable::VariableNodeType;

type Reader<'a> = g::EndianSlice<'a, g::LittleEndian>;
type Die<'a, 'b, 'c> = g::DebuggingInformationEntry<'a, 'b, Reader<'c>>;
const LIMIT: usize = 64;

fn type_ref(d: &Die<'_, '_, '_>) -> Result<Off> {
    let Some(A::UnitRef(o)) = d.attr_value(g::DW_AT_type)? else {
        bail!("missing unit-local type")
    };
    Ok(o)
}

fn unsigned(d: &Die<'_, '_, '_>, k: g::DwAt) -> Result<usize> {
    let n = d
        .attr_value(k)?
        .and_then(|a| a.udata_value())
        .context("missing constant type layout")?;
    Ok(usize::try_from(n)?)
}

#[derive(Clone)]
enum Kind {
    Record(Off),
    Array(Box<Ty>, usize),
    Scalar(Scalar),
    Pointer,
}
#[derive(Clone)]
struct Ty {
    name: String,
    size: usize,
    kind: Kind,
}
impl Ty {
    fn aggregate(&self) -> bool {
        matches!(self.kind, Kind::Record(_) | Kind::Array(..))
    }
    fn value(&self, mem: &mut WatchMemory<'_>, at: u64) -> Result<String> {
        if self.aggregate() {
            return Ok(self.name.clone());
        }
        ensure!((1..=8).contains(&self.size), "unsupported scalar size");
        let mut b = [0; 8];
        mem.read_8(at, &mut b[..self.size])?;
        match self.kind {
            Kind::Scalar(k) => Ok(scalar_display(k, &b[..self.size])),
            Kind::Pointer => Ok(format!("{:#010x}", u64::from_le_bytes(b))),
            _ => unreachable!(),
        }
    }
}

struct Layout<'a, 'b> {
    dw: &'a g::Dwarf<Reader<'b>>,
    u: g::Unit<Reader<'b>>,
}

impl<'a, 'b> Layout<'a, 'b> {
    fn new(dw: &'a g::Dwarf<Reader<'b>>, cu: g::DebugInfoOffset) -> Result<Self> {
        Ok(Self {
            dw,
            u: dw.unit(dw.debug_info.header_from_offset(cu)?)?,
        })
    }
    fn label(&self, d: &Die<'_, '_, 'b>) -> Result<String> {
        let Some(n) = d.attr_value(g::DW_AT_name)? else {
            return Ok(String::new());
        };
        let name = self.dw.attr_string(&self.u, n)?.to_string()?;
        ensure!(name.len() <= 128, "DWARF name too long");
        Ok(name.to_owned())
    }
    fn ty(&self, off: Off, depth: usize) -> Result<Ty> {
        ensure!(depth < 20, "invalid DWARF type chain");
        let d = self.u.entry(off)?;
        let mut name = self.label(&d)?;
        let size = || unsigned(&d, g::DW_AT_byte_size);
        let (size, kind) = match d.tag() {
            g::DW_TAG_typedef
            | g::DW_TAG_const_type
            | g::DW_TAG_volatile_type
            | g::DW_TAG_restrict_type => {
                let mut t = self.ty(type_ref(&d)?, depth + 1)?;
                if !name.is_empty() {
                    t.name = name;
                }
                return Ok(t);
            }
            g::DW_TAG_structure_type | g::DW_TAG_union_type => {
                if name.is_empty() {
                    name = "(anonymous)".into();
                }
                (size()?, Kind::Record(off))
            }
            g::DW_TAG_pointer_type => {
                name = "pointer".into();
                ensure!(
                    self.u.encoding().address_size == 4 && size().unwrap_or(4) == 4,
                    "unsupported pointer size"
                );
                (4, Kind::Pointer)
            }
            g::DW_TAG_base_type | g::DW_TAG_enumeration_type => {
                let n = size()?;
                ensure!(matches!(n, 1 | 2 | 4 | 8), "unsupported scalar size");
                let Some(A::Encoding(enc)) = d.attr_value(g::DW_AT_encoding)? else {
                    bail!("unknown scalar encoding")
                };
                let k = match enc {
                    g::DW_ATE_signed | g::DW_ATE_signed_char => Scalar::Signed,
                    g::DW_ATE_unsigned | g::DW_ATE_unsigned_char => Scalar::Unsigned,
                    g::DW_ATE_boolean if n == 1 => Scalar::Bool,
                    g::DW_ATE_float if n == 4 => Scalar::F32,
                    g::DW_ATE_float if n == 8 => Scalar::F64,
                    _ => bail!("unsupported scalar encoding"),
                };
                (n, Kind::Scalar(k))
            }
            g::DW_TAG_array_type => {
                let mut elem = self.ty(type_ref(&d)?, depth + 1)?;
                let mut tree = self.u.entries_tree(Some(off))?;
                let mut children = tree.root()?.children();
                let mut dims = Vec::new();
                while let Some(child) = children.next()? {
                    let r = child.entry();
                    ensure!(
                        dims.len() < 8 && r.tag() == g::DW_TAG_subrange_type,
                        "unsupported array dimensions"
                    );
                    if r.attr_value(g::DW_AT_lower_bound)?.is_some() {
                        ensure!(
                            unsigned(r, g::DW_AT_lower_bound)? == 0,
                            "nonzero lower bound"
                        );
                    }
                    let n = if r.attr_value(g::DW_AT_count)?.is_some() {
                        unsigned(r, g::DW_AT_count)?
                    } else {
                        unsigned(r, g::DW_AT_upper_bound)?
                            .checked_add(1)
                            .context("invalid array size")?
                    };
                    ensure!(n > 0, "zero-length array");
                    dims.push(n);
                }
                ensure!(!dims.is_empty(), "unknown array length");
                for n in dims.into_iter().rev() {
                    let size = n.checked_mul(elem.size).context("array too large")?;
                    elem = Ty {
                        name: format!("{}[{n}]", elem.name),
                        size,
                        kind: Kind::Array(Box::new(elem), n),
                    };
                }
                return Ok(elem);
            }
            _ => bail!("unsupported DWARF type"),
        };
        ensure!(size > 0, "empty object");
        Ok(Ty { name, size, kind })
    }
    fn fields(&self, t: &Ty) -> Result<(Vec<(String, usize, Option<Ty>)>, bool)> {
        let mut out = vec![];
        match &t.kind {
            Kind::Record(off) => {
                let mut tree = self.u.entries_tree(Some(*off))?;
                let root = tree.root()?;
                let union = root.entry().tag() == g::DW_TAG_union_type;
                let mut children = root.children();
                let mut visited = 0;
                while let Some(child) = children.next()? {
                    visited += 1;
                    if visited > 256 || out.len() == LIMIT {
                        return Ok((out, true));
                    }
                    let f = child.entry();
                    if f.tag() != g::DW_TAG_member {
                        continue;
                    }
                    let label = self.label(f)?;
                    let layout = (|| -> Result<_> {
                        ensure!(
                            f.attr_value(g::DW_AT_bit_size)?.is_none()
                                && f.attr_value(g::DW_AT_data_bit_offset)?.is_none(),
                            "bit-field"
                        );
                        let offset = if union {
                            0
                        } else {
                            unsigned(f, g::DW_AT_data_member_location)?
                        };
                        let field = self.ty(type_ref(f)?, 0)?;
                        ensure!(
                            offset
                                .checked_add(field.size)
                                .is_some_and(|end| end <= t.size),
                            "member out of bounds"
                        );
                        Ok((offset, Some(field)))
                    })()
                    .unwrap_or((0, None));
                    out.push((label, layout.0, layout.1));
                }
            }
            Kind::Array(elem, n) => {
                for i in 0..LIMIT.min(*n) {
                    out.push((format!("[{i}]"), i * elem.size, Some((**elem).clone())));
                }
                return Ok((out, *n > LIMIT));
            }
            _ => bail!("not a structure or array"),
        }
        Ok((out, false))
    }
    fn select(
        &self,
        map: &TargetMap,
        mut t: Ty,
        mut at: u64,
        path: &[Part<'_>],
    ) -> Result<(Ty, u64)> {
        ensure!(
            map.readable(at, t.size),
            "object outside approved RAM/Flash"
        );
        for part in path {
            let (delta, field) = match (part, &t.kind) {
                (Part::Member(n), Kind::Record(_)) => {
                    let rows = self.fields(&t)?.0;
                    let mut matches = rows.into_iter().filter(|row| row.0 == *n);
                    let (_, offset, ty) = matches.next().context("member unavailable")?;
                    ensure!(matches.next().is_none(), "ambiguous member");
                    (offset, ty.context("unsupported member layout")?)
                }
                (Part::Index(i), Kind::Array(elem, count)) if *i < *count as u64 => {
                    (*i as usize * elem.size, (**elem).clone())
                }
                _ => bail!("invalid member or index"),
            };
            at = at.checked_add(delta as u64).context("address overflow")?;
            t = field;
        }
        Ok((t, at))
    }
    fn render(
        &self,
        t: Ty,
        at: u64,
        path: &[Part<'_>],
        src: &str,
        mem: &mut WatchMemory<'_>,
    ) -> Result<Members> {
        let (t, at) = self.select(mem.map, t, at, path)?;
        let (rows, truncated) = self.fields(&t)?;
        let mut members = Vec::new();
        for (name, offset, ty) in rows {
            let sep = if matches!(t.kind, Kind::Array(..)) {
                ""
            } else {
                "."
            };
            let key = format!("{src}{sep}{name}");
            let (name_ty, value, children) = if let Some(field) = ty {
                let children = field.aggregate() && parse(&key).is_ok();
                let v = field.value(mem, at + offset as u64)?;
                (field.name, v, children)
            } else {
                ("?".to_string(), "—".to_string(), false)
            };
            members.push(Member {
                path: key,
                value: Value {
                    text: value,
                    ty: name_ty,
                    children,
                },
            });
        }
        Ok(Members {
            ty: t.name,
            rows: members,
            truncated,
        })
    }
}

fn global<'a, 'b>(
    dw: &'a g::Dwarf<Reader<'b>>,
    index: &scalars::Index,
    root: &str,
) -> Result<Option<(Layout<'a, 'b>, Ty, u64)>> {
    let Some(binding) = index.objects.get(root) else {
        return Ok(None);
    };
    let &(cu, die, addr, size) = binding.as_ref().context("ambiguous global")?;
    let layout = Layout::new(dw, cu)?;
    let t = layout.ty(type_ref(&layout.u.entry(die)?)?, 0)?;
    ensure!(size == t.size, "ELF and DWARF size mismatch");
    Ok(Some((layout, t, addr)))
}

// Avoid loading unrelated globals when Expressions requests a tree root.
// Scalar/pointer objects and explicit dereferences keep the normal evaluator.
pub(super) fn evaluate_global(
    index: &scalars::Index,
    root: &str,
    path: &[Part<'_>],
    display: bool,
    mem: &mut WatchMemory<'_>,
) -> Result<Option<EvalValue<Value>>> {
    if path.iter().any(|p| matches!(p, Part::Deref)) {
        return Ok(None);
    }
    let Some(sections) = &index.sections else {
        return Ok(None);
    };
    let dw = sections.borrow(|b| Reader::new(b, g::LittleEndian));
    let Ok(Some((layout, t, at))) = global(&dw, index, root) else {
        return Ok(None);
    };
    if !t.aggregate() {
        return Ok(None);
    }
    let (t, at) = match layout.select(mem.map, t, at, path) {
        Ok(v) => v,
        // Preserve the previous expression evaluator for non-tree selectors
        // such as a bit-field or a member beyond the tree display cap.
        Err(_) if path.iter().any(|p| matches!(p, Part::Member(_))) => return Ok(None),
        Err(e) => return Err(e),
    };
    let value = t.value(mem, at)?;
    if let Kind::Scalar(k) = t.kind {
        return Ok(Some(finish_leaf(
            value,
            &t.name,
            Some((k, t.size)),
            display,
        )?));
    }
    ensure!(display, "aggregate/pointer cannot be a scalar operand");
    Ok(Some(EvalValue::Path(Value {
        text: value,
        ty: t.name.clone(),
        children: t.aggregate(),
    })))
}

fn snapshot(
    index: &scalars::Index,
    frames: &[StackFrame],
    frame: isize,
    src: &str,
    scope: &str,
    mem: &mut WatchMemory<'_>,
) -> Result<Members> {
    let (root, path) = parse(src)?;
    ensure!(
        matches!(scope, "global" | "local" | "auto"),
        "invalid Watch scope"
    );
    ensure!(
        frame >= -1 && (frame < 0 || ((frame as usize) < frames.len() && frame < 32)),
        "invalid stack frame"
    );
    let dw = index
        .sections
        .as_ref()
        .context("missing DWARF")?
        .borrow(|b| Reader::new(b, g::LittleEndian));
    if scope != "global" && frame >= 0 {
        let f = &frames[frame as usize];
        let cache = f
            .local_variables
            .as_ref()
            .context("local scope unavailable")?;
        let VariableNodeType::DirectLookup(cu, fun) = cache.root_variable().variable_node_type
        else {
            bail!("unknown local DWARF scope")
        };
        let layout = Layout::new(&dw, cu)?;
        let mut it = layout.u.entries_at_offset(fun)?;
        let mut depth = 0;
        let mut resolved = None;
        // Bind only direct function locals. Never guess a shadowed name in a
        // nested lexical block or silently substitute a global of that name.
        for visited in 0..=4096 {
            ensure!(visited < 4096, "function DIE limit");
            let Some((delta, d)) = it.next_dfs()? else {
                break;
            };
            depth += delta;
            if visited == 0 {
                continue;
            }
            if depth <= 0 {
                break;
            }
            if !matches!(d.tag(), g::DW_TAG_variable | g::DW_TAG_formal_parameter)
                || layout.label(d)? != root
            {
                continue;
            }
            ensure!(depth == 1 && resolved.is_none(), "ambiguous local scope");
            let Some(A::Exprloc(expr)) = d.attr_value(g::DW_AT_location)? else {
                bail!("local location unavailable")
            };
            let mut ops = expr.operations(layout.u.encoding());
            let at = match ops.next()? {
                Some(g::Operation::FrameOffset { offset }) => f
                    .frame_base
                    .context("missing frame base")?
                    .checked_add_signed(offset)
                    .context("invalid frame offset")?,
                Some(g::Operation::Address { address }) => address,
                _ => bail!("local requires a fixed frame or memory location"),
            };
            ensure!(ops.next()?.is_none(), "complex local location");
            resolved = Some((layout.ty(type_ref(d)?, 0)?, at));
        }
        if let Some((t, at)) = resolved {
            return layout.render(t, at, &path, src, mem);
        }
    }
    ensure!(
        scope != "local",
        "local variable not found in selected frame"
    );
    let (layout, t, at) =
        global(&dw, index, root)?.context("unique global definition not found")?;
    layout.render(t, at, &path, src, mem)
}

pub(crate) fn expand(
    index: &scalars::Index,
    map: &TargetMap,
    core: &mut dyn MemoryInterface,
    frames: &[StackFrame],
    frame: isize,
    src: &str,
    scope: &str,
) -> Result<Members> {
    ensure!(
        core.read_word_32(0xe000edf0)? & (1 << 17) != 0,
        "target is not halted"
    );
    let value = snapshot(
        index,
        frames,
        frame,
        src,
        scope,
        &mut WatchMemory {
            map,
            core,
            remaining: LIMIT * 8,
        },
    )?;
    ensure!(
        core.read_word_32(0xe000edf0)? & (1 << 17) != 0,
        "target resumed during Watch read"
    );
    Ok(value)
}
