//! Side-effect-free C expression subset for Cortex-M (ILP32).
use anyhow::{bail, ensure, Result};

#[derive(Debug, Clone, Copy)]
pub(super) enum Number {
    Signed(i64, u8),
    Unsigned(u64, u8),
    F32(f32),
    F64(f64),
}

impl Number {
    pub(super) fn display(self) -> (String, &'static str) {
        match self {
            Self::Signed(v, b) => (v.to_string(), if b == 64 { "int64_t" } else { "int" }),
            Self::Unsigned(v, 1) => ((v != 0).to_string(), "bool"),
            Self::Unsigned(v, b) => (
                v.to_string(),
                if b == 64 { "uint64_t" } else { "unsigned int" },
            ),
            Self::F32(v) => (v.to_string(), "float"),
            Self::F64(v) => (v.to_string(), "double"),
        }
    }
    fn boolean(v: bool) -> Self {
        Self::Signed(i64::from(v), 32)
    }
    fn truth(self) -> bool {
        match self {
            Self::Signed(x, _) => x != 0,
            Self::Unsigned(x, _) => x != 0,
            Self::F32(x) => x != 0.0,
            Self::F64(x) => x != 0.0,
        }
    }
    fn promote(self) -> Self {
        match self {
            Self::Signed(x, 0..=31) => Self::Signed(x, 32),
            Self::Unsigned(x, 0..=31) => Self::Signed(x as i64, 32),
            x => x,
        }
    }
    fn float(self) -> f64 {
        match self {
            Self::Signed(x, _) => x as f64,
            Self::Unsigned(x, _) => x as f64,
            Self::F32(x) => x as f64,
            Self::F64(x) => x,
        }
    }
    fn float32(self) -> f32 {
        match self {
            Self::Signed(x, _) => x as f32,
            Self::Unsigned(x, _) => x as f32,
            Self::F32(x) => x,
            Self::F64(x) => x as f32,
        }
    }
    fn integer(self) -> Result<(u64, u8, bool)> {
        match self.promote() {
            Self::Signed(x, b) => Ok((x as u64, b, false)),
            Self::Unsigned(x, b) => Ok((x, b, true)),
            _ => bail!("integer operand required"),
        }
    }
    fn from_bits(x: u64, b: u8, u: bool) -> Self {
        match (b, u) {
            (32, false) => Self::Signed(x as i32 as i64, 32),
            (32, true) => Self::Unsigned(x as u32 as u64, 32),
            (_, false) => Self::Signed(x as i64, 64),
            (_, true) => Self::Unsigned(x, 64),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Selector<'a> {
    Member(&'a str),
    Index(u64),
    Deref,
}

#[derive(Debug, Clone, Copy)]
enum Cast {
    Int(u8, bool),
    Bool,
    F32,
    F64,
}
impl Cast {
    fn named(s: &str) -> Option<Self> {
        use Cast::*;
        Some(match s {
            "_Bool" | "bool" => Bool,
            "float" => F32,
            "double" => F64,
            "signed char" | "int8_t" => Int(8, false),
            "unsigned char" | "uint8_t" => Int(8, true),
            "short" | "short int" | "signed short" | "signed short int" | "int16_t" => {
                Int(16, false)
            }
            "unsigned short" | "unsigned short int" | "uint16_t" => Int(16, true),
            "signed" | "signed int" | "int" | "long" | "long int" | "signed long"
            | "signed long int" | "int32_t" => Int(32, false),
            "unsigned" | "unsigned int" | "unsigned long" | "unsigned long int" | "uint32_t" => {
                Int(32, true)
            }
            "long long"
            | "long long int"
            | "signed long long"
            | "signed long long int"
            | "int64_t" => Int(64, false),
            "unsigned long long" | "unsigned long long int" | "uint64_t" => Int(64, true),
            _ => return None,
        })
    }
    fn apply(self, x: Number) -> Result<Number> {
        Ok(match self {
            Self::F64 => Number::F64(x.float()),
            Self::F32 => Number::F32(x.float32()),
            Self::Bool => Number::Unsigned(u64::from(x.truth()), 1),
            Self::Int(bits, unsigned) => {
                let v = match x {
                    Number::Signed(n, _) => n as u64,
                    Number::Unsigned(n, _) => n,
                    _ => {
                        let n = x.float().trunc();
                        let end = 2f64.powi(i32::from(bits) - i32::from(!unsigned));
                        ensure!(
                            n.is_finite() && n >= if unsigned { 0.0 } else { -end } && n < end,
                            "floating-point value out of integer range"
                        );
                        if unsigned {
                            n as u64
                        } else {
                            n as i64 as u64
                        }
                    }
                };
                if bits >= 32 {
                    Number::from_bits(v, bits, unsigned)
                } else if unsigned {
                    Number::Unsigned(v & ((1 << bits) - 1), bits)
                } else {
                    let shift = 64 - bits;
                    Number::Signed(((v << shift) as i64) >> shift, bits)
                }
            }
        })
    }
}

#[derive(Debug)]
enum Expr<'a> {
    Name(&'a str),
    Literal(Number),
    Member(Box<Self>, &'a str),
    Index(Box<Self>, Box<Self>),
    Deref(Box<Self>),
    Unary(&'a str, Box<Self>),
    Binary(&'a str, Box<Self>, Box<Self>),
    Cast(Cast, Box<Self>),
    Conditional(Box<Self>, Box<Self>, Box<Self>),
}

struct Parser<'a> {
    tokens: Vec<&'a str>,
    cursor: usize,
}
fn id(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}
fn lexer(mut s: &str) -> Result<Vec<&str>> {
    let mut out = Vec::new();
    ensure!(s.len() <= 256, "expression too long");
    while !s.is_empty() {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        ensure!(out.len() < 96, "expression token limit exceeded");
        let bs = s.as_bytes();
        let n = if id(bs[0]) {
            bs.iter()
                .take_while(|&&b| id(b) || b.is_ascii_digit())
                .count()
        } else if bs[0].is_ascii_digit()
            || (bs[0] == b'.' && bs.get(1).is_some_and(u8::is_ascii_digit))
        {
            let hex = s.starts_with("0x") || s.starts_with("0X");
            let mut i = 1;
            while i < bs.len()
                && (id(bs[i])
                    || bs[i].is_ascii_digit()
                    || bs[i] == b'.'
                    || (!hex && matches!(bs[i], b'+' | b'-') && matches!(bs[i - 1], b'e' | b'E')))
            {
                i += 1
            }
            i
        } else if [
            "++", "--", "->", "<<", ">>", "==", "!=", "<=", ">=", "&&", "||", "//", "/*",
        ]
        .iter()
        .any(|p| s.starts_with(p))
        {
            2
        } else {
            ensure!(
                b"+-*/%~!<>&^|().[]?:".contains(&bs[0]),
                "unsupported expression syntax"
            );
            1
        };
        out.push(&s[..n]);
        s = &s[n..];
    }
    Ok(out)
}

fn literal(s: &str) -> Result<Number> {
    let text = s.to_ascii_lowercase();
    let hex = text.starts_with("0x");
    if !hex && (text.contains('.') || text.contains('e')) {
        if let Some(x) = text.strip_suffix('f') {
            let f: f32 = x.parse()?;
            ensure!(f.is_finite(), "float constant out of range");
            return Ok(Number::F32(f));
        }
        let f: f64 = text.parse()?;
        ensure!(f.is_finite(), "double constant out of range");
        return Ok(Number::F64(f));
    }
    let n = text.trim_end_matches(['u', 'l']).len();
    let (digits, suffix) = text.split_at(n);
    ensure!(
        matches!(suffix, "" | "u" | "l" | "ll" | "ul" | "ull" | "lu" | "llu"),
        "unsupported integer suffix"
    );
    let (value, decimal) = if let Some(x) = digits.strip_prefix("0x") {
        (u64::from_str_radix(x, 16)?, false)
    } else if let Some(x) = digits.strip_prefix("0b") {
        (u64::from_str_radix(x, 2)?, false)
    } else if digits.starts_with('0') && digits.len() > 1 {
        (u64::from_str_radix(digits, 8)?, false)
    } else {
        (digits.parse()?, true)
    };
    let ull = suffix.contains("ll");
    let u = suffix.contains('u');
    if !ull {
        if !u && value <= i32::MAX as u64 {
            return Ok(Number::Signed(value as i64, 32));
        }
        if (u || !decimal) && value <= u32::MAX as u64 {
            return Ok(Number::Unsigned(value, 32));
        }
    }
    if !u && value <= i64::MAX as u64 {
        return Ok(Number::Signed(value as i64, 64));
    }
    ensure!(u || !decimal, "decimal integer out of range");
    Ok(Number::Unsigned(value, 64))
}

fn binding(op: &str) -> u8 {
    match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => 0,
    }
}
impl<'a> Parser<'a> {
    fn peek(&self) -> &'a str {
        self.tokens.get(self.cursor).copied().unwrap_or("")
    }
    fn pop(&mut self) -> &'a str {
        let x = self.peek();
        if !x.is_empty() {
            self.cursor += 1;
        }
        x
    }
    fn expect(&mut self, t: &str) -> Result<()> {
        ensure!(self.pop() == t, "expected '{t}'");
        Ok(())
    }
    fn cast(&mut self) -> Option<Cast> {
        let tail = &self.tokens[self.cursor..];
        let end = tail.iter().take(5).position(|t| *t == ")")?;
        if end == 0 {
            return None;
        }
        let ty = Cast::named(&tail[..end].join(" "))?;
        self.cursor += end + 1;
        Some(ty)
    }
    fn expr(&mut self, min: u8, depth: u8) -> Result<Expr<'a>> {
        ensure!(depth < 32, "expression nesting limit exceeded");
        let token = self.pop();
        let mut a = match token {
            "(" => {
                if let Some(ty) = self.cast() {
                    Expr::Cast(ty, Box::new(self.expr(11, depth + 1)?))
                } else {
                    let x = self.expr(0, depth + 1)?;
                    self.expect(")")?;
                    x
                }
            }
            "*" => Expr::Deref(Box::new(self.expr(11, depth + 1)?)),
            "+" | "-" | "!" | "~" => Expr::Unary(token, Box::new(self.expr(11, depth + 1)?)),
            _ if token.as_bytes().first().copied().is_some_and(id) => Expr::Name(token),
            _ if token
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_digit() || *b == b'.') =>
            {
                Expr::Literal(literal(token)?)
            }
            _ => bail!("expected value"),
        };
        loop {
            a = match self.peek() {
                "." | "->" => {
                    let op = self.pop();
                    let n = self.pop();
                    ensure!(
                        n.as_bytes().first().copied().is_some_and(id),
                        "expected member name"
                    );
                    if op == "->" {
                        a = Expr::Deref(Box::new(a));
                    }
                    Expr::Member(Box::new(a), n)
                }
                "[" => {
                    self.pop();
                    let i = self.expr(0, depth + 1)?;
                    self.expect("]")?;
                    Expr::Index(Box::new(a), Box::new(i))
                }
                "?" if min == 0 => {
                    self.pop();
                    let yes = self.expr(0, depth + 1)?;
                    self.expect(":")?;
                    let no = self.expr(0, depth + 1)?;
                    Expr::Conditional(Box::new(a), Box::new(yes), Box::new(no))
                }
                op if binding(op) > 0 && binding(op) >= min => {
                    self.pop();
                    let b = self.expr(binding(op) + 1, depth + 1)?;
                    Expr::Binary(op, Box::new(a), Box::new(b))
                }
                _ => break,
            };
        }
        Ok(a)
    }
}

pub(super) struct Parsed<'a>(Expr<'a>);
pub(super) fn parse(src: &str) -> Result<Parsed<'_>> {
    let mut p = Parser {
        tokens: lexer(src)?,
        cursor: 0,
    };
    let ast = p.expr(0, 0)?;
    ensure!(
        p.peek().is_empty(),
        "unsupported expression syntax (assignments and function calls are not allowed)"
    );
    Ok(Parsed(ast))
}

pub(super) enum Value<T> {
    Number(Number),
    Path(T),
}
impl<'a> Parsed<'a> {
    pub(super) fn evaluate<T>(
        &self,
        mut path: impl FnMut(&str, &[Selector<'_>], bool) -> Result<Value<T>>,
    ) -> Result<Value<T>> {
        eval(&self.0, true, &mut path)
    }
}

fn parts<'a, T>(
    expr: &Expr<'a>,
    v: &mut Vec<Selector<'a>>,
    p: &mut impl FnMut(&str, &[Selector<'_>], bool) -> Result<Value<T>>,
) -> Result<&'a str> {
    ensure!(v.len() < 8, "Watch path nesting limit exceeded");
    let r = match expr {
        Expr::Name(n) => n,
        Expr::Member(b, m) => {
            let r = parts(b, v, p)?;
            v.push(Selector::Member(m));
            r
        }
        Expr::Deref(b) => {
            let r = parts(b, v, p)?;
            v.push(Selector::Deref);
            r
        }
        Expr::Index(b, i) => {
            let r = parts(b, v, p)?;
            let i = number(eval(i, false, p)?)?;
            let (n, _, unsigned) = i.integer()?;
            ensure!(unsigned || n as i64 >= 0, "array index must be nonnegative");
            v.push(Selector::Index(n));
            r
        }
        _ => bail!("member, index, and pointer access require a named DWARF variable"),
    };
    Ok(r)
}

fn number<T>(v: Value<T>) -> Result<Number> {
    match v {
        Value::Number(x) => Ok(x),
        _ => bail!("expected scalar operand"),
    }
}
fn eval<T>(
    e: &Expr<'_>,
    display: bool,
    p: &mut impl FnMut(&str, &[Selector<'_>], bool) -> Result<Value<T>>,
) -> Result<Value<T>> {
    let result = match e {
        Expr::Literal(v) => *v,
        Expr::Name(_) | Expr::Member(..) | Expr::Deref(_) | Expr::Index(..) => {
            let mut v = Vec::new();
            let r = parts(e, &mut v, p)?;
            return p(r, &v, display);
        }
        Expr::Cast(ty, x) => ty.apply(number(eval(x, false, p)?)?)?,
        // GDB-style Watch conditional: return the selected branch's value/type
        // without resolving either identifiers or memory in the unused branch.
        Expr::Conditional(c, yes, no) => {
            return eval(
                if number(eval(c, false, p)?)?.truth() {
                    yes
                } else {
                    no
                },
                display,
                p,
            )
        }
        Expr::Unary(op, b) => {
            let a = number(eval(b, false, p)?)?.promote();
            match *op {
                "+" => a,
                "!" => Number::boolean(!a.truth()),
                "-" if matches!(a, Number::F32(_)) => Number::F32(-a.float32()),
                "-" if matches!(a, Number::F64(_)) => Number::F64(-a.float()),
                "-" | "~" => {
                    let (x, b, u) = a.integer()?;
                    Number::from_bits(if *op == "-" { x.wrapping_neg() } else { !x }, b, u)
                }
                _ => unreachable!(),
            }
        }
        Expr::Binary(op, a, b) => {
            let a = number(eval(a, false, p)?)?;
            match *op {
                "&&" if !a.truth() => Number::boolean(false),
                "||" if a.truth() => Number::boolean(true),
                "&&" | "||" => Number::boolean(number(eval(b, false, p)?)?.truth()),
                _ => binary(op, a, number(eval(b, false, p)?)?)?,
            }
        }
    };
    Ok(Value::Number(result))
}

fn binary(op: &str, a: Number, b: Number) -> Result<Number> {
    macro_rules! cmp {
        ($a: expr, $b: expr) => {
            match op {
                "==" => return Ok(Number::boolean($a == $b)),
                "!=" => return Ok(Number::boolean($a != $b)),
                "<" => return Ok(Number::boolean($a < $b)),
                ">" => return Ok(Number::boolean($a > $b)),
                "<=" => return Ok(Number::boolean($a <= $b)),
                ">=" => return Ok(Number::boolean($a >= $b)),
                _ => (),
            }
        };
    }
    macro_rules! floats {
        ($x: expr, $y: expr, $ty: ident) => {{
            let (x, y) = ($x, $y);
            cmp!(x, y);
            let result = match op {
                "+" => x + y,
                "-" => x - y,
                "*" => x * y,
                "/" => x / y,
                _ => bail!("operator '{op}' requires integers"),
            };
            return Ok(Number::$ty(result));
        }};
    }
    if matches!(a, Number::F64(_)) || matches!(b, Number::F64(_)) {
        floats!(a.float(), b.float(), F64);
    }
    if matches!(a, Number::F32(_)) || matches!(b, Number::F32(_)) {
        floats!(a.float32(), b.float32(), F32);
    }
    let (x, xb, xu) = a.integer()?;
    let (y, yb, yu) = b.integer()?;
    if matches!(op, "<<" | ">>") {
        ensure!(y < (xb as u64), "invalid shift count");
        let n = y as u32;
        let v = match op {
            "<<" => x << n,
            ">>" if xu => x >> n,
            _ => ((x as i64) >> n) as u64,
        };
        return Ok(Number::from_bits(v, xb, xu));
    }
    let bits = xb.max(yb);
    // A wider signed type represents every narrower unsigned value; otherwise use unsigned.
    let unsigned = (xu && xb >= yb) || (yu && yb >= xb);
    let (x, y) = if bits == 32 {
        (x & 0xffff_ffff, y & 0xffff_ffff)
    } else {
        (x, y)
    };
    let s = |v: u64| {
        if bits == 32 {
            v as i32 as i64
        } else {
            v as i64
        }
    };
    let (xs, ys) = (s(x), s(y));
    if unsigned {
        cmp!(x, y);
    } else {
        cmp!(xs, ys);
    }
    let res = match op {
        "+" => x.wrapping_add(y),
        "-" => x.wrapping_sub(y),
        "*" => x.wrapping_mul(y),
        "&" => x & y,
        "^" => x ^ y,
        "|" => x | y,
        "/" | "%" => {
            ensure!(y != 0, "integer division by zero");
            if unsigned {
                if op == "/" {
                    x / y
                } else {
                    x % y
                }
            } else {
                ensure!(
                    !(ys == -1 && (i64::MIN == xs || (bits == 32 && i32::MIN as i64 == xs))),
                    "signed division overflow"
                );
                (if op == "/" { xs / ys } else { xs % ys }) as u64
            }
        }
        _ => unreachable!(),
    };
    Ok(Number::from_bits(res, bits, unsigned))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_oracle() {
        for (src, expected) in [
            ("5 + 2 * 7", "19"),
            ("(5 + 2) * 7", "49"),
            ("1 << 3 + 1", "16"),
            ("-2 < 1u", "0"),
            ("(-2 + 1u)", "4294967295"),
            ("-2ll < 1u", "1"),
            ("~0u", "4294967295"),
            ("-16 >> 3", "-2"),
            ("0xffffffffu + 2", "1"),
            ("077 + 0b1 + 0x10", "80"),
            ("7 / -3", "-2"),
            ("7 % -3", "1"),
            ("2.5 * 4 + 1", "11"),
            ("1e-2 + .5", "0.51"),
            ("s.x + arr[i + 1]", "33"),
            ("0 && unresolved", "0"),
            ("1 || (1 / 0)", "1"),
            ("a && arr[i]", "1"),
            ("(*ptr).x + ptr->x", "20"),
            ("1 ? -1 : 1u", "-1"),
            ("0 ? *invalid : 0 ? 8 : 3", "3"),
            ("(unsigned char) 257", "1"),
            ("(int)(-2.9)", "-2"),
            ("(uint16_t)-1 + 1", "65536"),
            ("(_Bool)2", "true"),
        ] {
            let v = parse(src)
                .unwrap()
                .evaluate::<()>(|name, path, _| {
                    Ok(Value::Number(Number::Signed(
                        match (name, path) {
                            ("a", []) => 1,
                            ("i", []) => 1,
                            ("s", [Selector::Member("x")]) => 10,
                            ("arr", [Selector::Index(2)]) => 23,
                            ("arr", [Selector::Index(1)]) => 2,
                            ("ptr", [Selector::Deref, Selector::Member("x")]) => 10,
                            _ => bail!("unexpected path"),
                        },
                        32,
                    )))
                })
                .unwrap();
            assert_eq!(number(v).unwrap().display().0, expected, "{src}");
        }
        for bad in [
            "x = 1", "++x", "x--", "f()", "x + ", "(x", "x ? 1", "1 << -1", "1 / 0", "123uul",
            "**(1+2)", "a // 2",
        ] {
            assert!(
                parse(bad)
                    .and_then(|e| e.evaluate::<()>(|_, _, _| bail!("unexpected path")))
                    .is_err(),
                "{bad}"
            );
        }
    }
}
