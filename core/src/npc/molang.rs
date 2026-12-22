//! The Molang that NPC data and dialogues run (Mocha's MoLangRuntime as Cobblemon uses it): numbers, strings,
//! shared structs (VariableStruct), arrays and host objects (the player, the NPC, the dialogue...), with `v.`/`t.`/
//! `c.`/`q.`/`math.` roots, assignments, `a ? b : c`, `a ? b`, `??`, `{ }` blocks, `for_each`, `loop` and `return`.
//! crate::molang stays the numbers-only Molang of the Pokémon posers; this one is for scripts with side effects.
//! Queries on host objects go to a [`Host`]; `q.is_blank`, `q.replace`, `q.run_molang`, `q.set_query` and `math.*`
//! are answered here (GeneralMoLangFunctions).
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

pub type Struct = Arc<Mutex<BTreeMap<String, Val>>>;

pub fn new_struct() -> Struct {
    Arc::new(Mutex::new(BTreeMap::new()))
}

/// A dialogue face (DialogueFaceProvider) as a Molang value: `q.player.face()`, `q.npc.face(false)`.
#[derive(Clone, Debug, PartialEq)]
pub enum Face {
    Player { uuid: u128, left: bool },
    Reference { entity: u32, left: bool },
}

/// What a host value stands for. The host answers queries on it.
#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Player(u128),
    Npc(u32),
    /// The active dialogue of this player (ActiveDialogue.toMoLangStruct, `q.dialogue`).
    Dialogue(u128),
    /// A page (by index) of a player's active dialogue (DialoguePage.toMoLangStruct).
    DialoguePage(u128, usize),
    /// ItemStack.asMoLangValue.
    Item(ItemRef),
    /// The item's registry holder (Holder.asMoLangValue): stringifies to its id.
    ItemHolder(String),
    Face(Face),
    World(u128),
    /// The NPCPartyStore a ScriptPartyProvider script fills (of this NPC entity).
    Party(u32),
    /// A Pokémon entity (PokemonEntity.struct).
    Pokemon(u32),
    /// A Pokémon (by uuid) in the party a ScriptPartyProvider script is building.
    PartyMon(String),
    /// A player's PlayerPartyStore, PCStore and PokedexManager.
    PlayerParty(u128),
    Pc(u128),
    Pokedex(u128),
    /// Pokemon.struct of a Pokémon (by uuid) in a player's party or PC.
    Stored(u128, String),
    /// SpeciesDexRecord.struct (player, species id) and FormDexRecord.struct (player, species id, form).
    DexSpecies(u128, String),
    DexForm(u128, String, String),
    /// PokemonBattle.struct, BattleActor.struct (battle, actor index), BattlePokemon.struct (battle, uuid) and the
    /// Pokemon.struct of its battle copy (BattlePokemon.effectedPokemon).
    Battle(u32),
    BattleActor(u32, usize),
    BattleMon(u32, String),
    BattleCopy(u32, String),
}

/// Which item stack a script holds: a player's inventory slot (read and written live), what a Pokémon holds or wears
/// (the Pokémon value, cosmetic), or a stack of its own (taken off a Pokémon, say).
#[derive(Clone, Debug, PartialEq)]
pub enum ItemRef {
    Slot(u128, u32),
    Held(Box<Obj>, bool),
    Owned(Shared),
}

/// A stack only scripts hold; None once shrunk to nothing (ItemStack.EMPTY).
#[derive(Clone)]
pub struct Shared(pub Arc<Mutex<Option<mod_api::ItemStack>>>);

impl Shared {
    pub fn new(s: Option<mod_api::ItemStack>) -> Shared {
        Shared(Arc::new(Mutex::new(s)))
    }
}

impl PartialEq for Shared {
    fn eq(&self, o: &Shared) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

#[derive(Clone, Debug)]
pub enum Val {
    Num(f64),
    Str(String),
    Struct(Struct),
    Arr(Vec<Val>),
    Obj(Obj),
}

pub const ZERO: Val = Val::Num(0.0);

impl Val {
    pub fn bool(b: bool) -> Val {
        Val::Num(if b { 1.0 } else { 0.0 })
    }
    pub fn num(&self) -> f64 {
        match self {
            Val::Num(n) => *n,
            Val::Str(s) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Val::Num(n) => *n != 0.0,
            Val::Str(s) => !s.is_empty() && s != "false" && s != "0",
            _ => true,
        }
    }
    /// MoValue.asString: whole numbers without a fraction.
    pub fn string(&self) -> String {
        match self {
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Val::Num(n) => n.to_string(),
            Val::Str(s) => s.clone(),
            Val::Arr(a) => a.iter().map(Val::string).collect::<Vec<_>>().join(","),
            Val::Obj(Obj::ItemHolder(id)) => id.clone(),
            Val::Struct(_) | Val::Obj(_) => String::new(),
        }
    }
    fn eq(&self, o: &Val) -> bool {
        match (self, o) {
            (Val::Num(a), Val::Num(b)) => a == b,
            (Val::Str(a), Val::Str(b)) => a == b,
            (Val::Obj(a), Val::Obj(b)) => a == b,
            (Val::Struct(a), Val::Struct(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    pub fn obj(&self) -> Option<&Obj> {
        if let Val::Obj(o) = self { Some(o) } else { None }
    }
    /// A struct's field (0 when missing), else 0.
    pub fn field(&self, name: &str) -> Val {
        match self {
            Val::Struct(s) => s.lock().unwrap().get(name).cloned().unwrap_or(ZERO),
            _ => ZERO,
        }
    }
}

/// One evaluation's variables: `v.` lives as long as the runtime, `t.` for the run, `c.` is the context.
pub struct Env {
    pub v: Struct,
    pub t: Struct,
    pub c: Struct,
    /// `q.<name>` values added to the query struct (`player`, `npc`, `dialogue`, set_query's).
    pub queries: HashMap<String, Val>,
}

impl Env {
    pub fn new() -> Env {
        Env { v: new_struct(), t: new_struct(), c: new_struct(), queries: HashMap::new() }
    }
    pub fn set_v(&self, k: &str, v: Val) {
        self.v.lock().unwrap().insert(k.into(), v);
    }
    pub fn set_c(&self, k: &str, v: Val) {
        self.c.lock().unwrap().insert(k.into(), v);
    }
}

pub trait Host {
    /// `target` None: a root `q.<name>(args)` nobody set; else a member of a host object. 0 when unknown.
    fn call(&mut self, env: &mut Env, target: Option<&Obj>, name: &str, args: &[Val]) -> Val;
}

// ---- parser ----

#[derive(Debug, Clone)]
enum Access {
    Field(String),
    Call(String, Vec<Node>),
    Index(Node),
}

#[derive(Debug, Clone)]
enum Node {
    Num(f64),
    Str(String),
    /// root (`q`, `v`, `t`, `c`, `math`, or a bare function) and what follows it.
    Path(String, Vec<Access>),
    Not(Box<Node>),
    Neg(Box<Node>),
    Bin(&'static str, Box<Node>, Box<Node>),
    If(Box<Node>, Box<Node>, Option<Box<Node>>),
    Assign(String, Vec<Access>, Box<Node>),
    Block(Vec<Node>),
    Return(Box<Node>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Id(String),
    Op(&'static str),
}

const OPS: [&str; 27] = [
    "&&", "||", "==", "!=", "<=", ">=", "??", "->", "!", "<", ">", "+", "-", "*", "/", "?", ":", "(", ")", "[", "]", "{", "}", ",", ";", "=", ".",
];

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = s.chars().collect();
    let (mut i, mut out) = (0, vec![]);
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '\'' || ch == '"' {
            let mut v = String::new();
            i += 1;
            while i < c.len() && c[i] != ch {
                if c[i] == '\\' && i + 1 < c.len() {
                    i += 1;
                }
                v.push(c[i]);
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(v));
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()) && !matches!(out.last(), Some(Tok::Id(_) | Tok::Op(")" | "]")))) {
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < c.len() && c[i] == 'f' {
                i += 1; // 1.0f
            }
            let n: String = c[st..i].iter().filter(|x| **x != 'f').collect();
            out.push(Tok::Num(n.parse().map_err(|_| format!("bad number {n}"))?));
        } else if ch.is_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect::<String>().to_lowercase()));
        } else if let Some(op) = OPS.iter().find(|op| c[i..].iter().take(op.len()).copied().eq(op.chars())) {
            i += op.len();
            out.push(Tok::Op(op));
        } else {
            return Err(format!("unexpected '{ch}'"));
        }
    }
    Ok(out)
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    fn eat(&mut self, op: &str) -> bool {
        let y = self.is(op);
        if y {
            self.i += 1;
        }
        y
    }
    fn want(&mut self, op: &str) -> Result<(), String> {
        if self.eat(op) { Ok(()) } else { Err(format!("expected '{op}' at token {} ({:?})", self.i, self.peek())) }
    }

    /// statements separated by `;`, up to `end` (or the end of input).
    fn stmts(&mut self, end: Option<&str>) -> Result<Vec<Node>, String> {
        let mut out = vec![];
        loop {
            while self.eat(";") {}
            if self.peek().is_none() || end.is_some_and(|e| self.is(e)) {
                return Ok(out);
            }
            out.push(self.stmt()?);
            if !self.is(";") && !(self.peek().is_none() || end.is_some_and(|e| self.is(e))) && self.t.get(self.i - 1) != Some(&Tok::Op("}")) {
                return Err(format!("expected ';' at token {} ({:?})", self.i, self.peek()));
            }
        }
    }

    fn stmt(&mut self) -> Result<Node, String> {
        if matches!(self.peek(), Some(Tok::Id(id)) if id == "return") {
            self.i += 1;
            return Ok(Node::Return(Box::new(self.expr()?)));
        }
        let e = self.expr()?;
        if self.eat("=") {
            let Node::Path(root, acc) = e else { return Err("assignment to a non-variable".into()) };
            return Ok(Node::Assign(root, acc, Box::new(self.expr()?)));
        }
        Ok(e)
    }

    fn expr(&mut self) -> Result<Node, String> {
        let c = self.coalesce()?;
        if self.eat("?") {
            let a = self.expr()?;
            let b = if self.eat(":") { Some(Box::new(self.expr()?)) } else { None };
            return Ok(Node::If(Box::new(c), Box::new(a), b));
        }
        Ok(c)
    }

    fn coalesce(&mut self) -> Result<Node, String> {
        let mut l = self.bin(0)?;
        while self.eat("??") {
            l = Node::Bin("??", Box::new(l), Box::new(self.bin(0)?));
        }
        Ok(l)
    }

    fn bin(&mut self, level: usize) -> Result<Node, String> {
        const LEVELS: [&[&str]; 5] = [&["||"], &["&&"], &["==", "!="], &["<", ">", "<=", ">="], &["+", "-"]];
        if level == LEVELS.len() {
            return self.mul();
        }
        let mut l = self.bin(level + 1)?;
        while let Some(op) = LEVELS[level].iter().find(|o| self.is(o)) {
            self.i += 1;
            l = Node::Bin(op, Box::new(l), Box::new(self.bin(level + 1)?));
        }
        Ok(l)
    }

    fn mul(&mut self) -> Result<Node, String> {
        let mut l = self.unary()?;
        while let Some(op) = ["*", "/"].iter().find(|o| self.is(o)) {
            self.i += 1;
            l = Node::Bin(op, Box::new(l), Box::new(self.unary()?));
        }
        Ok(l)
    }

    fn unary(&mut self) -> Result<Node, String> {
        if self.eat("!") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        if self.eat("-") {
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        self.primary()
    }

    fn args(&mut self) -> Result<Vec<Node>, String> {
        let mut a = vec![];
        while !self.eat(")") {
            a.push(self.expr()?);
            if !self.eat(",") {
                self.want(")")?;
                break;
            }
        }
        Ok(a)
    }

    fn primary(&mut self) -> Result<Node, String> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Num(n)) => {
                self.i += 1;
                Ok(Node::Num(n))
            }
            Some(Tok::Str(s)) => {
                self.i += 1;
                Ok(Node::Str(s))
            }
            Some(Tok::Op("(")) => {
                self.i += 1;
                let e = self.expr()?;
                self.want(")")?;
                Ok(e)
            }
            Some(Tok::Op("{")) => {
                self.i += 1;
                let b = self.stmts(Some("}"))?;
                self.want("}")?;
                Ok(Node::Block(b))
            }
            Some(Tok::Id(id)) => {
                self.i += 1;
                match id.as_str() {
                    "true" => return Ok(Node::Num(1.0)),
                    "false" => return Ok(Node::Num(0.0)),
                    _ => {}
                }
                let root = match id.as_str() {
                    "query" => "q".to_string(),
                    "variable" => "v".into(),
                    "temp" => "t".into(),
                    "context" => "c".into(),
                    r => r.to_string(),
                };
                let mut acc: Vec<Access> = vec![];
                loop {
                    if self.eat(".") {
                        let Some(Tok::Id(f)) = self.t.get(self.i).cloned() else { return Err(format!("expected a name after '.' at token {}", self.i)) };
                        self.i += 1;
                        acc.push(Access::Field(f));
                    } else if self.eat("(") {
                        let args = self.args()?;
                        match acc.pop() {
                            Some(Access::Field(f)) => acc.push(Access::Call(f, args)),
                            None => acc.push(Access::Call(String::new(), args)), // a bare function: for_each(...)
                            Some(other) => return Err(format!("call on {other:?}")),
                        }
                    } else if self.eat("[") {
                        let i = self.expr()?;
                        self.want("]")?;
                        acc.push(Access::Index(i));
                    } else {
                        break;
                    }
                }
                Ok(Node::Path(root, acc))
            }
            t => Err(format!("unexpected {t:?}")),
        }
    }

}

fn parse(src: &str) -> Result<Arc<Vec<Node>>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<Node>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(p) = cache.lock().unwrap().get(src) {
        return Ok(p.clone());
    }
    let mut p = P { t: lex(&strip_comments(src))?, i: 0 };
    let nodes = Arc::new(p.stmts(None)?);
    cache.lock().unwrap().insert(src.into(), nodes.clone());
    Ok(nodes)
}

/// `//` line comments (outside strings).
fn strip_comments(s: &str) -> String {
    s.lines().map(|l| {
        let mut q = None;
        let b: Vec<char> = l.chars().collect();
        for i in 0..b.len() {
            match (q, b[i]) {
                (None, '\'' | '"') => q = Some(b[i]),
                (Some(c), x) if x == c && (i == 0 || b[i - 1] != '\\') => q = None,
                (None, '/') if b.get(i + 1) == Some(&'/') => return b[..i].iter().collect(),
                _ => {}
            }
        }
        l.to_string()
    }).collect::<Vec<_>>().join("\n")
}

// ---- evaluation ----

enum Flow {
    Value(Val),
    Return(Val),
}

/// Runs `src` (statements separated by `;`): the value of `return`, else of the last statement. A script that
/// does not parse logs once and gives 0.
pub fn eval(src: &str, env: &mut Env, host: &mut dyn Host) -> Val {
    match parse(src) {
        Ok(nodes) => match block(&nodes, env, host) {
            Flow::Value(v) | Flow::Return(v) => v,
        },
        Err(e) => {
            eprintln!("[cobblemon] molang `{}`: {e}", src.replace('\n', " "));
            ZERO
        }
    }
}

fn block(nodes: &[Node], env: &mut Env, host: &mut dyn Host) -> Flow {
    let mut last = ZERO;
    for n in nodes {
        match node(n, env, host) {
            Flow::Return(v) => return Flow::Return(v),
            Flow::Value(v) => last = v,
        }
    }
    Flow::Value(last)
}

fn val(n: &Node, env: &mut Env, host: &mut dyn Host) -> Val {
    match node(n, env, host) {
        Flow::Value(v) | Flow::Return(v) => v,
    }
}

fn node(n: &Node, env: &mut Env, host: &mut dyn Host) -> Flow {
    let v = match n {
        Node::Num(x) => Val::Num(*x),
        Node::Str(s) => Val::Str(s.clone()),
        Node::Not(a) => Val::bool(!val(a, env, host).truthy()),
        Node::Neg(a) => Val::Num(-val(a, env, host).num()),
        Node::Bin(op, a, b) => {
            let a = val(a, env, host);
            match *op {
                "&&" => Val::bool(a.truthy() && val(b, env, host).truthy()),
                "||" => Val::bool(a.truthy() || val(b, env, host).truthy()),
                "??" => if matches!(a, Val::Num(x) if x == 0.0) { val(b, env, host) } else { a },
                op => {
                    let b = val(b, env, host);
                    match op {
                        "==" => Val::bool(a.eq(&b)),
                        "!=" => Val::bool(!a.eq(&b)),
                        "<" => Val::bool(a.num() < b.num()),
                        ">" => Val::bool(a.num() > b.num()),
                        "<=" => Val::bool(a.num() <= b.num()),
                        ">=" => Val::bool(a.num() >= b.num()),
                        "+" if matches!(a, Val::Str(_)) || matches!(b, Val::Str(_)) => Val::Str(a.string() + &b.string()),
                        "+" => Val::Num(a.num() + b.num()),
                        "-" => Val::Num(a.num() - b.num()),
                        "*" => Val::Num(a.num() * b.num()),
                        _ => Val::Num(if b.num() == 0.0 { 0.0 } else { a.num() / b.num() }),
                    }
                }
            }
        }
        Node::If(c, a, b) => {
            return if val(c, env, host).truthy() {
                node(a, env, host)
            } else if let Some(b) = b {
                node(b, env, host)
            } else {
                Flow::Value(ZERO)
            };
        }
        Node::Block(ns) => return block(ns, env, host),
        Node::Return(e) => return Flow::Return(val(e, env, host)),
        Node::Assign(root, acc, e) => {
            let v = val(e, env, host);
            assign(root, acc, v.clone(), env, host);
            v
        }
        Node::Path(root, acc) => path(root, acc, env, host),
    };
    Flow::Value(v)
}

fn root_struct(root: &str, env: &Env) -> Option<Struct> {
    match root {
        "v" => Some(env.v.clone()),
        "t" => Some(env.t.clone()),
        "c" => Some(env.c.clone()),
        _ => None,
    }
}

fn assign(root: &str, acc: &[Access], value: Val, env: &mut Env, host: &mut dyn Host) {
    let Some((Access::Field(last), init)) = acc.split_last() else { return };
    let mut cur = match root_struct(root, env) {
        Some(s) => Val::Struct(s),
        None => path(root, &[], env, host),
    };
    for a in init {
        let Access::Field(f) = a else {
            cur = member(cur, a, env, host);
            continue;
        };
        let next = match &cur {
            Val::Struct(s) => {
                let mut m = s.lock().unwrap();
                match m.get(f) {
                    Some(v @ (Val::Struct(_) | Val::Obj(_))) => v.clone(),
                    _ => {
                        let n = Val::Struct(new_struct());
                        m.insert(f.clone(), n.clone());
                        n
                    }
                }
            }
            _ => member(cur.clone(), a, env, host),
        };
        cur = next;
    }
    if let Val::Struct(s) = cur {
        s.lock().unwrap().insert(last.clone(), value);
    }
}

fn path(root: &str, acc: &[Access], env: &mut Env, host: &mut dyn Host) -> Val {
    let (mut cur, rest) = match root {
        "v" | "t" | "c" => (Val::Struct(root_struct(root, env).unwrap()), acc),
        "q" | "math" if acc.is_empty() => return ZERO,
        "q" => {
            let (name, args) = match &acc[0] {
                Access::Field(f) => (f.as_str(), vec![]),
                Access::Call(f, a) => (f.as_str(), a.iter().map(|a| val(a, env, host)).collect()),
                Access::Index(_) => return ZERO,
            };
            let v = match env.queries.get(name) {
                Some(v) => v.clone(),
                None => general(name, &args, env, host).unwrap_or_else(|| host.call(env, None, name, &args)),
            };
            (v, &acc[1..])
        }
        "math" => {
            let Access::Call(f, a) = &acc[0] else { return if matches!(&acc[0], Access::Field(f) if f == "pi") { Val::Num(std::f64::consts::PI) } else { ZERO } };
            let args: Vec<f64> = a.iter().map(|a| val(a, env, host).num()).collect();
            (Val::Num(math(f, &args)), &acc[1..])
        }
        // bare functions: for_each(t.x, list, expr), loop(n, expr)
        f => {
            let Some(Access::Call(_, a)) = acc.first() else { return ZERO };
            match (f, a.as_slice()) {
                ("for_each", [Node::Path(r, var), list, body]) => {
                    let items = match val(list, env, host) {
                        Val::Arr(v) => v,
                        Val::Struct(s) => s.lock().unwrap().values().cloned().collect(),
                        _ => vec![],
                    };
                    for it in items {
                        assign(r, var, it, env, host);
                        if let Flow::Return(v) = node(body, env, host) {
                            return v;
                        }
                    }
                }
                ("loop", [n, body]) => {
                    for _ in 0..(val(n, env, host).num() as i64).clamp(0, 1024) {
                        if let Flow::Return(v) = node(body, env, host) {
                            return v;
                        }
                    }
                }
                _ => {}
            }
            return ZERO;
        }
    };
    for a in rest {
        cur = member(cur, a, env, host);
    }
    cur
}

fn member(cur: Val, a: &Access, env: &mut Env, host: &mut dyn Host) -> Val {
    match (cur, a) {
        (Val::Struct(s), Access::Field(f)) => s.lock().unwrap().get(f).cloned().unwrap_or(ZERO),
        (Val::Arr(v), Access::Index(i)) => {
            let i = val(i, env, host).num();
            if i < 0.0 { ZERO } else { v.get(i as usize).cloned().unwrap_or(ZERO) }
        }
        (Val::Arr(v), Access::Field(f)) if f == "length" || f == "count" => Val::Num(v.len() as f64),
        // ArrayStruct (q.player.inventory, party slots): an index reads the field of that number.
        (Val::Struct(s), Access::Index(i)) => {
            let k = match val(i, env, host) {
                Val::Num(n) => format!("{}", n as i64),
                v => v.string(),
            };
            s.lock().unwrap().get(&k).cloned().unwrap_or(ZERO)
        }
        (Val::Obj(o), Access::Field(f)) => host.call(env, Some(&o), f, &[]),
        (Val::Obj(o), Access::Call(f, a)) => {
            let args: Vec<Val> = a.iter().map(|a| val(a, env, host)).collect();
            host.call(env, Some(&o), f, &args)
        }
        _ => ZERO,
    }
}

/// GeneralMoLangFunctions the NPC data uses that need no world.
fn general(name: &str, args: &[Val], env: &mut Env, host: &mut dyn Host) -> Option<Val> {
    let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
    Some(match name {
        "is_blank" => Val::bool(match args.first() {
            None => true,
            Some(Val::Str(x)) => x.trim().is_empty(),
            Some(Val::Num(x)) => *x == 0.0,
            Some(_) => false,
        }),
        "replace" => Val::Str(s(0).replace(&s(1), &s(2))),
        "run_molang" => eval(&s(0), env, host),
        "set_query" => {
            env.queries.insert(s(0).to_lowercase(), args.get(1).cloned().unwrap_or(ZERO));
            ZERO
        }
        "array" => Val::Arr(args.to_vec()),
        "print" => {
            eprintln!("[cobblemon molang] {}", s(0));
            ZERO
        }
        _ => return None,
    })
}

fn math(f: &str, a: &[f64]) -> f64 {
    let x = |i: usize| a.get(i).copied().unwrap_or(0.0);
    match f {
        "abs" => x(0).abs(),
        "floor" => x(0).floor(),
        "ceil" => x(0).ceil(),
        "round" => x(0).round(),
        "trunc" => x(0).trunc(),
        "sqrt" => x(0).sqrt(),
        "pow" => x(0).powf(x(1)),
        "mod" => if x(1) == 0.0 { 0.0 } else { x(0) % x(1) },
        "min" => x(0).min(x(1)),
        "max" => x(0).max(x(1)),
        "clamp" => x(0).clamp(x(1).min(x(2)), x(2).max(x(1))),
        "sin" => x(0).to_radians().sin(),
        "cos" => x(0).to_radians().cos(),
        "lerp" => x(0) + (x(1) - x(0)) * x(2),
        "random" => x(0) + (x(1) - x(0)) * crate::party::rand(1_000_000) as f64 / 1_000_000.0,
        "random_integer" => x(0).round() + crate::party::rand((x(1).round() - x(0).round() + 1.0).max(1.0) as u32) as f64,
        "die_roll" => (0..x(0) as u32).map(|_| x(1) + (x(2) - x(1)) * crate::party::rand(1_000_000) as f64 / 1_000_000.0).sum(),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H(Vec<String>);
    impl Host for H {
        fn call(&mut self, _: &mut Env, target: Option<&Obj>, name: &str, args: &[Val]) -> Val {
            self.0.push(format!("{target:?}.{name}({})", args.iter().map(Val::string).collect::<Vec<_>>().join(",")));
            match (target, name) {
                (Some(Obj::Player(_)), "username") => Val::Str("Steve".into()),
                (Some(Obj::Player(_)), "data") => Val::Struct(new_struct()),
                (Some(Obj::Dialogue(_)), "set_page") => ZERO,
                _ => ZERO,
            }
        }
    }

    fn run(src: &str, env: &mut Env, h: &mut H) -> Val {
        eval(src, env, h)
    }

    #[test]
    fn dialogue_expressions() {
        let mut env = Env::new();
        env.queries.insert("player".into(), Val::Obj(Obj::Player(1)));
        env.queries.insert("dialogue".into(), Val::Obj(Obj::Dialogue(1)));
        let mut h = H(vec![]);
        assert_eq!(run("'Hello, I\\'m ' + q.player.username + '!'", &mut env, &mut h).string(), "Hello, I'm Steve!");
        run("v.player_response = 'That sounds great!';\nv.next_page = 'page1';\nq.dialogue.set_page('player-surrogate');", &mut env, &mut h);
        assert_eq!(env.v.lock().unwrap()["next_page"].string(), "page1");
        assert_eq!(h.0.last().unwrap(), "Some(Dialogue(1)).set_page(player-surrogate)");
        run("v.reaction = 'stand still';", &mut env, &mut h);
        let s = "v.reaction == 'parry' ? 'You parry his attack and kill him.' : (v.reaction == 'stand still' ? 'He kills you.' : 'You drop your sword and he kills you.')";
        assert_eq!(run(s, &mut env, &mut h).string(), "He kills you.");
        // t.data shares the struct the player query gave; nested assignment writes into it
        let v = run("t.data = q.player.data(); t.data.scared_npc = true; return t.data;", &mut env, &mut h);
        assert_eq!(v.field("scared_npc").num(), 1.0);
        assert_eq!(run("q.player.data().scared_npc != true;", &mut env, &mut h).num(), 1.0);
        // binary conditional, blocks, missing variables are 0
        run("v.callback_dialogue != 0 ? { v.x = 1; v.callback_dialogue = 0; }", &mut env, &mut h);
        assert_eq!(env.v.lock().unwrap().get("x").map(Val::num), None);
        run("v.callback_dialogue = 'sacchi_healed'; (v.callback_dialogue != 0) ? { v.x = 2; v.callback_dialogue = 0; }", &mut env, &mut h);
        assert_eq!(env.v.lock().unwrap()["x"].num(), 2.0);
        let land = "v.has_healer = 1; v.full_health = 0; v.has_charge = 0; v.landing_page = !v.has_healer ? 'no_healer' : (v.full_health ? 'full_health' : (v.has_charge ? 'has_charge' : 'no_charge'));";
        run(land, &mut env, &mut h);
        assert_eq!(env.v.lock().unwrap()["landing_page"].string(), "no_charge");
        assert_eq!(run("v.healer = q.array(3, 64, -2); v.healer[0] + 0.5", &mut env, &mut h).num(), 3.5);
        assert_eq!(run("math.max(2, 5) * 2 - 1", &mut env, &mut h).num(), 9.0);
        assert_eq!(run("!q.is_blank('') ? 1 : 2", &mut env, &mut h).num(), 2.0);
        assert_eq!(run("t.n = 0; for_each(t.x, q.array(1, 2, 3), { t.n = t.n + t.x; }); t.n", &mut env, &mut h).num(), 6.0);
        assert_eq!(run("q.replace('hi {{player}}', '{{player}}', 'Steve')", &mut env, &mut h).string(), "hi Steve");
    }

    /// Every Molang string in the converted NPC data parses.
    #[test]
    fn all_npc_data_parses() {
        fn walk(v: &serde_json::Value, key: &str, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(m) => m.iter().for_each(|(k, x)| walk(x, k, out)),
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, key, out)),
                serde_json::Value::String(s) if ["action", "expr", "visible", "selectable", "escapeAction", "initializationAction", "script"].contains(&key) => out.push(s.clone()),
                _ => {}
            }
        }
        use crate::npc::data::{ACTION_EFFECTS, BATTLE_END, CLASSES, DIALOGUES, SCRIPTS};
        let mut all: Vec<String> = SCRIPTS.iter().map(|s| s.1.to_string()).chain([BATTLE_END.to_string()]).collect();
        for (_, j) in CLASSES.iter().chain(DIALOGUES).chain(ACTION_EFFECTS) {
            walk(&serde_json::from_str(j).unwrap(), "", &mut all);
        }
        assert!(all.len() > 60, "{}", all.len());
        for s in all {
            if let Err(e) = parse(&s) {
                panic!("{s}\n=> {e}");
            }
        }
    }
}
