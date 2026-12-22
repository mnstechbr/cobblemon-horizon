//! The bit of Molang Pokémon animations and pose conditions use: numbers, + - * /, comparisons, ! && || ?:,
//! parentheses, `q.anim_time`, other `q.*`/`v.*` names read from the caller (0 when unknown), and the `math.*`
//! functions (sin/cos in degrees, as Bedrock's), and string literals (`'minecraft:sand'`) as arguments and in
//! `==`/`!=`, as MoLang's StringValue: `q.has_aspect('shiny')` and `q.riding_style == 'AIR'` reach a [`Query`].
//! Statements as the molang library runs them: `;` lists (the value of `return`, else of the last statement),
//! `{ ... }` blocks, assignments to `v.`/`t.`/`c.` names (struct members are dotted names: `v.a.b = 1`),
//! `loop(n, body)` with `break`/`continue`, kept in a [`Scope`] the caller owns (an emitter's or a particle's).
//! Arrays only come from query functions, and none of the queries this runtime serves return one (the NPC scripts,
//! which do, have their own runtime: npc/molang.rs).

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    Time,
    Neg(Box<Expr>),
    Not(Box<Expr>),
    /// + - * / < > and `l` (<=), `g` (>=), `=` (==), `!` (!=), `&` (&&), `|` (||).
    Bin(u8, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Var(String),
    Call(String, Vec<Expr>),
    /// A quoted string (MoLang's StringValue).
    Str(String),
    /// `v.x = e`
    Assign(String, Box<Expr>),
    /// `a; b; c` and `{ ... }`
    Seq(Vec<Expr>),
    Return(Box<Expr>),
    Break,
    Continue,
}

/// The variables statements write (`v.*`, `t.*`, `c.*`), read before the [`Query`]; and the control flow under way.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub vars: std::collections::HashMap<String, Val>,
    /// 1 return, 2 break, 3 continue
    flow: u8,
    ret: Option<Val>,
}

impl Scope {
    pub fn get(&self, name: &str) -> Option<f64> {
        self.vars.get(name).map(Val::num)
    }
    pub fn set(&mut self, name: &str, v: f64) {
        self.vars.insert(name.to_string(), Val::N(v));
    }
}

/// A value: a number or a string (a string reads as 0 where a number is wanted, as MoValue.asDouble).
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    N(f64),
    S(String),
}

impl Val {
    pub fn num(&self) -> f64 {
        match self {
            Val::N(n) => *n,
            Val::S(_) => 0.0,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Val::S(s) => Some(s),
            Val::N(_) => None,
        }
    }
}

/// What an expression reads besides `q.anim_time` and `math.*`: names (`q.in_battle`, `v.x`) and query functions
/// with their arguments (`q.has_aspect('shiny')`); unknown ones are 0, as an unset MoLang query.
pub trait Query {
    fn var(&self, _name: &str) -> Val {
        Val::N(0.0)
    }
    fn call(&self, _name: &str, _args: &[Val]) -> Val {
        Val::N(0.0)
    }
}

struct Vars<'a>(&'a dyn Fn(&str) -> f64);

impl Query for Vars<'_> {
    fn var(&self, name: &str) -> Val {
        Val::N((self.0)(name))
    }
}

impl Expr {
    pub fn eval(&self, t: f64) -> f64 {
        self.eval_with(t, &|_| 0.0)
    }

    /// With `var` answering the `q.*`/`v.*` names other than `q.anim_time`.
    pub fn eval_with(&self, t: f64, var: &dyn Fn(&str) -> f64) -> f64 {
        self.value(t, &Vars(var)).num()
    }

    /// With `q` answering names and query functions.
    pub fn eval_q(&self, t: f64, q: &dyn Query) -> f64 {
        self.value(t, q).num()
    }

    pub fn value(&self, t: f64, q: &dyn Query) -> Val {
        self.run(t, q, &mut Scope::default())
    }

    /// Runs the statements with `s` holding the variables they read and write; the value of `return`, else of the
    /// last statement.
    pub fn run(&self, t: f64, q: &dyn Query, s: &mut Scope) -> Val {
        let v = self.ev(t, q, s);
        s.flow = 0;
        s.ret.take().unwrap_or(v)
    }

    /// `run` as a number, NaN and infinities as 0.
    pub fn num(&self, t: f64, q: &dyn Query, s: &mut Scope) -> f64 {
        let r = self.run(t, q, s).num();
        if r.is_finite() { r } else { 0.0 }
    }

    fn ev(&self, t: f64, q: &dyn Query, s: &mut Scope) -> Val {
        let b = |x: bool| Val::N(x as u8 as f64);
        macro_rules! n {
            ($e:expr) => {
                $e.ev(t, q, s).num()
            };
        }
        match self {
            Expr::Num(x) => Val::N(*x),
            Expr::Str(x) => Val::S(x.clone()),
            Expr::Time => Val::N(t),
            Expr::Var(name) => s.vars.get(name).cloned().unwrap_or_else(|| q.var(name)),
            Expr::Neg(e) => Val::N(-n!(e)),
            Expr::Not(e) => b(n!(e) == 0.0),
            Expr::If(c, x, y) => if n!(c) != 0.0 { x.ev(t, q, s) } else { y.ev(t, q, s) },
            Expr::Assign(name, e) => {
                let v = e.ev(t, q, s);
                s.vars.insert(name.clone(), v.clone());
                v
            }
            Expr::Seq(list) => {
                let mut last = Val::N(0.0);
                for e in list {
                    last = e.ev(t, q, s);
                    if s.flow != 0 {
                        break;
                    }
                }
                last
            }
            Expr::Return(e) => {
                let v = e.ev(t, q, s);
                s.ret = Some(v.clone());
                s.flow = 1;
                v
            }
            Expr::Break => { s.flow = 2; Val::N(0.0) }
            Expr::Continue => { s.flow = 3; Val::N(0.0) }
            Expr::Call(f, args) if f == "loop" && args.len() == 2 => {
                // the molang library caps loops at 1024 rounds
                for _ in 0..(n!(args[0]) as i64).clamp(0, 1024) {
                    args[1].ev(t, q, s);
                    match s.flow {
                        2 => { s.flow = 0; break }
                        3 => s.flow = 0,
                        1 => break,
                        _ => {}
                    }
                }
                Val::N(0.0)
            }
            Expr::Bin(op, l, r) => {
                match op {
                    b'&' => return b(n!(l) != 0.0 && n!(r) != 0.0),
                    b'|' => return b(n!(l) != 0.0 || n!(r) != 0.0),
                    _ => {}
                }
                let (lv, rv) = (l.ev(t, q, s), r.ev(t, q, s));
                // strings compare as text (StringValue.equals); a string against a number is unequal
                if matches!((&lv, &rv), (Val::S(_), _) | (_, Val::S(_))) && matches!(op, b'=' | b'!') {
                    return b((lv == rv) == (*op == b'='));
                }
                let (a, c) = (lv.num(), rv.num());
                Val::N(match op {
                    b'+' => a + c,
                    b'-' => a - c,
                    b'*' => a * c,
                    b'<' => (a < c) as u8 as f64,
                    b'>' => (a > c) as u8 as f64,
                    b'l' => (a <= c) as u8 as f64,
                    b'g' => (a >= c) as u8 as f64,
                    b'=' => (a == c) as u8 as f64,
                    b'!' => (a != c) as u8 as f64,
                    _ => if c == 0.0 { 0.0 } else { a / c },
                })
            }
            Expr::Call(f, args) => {
                let v: Vec<Val> = args.iter().map(|a| a.ev(t, q, s)).collect();
                let a = |i: usize| v.get(i).map_or(0.0, Val::num);
                Val::N(match f.as_str() {
                    "math.sin" => a(0).to_radians().sin(),
                    "math.cos" => a(0).to_radians().cos(),
                    "math.abs" => a(0).abs(),
                    "math.clamp" => a(0).max(a(1)).min(a(2)),
                    "math.min" => a(0).min(a(1)),
                    "math.max" => a(0).max(a(1)),
                    "math.mod" => if a(1) == 0.0 { 0.0 } else { a(0) % a(1) },
                    "math.round" => a(0).round(),
                    "math.floor" => a(0).floor(),
                    "math.ceil" => a(0).ceil(),
                    "math.pow" => a(0).powf(a(1)),
                    "math.sqrt" => a(0).sqrt(),
                    "math.exp" => a(0).exp(),
                    "math.lerp" => a(0) + (a(1) - a(0)) * a(2),
                    "math.random" => a(0) + (a(1) - a(0)) * random(),
                    "math.random_integer" => (a(0) + ((a(1) - a(0) + 1.0) * random()).floor()).min(a(1)),
                    _ => return q.call(f, &v),
                })
            }
        }
    }
}

/// 0..1 for `math.random*` (xorshift; Snowstorm effects only need it to look random).
pub fn random() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let mut x = SEED.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

// BedrockAnimationAdapter uses BedrockK 1.1.20 parseExpression(), which
// stops at the first non-continuation token. These pairs are the consumed
// expression and the unconsumed tail of each affected 1.8.4 animation.
// Only an exact match after strict parsing fails gets this behavior.
const ANIMATION_PREFIXES: &[(&str, &str)] = &[
    ("-2.4985+math.sin(q.anim_time*90*5-150)*2-1", ")+6*(math.sin(q.anim_time*90*5/2-90)*10"),
    ("0+math.sin(q.anim_time*90*3-10)*1-1", ")+6*(math.sin(q.anim_time*90*3/2-90)*10"),
    ("0+math.sin(q.anim_time*90*5-10)*1-1", ")+6*(math.sin(q.anim_time*90*6/2-90)*10"),
    ("0.3933+math.sin(q.anim_time*90*3-150)*1-1", ")+6*(math.sin(q.anim_time*90*3/2-90)*10"),
    ("math.sin(q.anim_time*90*2-150)*1-1", ")+6*(math.sin(q.anim_time*90*1-90)*5"),
    ("math.sin(q.anim_time*90*3-10)*1-1", ")+6*(math.sin(q.anim_time*90*3/2-90)*10"),
    ("math.sin(q.anim_time*90*3-150)*1-1", ")+6*(math.sin(q.anim_time*90*3/2-90)*10"),
    ("math.sin(q.anim_time*90*4-150)*1-1", ")+6*(math.sin(q.anim_time*90*2-90)*10"),
    ("math.sin(q.anim_time*90*4-210)*1-1", ")+6*(math.sin(q.anim_time*90*2-180)*-10"),
    ("-math.clamp(math.sin(-q.anim_time*90*8+120)*20,-20,5)-math.clamp(math.sin(q.anim_time*90*8-120)*40,-50,5)", "0"),
    ("-math.clamp(q.r.pitch_change(0),0,1)*5", "math.clamp(q.r.pitch_change(0),-1,0)*20-math.clamp(q.r.input_forward(5),-1,0)*30"),
    ("30-12.5*q.r.pitch_change(0)", "30*(-1*q.r.yaw_change(0))"),
    ("q.r.yaw_change(2)", "4+q.r.roll_change(2)*-3"),
    ("-(q.r.pitch_change(0))*-10+math.abs(q.r.yaw_change(0)*5)", ")"),
    ("-(q.r.pitch_change(0)*5)", ")"),
    ("0.532", ".5+q.r.velocity_y(0)*-0.75"),
    ("0.532", ".5-q.r.velocity_y(0)*-0.75"),
    ("2.5+math.cos(q.anim_time*90*3/2)", "1"),
    ("-112.5-math.cos(q.anim_time*90*1-120)", "5"),
    ("2.52", ".5+math.sin(q.anim_time*90*4+0)*2"),
    ("Math.cos(query.anim_time*90*4)*-0.0", ".5"),
    ("0+math.sin(q.anim_time*90*3-130)*4", ",46"),
    ("-2+math.sin(q.anim_time*90*3-130)*4", ",46"),
    ("-4+math.sin(q.anim_time*90*3-130)*4", ",46"),
    ("-5+math.sin(q.anim_time*90*3-130)*4", ",46"),
];

// JsonPose calls parse() instead of parseExpression(). BedrockK stops even
// before "is_ridden" in Orthworm's standing pose due to the stray quote.
const POSE_PREFIXES: &[(&str, &str)] = &[
    ("!q.in_air && !q.is_sprinting && q.riding_style != 'AIR'", ": 1.0 ? 0.0"),
    ("!q.in_air && q.riding_style != 'AIR'", ": 1.0 ? 0.0"),
    ("!q.in_air", "' && q.is_ridden)"),
    ("!q.in_air && q.is_ridden && !q.is_sprinting", "')"),
];

pub fn parse(s: &str) -> Result<Expr, String> {
    parse_strict(s).or_else(|err| {
        for &(prefix, rest) in ANIMATION_PREFIXES.iter().chain(POSE_PREFIXES) {
            if s.strip_prefix(prefix) == Some(rest) {
                return parse_strict(prefix);
            }
        }
        Err(err)
    })
}

fn parse_strict(s: &str) -> Result<Expr, String> {
    let mut p = P { b: s.as_bytes(), i: 0 };
    let mut list = p.stmts(None)?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("molang: unexpected `{}` in `{s}`", &s[p.i..]));
    }
    Ok(if list.len() == 1 && !matches!(list[0], Expr::Return(_)) { list.pop().unwrap() } else { Expr::Seq(list) })
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.b.get(self.i).copied()
    }
    /// Eats `op` if the input continues with it.
    fn eat(&mut self, op: &str) -> bool {
        self.ws();
        let hit = self.b[self.i..].starts_with(op.as_bytes());
        if hit {
            self.i += op.len();
        }
        hit
    }
    /// `name` as a whole word.
    fn word(&mut self, name: &str) -> bool {
        self.ws();
        let end = self.i + name.len();
        let hit = self.b[self.i..].starts_with(name.as_bytes())
            && !self.b.get(end).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.');
        if hit {
            self.i = end;
        }
        hit
    }
    /// Statements separated by `;` up to `end` (`}`) or the end of input.
    fn stmts(&mut self, end: Option<u8>) -> Result<Vec<Expr>, String> {
        let mut out = vec![];
        loop {
            while self.peek() == Some(b';') {
                self.i += 1;
            }
            if self.peek().is_none() || self.peek() == end {
                return Ok(out);
            }
            out.push(self.stmt()?);
            match self.peek() {
                Some(b';') => {}
                c if c.is_none() || c == end => return Ok(out),
                // a block ends its statement: `{ ... } v.x = 1`
                _ if self.b[..self.i].trim_ascii_end().ends_with(b"}") => {}
                _ => return Err(format!("molang: expected `;` at `{}`", String::from_utf8_lossy(&self.b[self.i..]))),
            }
        }
    }
    fn stmt(&mut self) -> Result<Expr, String> {
        if self.word("return") {
            return Ok(Expr::Return(Box::new(self.ternary()?)));
        }
        let e = self.ternary()?;
        if self.peek() == Some(b'=') {
            self.i += 1;
            let Expr::Var(name) = e else { return Err("molang: assignment to a non-variable".into()) };
            return Ok(Expr::Assign(name, Box::new(self.ternary()?)));
        }
        Ok(e)
    }
    fn ternary(&mut self) -> Result<Expr, String> {
        let c = self.or()?;
        if !self.eat("?") {
            return Ok(c);
        }
        let x = self.ternary()?;
        // MoLang's binary conditional: `a ? b` is b when a holds, else 0
        if !self.eat(":") { return Ok(Expr::If(Box::new(c), Box::new(x), Box::new(Expr::Num(0.0)))); }
        Ok(Expr::If(Box::new(c), Box::new(x), Box::new(self.ternary()?)))
    }
    fn or(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.eat("||") {
            l = Expr::Bin(b'|', Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.cmp()?;
        while self.eat("&&") {
            l = Expr::Bin(b'&', Box::new(l), Box::new(self.cmp()?));
        }
        Ok(l)
    }
    fn cmp(&mut self) -> Result<Expr, String> {
        let mut l = self.sum()?;
        // comparisons chain left to right: `3 != 3 == 0` is `(3 != 3) == 0`
        'chain: loop {
            for (s, op) in [("<=", b'l'), (">=", b'g'), ("==", b'='), ("!=", b'!'), ("<", b'<'), (">", b'>')] {
                if self.eat(s) {
                    l = Expr::Bin(op, Box::new(l), Box::new(self.sum()?));
                    continue 'chain;
                }
            }
            return Ok(l);
        }
    }
    fn sum(&mut self) -> Result<Expr, String> {
        let mut l = self.prod()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            l = Expr::Bin(op, Box::new(l), Box::new(self.prod()?));
        }
        Ok(l)
    }
    fn prod(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.i += 1;
            l = Expr::Bin(op, Box::new(l), Box::new(self.unary()?));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(b'-') => { self.i += 1; Ok(Expr::Neg(Box::new(self.unary()?))) }
            Some(b'+') => { self.i += 1; self.unary() }
            Some(b'!') => { self.i += 1; Ok(Expr::Not(Box::new(self.unary()?))) }
            _ => self.atom(),
        }
    }
    fn atom(&mut self) -> Result<Expr, String> {
        let c = self.peek().ok_or("molang: unexpected end")?;
        // also as a branch: `t.i > 5 ? break`
        if self.word("break") {
            return Ok(Expr::Break);
        }
        if self.word("continue") {
            return Ok(Expr::Continue);
        }
        if c == b'{' {
            self.i += 1;
            let list = self.stmts(Some(b'}'))?;
            if self.peek() != Some(b'}') { return Err("molang: missing }".into()); }
            self.i += 1;
            return Ok(Expr::Seq(list));
        }
        if c == b'(' {
            self.i += 1;
            let e = self.ternary()?;
            if self.peek() != Some(b')') { return Err("molang: missing )".into()); }
            self.i += 1;
            return Ok(e);
        }
        if c == b'\'' || c == b'"' {
            let end = self.b[self.i + 1..].iter().position(|&x| x == c).ok_or("molang: unclosed string")? + self.i + 1;
            let v = String::from_utf8_lossy(&self.b[self.i + 1..end]).into_owned();
            self.i = end + 1;
            return Ok(Expr::Str(v));
        }
        let start = self.i;
        if c.is_ascii_digit() || c == b'.' {
            while self.i < self.b.len() && (self.b[self.i].is_ascii_digit() || self.b[self.i] == b'.') { self.i += 1; }
            let s = std::str::from_utf8(&self.b[start..self.i]).unwrap();
            return s.parse().map(Expr::Num).map_err(|_| format!("molang: bad number {s}"));
        }
        while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || b"._".contains(&self.b[self.i])) { self.i += 1; }
        if start == self.i { return Err(format!("molang: unexpected `{}`", c as char)); }
        let name = std::str::from_utf8(&self.b[start..self.i]).unwrap().to_ascii_lowercase();
        let name = match name.split_once('.') {
            Some(("query", r)) => format!("q.{r}"),
            Some(("variable", r)) => format!("v.{r}"),
            Some(("temp", r)) => format!("t.{r}"),
            Some(("context", r)) => format!("c.{r}"),
            _ => name,
        };
        if self.peek() == Some(b'(') {
            self.i += 1;
            let mut args = Vec::new();
            if self.peek() != Some(b')') {
                loop {
                    args.push(self.ternary()?);
                    match self.peek() {
                        Some(b',') => self.i += 1,
                        Some(b')') => break,
                        _ => return Err("molang: bad call".into()),
                    }
                }
            }
            self.i += 1;
            return Ok(Expr::Call(name, args));
        }
        Ok(match name.as_str() {
            "q.anim_time" => Expr::Time,
            _ => Expr::Var(name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_animation_literals() {
        struct Riding;
        impl Query for Riding {
            fn call(&self, name: &str, _: &[Val]) -> Val {
                assert!(matches!(name, "q.r.pitch_change" | "q.r.yaw_change"));
                Val::N(0.25)
            }
        }
        // BedrockK MoLangRuntime at anim_time = 0.5 and riding deltas = 0.25.
        let expected = [
            -1.5666483474218633, -0.18084795571100798, -1.5735764363510458, -0.8655190451025208, -1.8660254037844386,
            -0.18084795571100798, -1.2588190451025207, -0.5, -1.5, 29.641016151377535,
            -1.25, 26.875, 0.25, 3.75, -1.25,
            0.532, 0.532, 2.8826834323650896, -112.75881904510253, 2.52,
            0.0, 0.34862297099063266, -1.6513770290093674, -3.6513770290093674, -4.6513770290093674,
        ];
        assert_eq!(ANIMATION_PREFIXES.len(), expected.len());
        for (&(prefix, tail), value) in ANIMATION_PREFIXES.iter().zip(expected) {
            let source = format!("{prefix}{tail}");
            assert!(parse_strict(&source).is_err(), "{source}");
            let result = parse(&source).unwrap().eval_q(0.5, &Riding);
            assert!((result - value).abs() < 1e-9, "{source}: {result} != {value}");
            assert!(parse(&format!("{source}??")).is_err());
        }
        assert_eq!(parse("math.clamp(math.max(4,46),0,30)").unwrap().eval(0.0), 30.0);
        assert!(parse("1*4,46").is_err());
        assert!(parse("math.sin(1))").is_err());
    }

    #[test]
    fn bundled_pose_conditions() {
        struct Pose(u8);
        impl Query for Pose {
            fn var(&self, name: &str) -> Val {
                let mask = match name {
                    "q.in_air" => 1,
                    "q.is_sprinting" => 2,
                    "q.is_ridden" => 4,
                    "q.riding_style" => return Val::S(if self.0 & 8 != 0 { "AIR" } else { "LAND" }.into()),
                    _ => panic!("unexpected query {name}"),
                };
                Val::N((self.0 & mask != 0) as u8 as f64)
            }
        }
        // BedrockK 1.1.20 with StringValue for q.riding_style, masks 0..16.
        let expected = ["1000100000000000", "1010101000000000", "1010101010101010", "0000100000001000"];
        assert_eq!(POSE_PREFIXES.len(), expected.len());
        for (&(prefix, tail), bits) in POSE_PREFIXES.iter().zip(expected) {
            let source = format!("{prefix}{tail}");
            assert!(parse_strict(&source).is_err());
            let expr = parse(&source).unwrap();
            for (i, bit) in bits.bytes().enumerate() {
                assert_eq!(expr.eval_q(0.0, &Pose(i as u8)), (bit - b'0') as f64, "{source} at {i}");
            }
            assert!(parse(&format!("{source}??")).is_err());
        }
    }

    #[test]
    fn evaluates() {
        let e = |s: &str, t: f64| parse(s).unwrap().eval(t);
        assert_eq!(e("1 + 2 * 3", 0.0), 7.0);
        assert_eq!(e("-(2 - 5) / 3", 0.0), 1.0);
        assert!((e("math.sin(q.anim_time * 90)", 1.0) - 1.0).abs() < 1e-9);
        assert_eq!(e("math.clamp(5, 0, 2)", 0.0), 2.0);
        assert_eq!(e("math.lerp(2, 4, 0.5)", 0.0), 3.0);
        assert!((0..100).all(|_| { let r = e("math.random(1, 3)", 0.0); (1.0..=3.0).contains(&r) }));
        assert!((0..100).all(|_| { let r = e("math.random_integer(1, 3)", 0.0); [1.0, 2.0, 3.0].contains(&r) }));
        assert_eq!(e("math.mod(7, 3) + math.pow(2, 3) + math.min(1, 4)", 0.0), 10.0);
        let w = |s: &str| parse(s).unwrap().eval_with(0.0, &|n| (n == "q.has_entity") as u8 as f64);
        assert_eq!(w("q.has_entity ? !q.in_air && !q.is_sprinting : 1.0"), 1.0);
        assert_eq!(w("!q.has_entity || q.in_air"), 0.0);
        assert_eq!(w("1 + 1 >= 2 && 3 != 3 == 0"), 1.0);
        assert!(parse("'unclosed").is_err());
        assert_eq!(w("q.has_entity ? 3"), 3.0);
        assert_eq!(w("q.in_air ? 3"), 0.0);
        assert!((e("-2.5+math.sin(q.anim_time*90*2-60)*-2", 0.5) - (-2.5 + (30f64).to_radians().sin() * -2.0)).abs() < 1e-9);
    }

    #[test]
    fn string_arguments() {
        struct Q;
        impl Query for Q {
            fn var(&self, n: &str) -> Val {
                match n {
                    "q.riding_style" => Val::S("AIR".into()),
                    "q.has_entity" => Val::N(1.0),
                    _ => Val::N(0.0),
                }
            }
            fn call(&self, n: &str, a: &[Val]) -> Val {
                match n {
                    "q.has_aspect" => Val::N((a.first().and_then(Val::str) == Some("shiny")) as u8 as f64),
                    "q.is_standing_on_blocks" => Val::N((a.len() == 3 && a[0] == Val::N(2.0) && a[2].str() == Some("minecraft:red_sand")) as u8 as f64),
                    _ => Val::N(0.0),
                }
            }
        }
        let e = |s: &str| parse(s).unwrap().eval_q(0.0, &Q);
        assert_eq!(e("q.has_aspect('shiny')"), 1.0);
        assert_eq!(e("query.has_aspect(\"shiny\") && !q.has_aspect('female')"), 1.0);
        assert_eq!(e("q.has_aspect('regrown-tail-1')"), 0.0);
        assert_eq!(e("q.is_standing_on_blocks(2, 'minecraft:sand', 'minecraft:red_sand')"), 1.0);
        assert_eq!(e("q.has_entity ? q.riding_style == 'AIR' : 0.0"), 1.0);
        assert_eq!(e("q.riding_style != 'LAND'"), 1.0);
        assert_eq!(e("q.riding_style == 0"), 0.0);
        assert_eq!(e("'abc'"), 0.0);
        assert_eq!(e("math.max(2, q.unknown('x'))"), 2.0);
    }

    #[test]
    fn statements() {
        struct Q(std::cell::Cell<u32>);
        impl Query for Q {
            fn var(&self, n: &str) -> Val {
                Val::N((n == "q.has_entity") as u8 as f64)
            }
            fn call(&self, n: &str, _: &[Val]) -> Val {
                if n == "q.sound" { self.0.set(self.0.get() + 1) }
                Val::N(0.0)
            }
        }
        let q = Q(Default::default());
        let run = |src: &str, s: &mut Scope| parse(src).unwrap().run(0.0, &q, s).num();
        let mut s = Scope::default();
        // fishing_bobber's emitter creation_expression, then a read of what it set
        run("v.target_deltaz=5;v.target_deltay=0;v.target_deltax=0;", &mut s);
        assert_eq!((s.get("v.target_deltaz"), s.get("v.target_deltax")), (Some(5.0), Some(0.0)));
        assert_eq!(run("variable.target_deltaz * 2", &mut s), 10.0);
        // an animation's sound instruction: a block run when the condition holds
        run("q.has_entity ? { q.sound('animation.chitin.wing_flap.medium'); };", &mut s);
        run("q.has_entity?{q.sound('x');};", &mut s);
        assert_eq!(q.0.get(), 2);
        // return, structs as dotted names, temp, loop with break and continue
        assert_eq!(run("t.a = 2; return t.a * 3; t.a = 9;", &mut s), 6.0);
        assert_eq!(s.get("t.a"), Some(2.0));
        assert_eq!(run("v.pos.x = 1; temp.y = v.pos.x + 1; t.y", &mut s), 2.0);
        assert_eq!(run("t.i = 0; t.n = 0; loop(10, { t.i = t.i + 1; t.i == 3 ? continue; t.i > 5 ? break; t.n = t.n + 1; }); t.n", &mut s), 4.0);
        assert_eq!(run("loop(3, { return 7; }); 1", &mut s), 7.0);
        // spawn rule expressions (pikachu_bright)
        assert_eq!(run("v.weight = 2; v.weight * 20", &mut s), 40.0);
        assert!(parse("1 = 2").is_err() && parse("v.a = 1 v.b = 2").is_err());
    }
}
