//! The part of Python that Cura's definitions use in their formulas.

use crate::value::Value;

#[derive(Clone, Debug)]
pub enum Expr {
    Lit(Value),
    Name(String),
    List(Vec<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
    Compare(Box<Expr>, Vec<(Cmp, Expr)>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Method(Box<Expr>, String, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    /// `element for name in list if condition`
    For(Box<Expr>, String, Box<Expr>, Option<Box<Expr>>),
    Lambda(Vec<String>, Box<Expr>),
}

impl Expr {
    /// Calls `f` with every name that the formula may look up, settings among them.
    pub fn names(&self, f: &mut dyn FnMut(&str)) {
        self.walk(true, f);
    }
    /// The same without those that it only names in quotes, as in `extruderValue(n, 'setting')`
    pub fn lookups(&self, f: &mut dyn FnMut(&str)) {
        self.walk(false, f);
    }
    fn walk(&self, quoted: bool, f: &mut dyn FnMut(&str)) {
        let many = |v: &[Expr], f: &mut dyn FnMut(&str)| v.iter().for_each(|e| e.walk(quoted, f));
        match self {
            Expr::Lit(Value::Str(s)) if quoted => f(s),
            Expr::Lit(_) => {}
            Expr::Name(n) => f(n),
            Expr::List(v) | Expr::And(v) | Expr::Or(v) | Expr::Call(_, v) => many(v, f),
            Expr::Neg(a) | Expr::Not(a) | Expr::Lambda(_, a) => a.walk(quoted, f),
            Expr::Bin(_, a, b) | Expr::Index(a, b) => [a, b].iter().for_each(|e| e.walk(quoted, f)),
            Expr::Compare(a, v) => {
                a.walk(quoted, f);
                v.iter().for_each(|(_, e)| e.walk(quoted, f));
            }
            Expr::If(a, b, c) => [a, b, c].iter().for_each(|e| e.walk(quoted, f)),
            Expr::Method(a, _, v) => {
                a.walk(quoted, f);
                many(v, f);
            }
            Expr::Slice(a, b, c) => {
                a.walk(quoted, f);
                [b, c].into_iter().flatten().for_each(|e| e.walk(quoted, f));
            }
            Expr::For(a, _, b, c) => {
                a.walk(quoted, f);
                b.walk(quoted, f);
                c.iter().for_each(|e| e.walk(quoted, f));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Name(String),
    Op(&'static str),
    End,
}

const OPS: [&str; 26] = [
    "**", "//", "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "%", "(", ")", "[", "]", ",", ".", ":", "{", "}",
    "=", "&", "|", ";",
];

fn tokens(s: &str) -> Result<Vec<Tok>, String> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = vec![];
    'next: while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < b.len()
                && (b[i].is_ascii_digit()
                    || b[i] == b'.'
                    || b[i] == b'e'
                    || b[i] == b'E'
                    || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E')))
            {
                i += 1;
            }
            out.push(Tok::Num(s[start..i].parse().map_err(|_| format!("bad number in {s:?}"))?));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(s[start..i].into()));
        } else if c == b'\'' || c == b'"' {
            let mut text = vec![];
            i += 1;
            while i < b.len() && b[i] != c {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                    text.push(match b[i] {
                        b'n' => b'\n',
                        b't' => b'\t',
                        o => o,
                    });
                } else {
                    text.push(b[i]);
                }
                i += 1;
            }
            if i >= b.len() {
                return Err(format!("unfinished text in {s:?}"));
            }
            i += 1;
            out.push(Tok::Str(String::from_utf8_lossy(&text).into_owned()));
        } else {
            for op in OPS {
                if s[i..].starts_with(op) {
                    out.push(Tok::Op(op));
                    i += op.len();
                    continue 'next;
                }
            }
            return Err(format!("unexpected {:?} in {s:?}", c as char));
        }
    }
    out.push(Tok::End);
    Ok(out)
}

struct Parser {
    t: Vec<Tok>,
    i: usize,
}

type R<T> = Result<T, String>;

pub fn parse(s: &str) -> R<Expr> {
    let mut p = Parser { t: tokens(s)?, i: 0 };
    let e = p.ternary()?;
    if p.t[p.i] != Tok::End {
        return Err(format!("unexpected {:?} in {s:?}", p.t[p.i]));
    }
    Ok(e)
}

impl Parser {
    fn op(&mut self, o: &str) -> bool {
        let hit = matches!(&self.t[self.i], Tok::Op(x) if *x == o);
        self.i += hit as usize;
        hit
    }
    fn word(&mut self, w: &str) -> bool {
        let hit = matches!(&self.t[self.i], Tok::Name(x) if x == w);
        self.i += hit as usize;
        hit
    }
    fn need(&mut self, o: &str) -> R<()> {
        self.op(o).then_some(()).ok_or_else(|| format!("wanted {o} but found {:?}", self.t[self.i]))
    }
    fn name(&mut self) -> R<String> {
        match &self.t[self.i] {
            Tok::Name(n) => {
                self.i += 1;
                Ok(n.clone())
            }
            t => Err(format!("wanted a name but found {t:?}")),
        }
    }
    fn ternary(&mut self) -> R<Expr> {
        if self.word("lambda") {
            let mut names = vec![];
            while !self.op(":") {
                names.push(self.name()?);
                self.op(",");
            }
            return Ok(Expr::Lambda(names, Box::new(self.ternary()?)));
        }
        let a = self.or()?;
        if self.word("if") {
            let c = self.or()?;
            if !self.word("else") {
                return Err("wanted else".into());
            }
            let b = self.ternary()?;
            return Ok(Expr::If(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(a)
    }
    fn or(&mut self) -> R<Expr> {
        let mut v = vec![self.and()?];
        while self.word("or") {
            v.push(self.and()?);
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Expr::Or(v) })
    }
    fn and(&mut self) -> R<Expr> {
        let mut v = vec![self.not()?];
        while self.word("and") {
            v.push(self.not()?);
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Expr::And(v) })
    }
    fn not(&mut self) -> R<Expr> {
        if self.word("not") {
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        let a = self.sum()?;
        let mut rest = vec![];
        loop {
            let c = if self.op("==") {
                Cmp::Eq
            } else if self.op("!=") {
                Cmp::Ne
            } else if self.op("<=") {
                Cmp::Le
            } else if self.op(">=") {
                Cmp::Ge
            } else if self.op("<") {
                Cmp::Lt
            } else if self.op(">") {
                Cmp::Gt
            } else if self.word("in") {
                Cmp::In
            } else if matches!((&self.t[self.i], self.t.get(self.i + 1)), (Tok::Name(a), Some(Tok::Name(b))) if a == "not" && b == "in")
            {
                self.i += 2;
                Cmp::NotIn
            } else if self.word("is") {
                if self.word("not") {
                    Cmp::Ne
                } else {
                    Cmp::Eq
                }
            } else {
                break;
            };
            rest.push((c, self.sum()?));
        }
        Ok(if rest.is_empty() { a } else { Expr::Compare(Box::new(a), rest) })
    }
    fn sum(&mut self) -> R<Expr> {
        let mut a = self.product()?;
        loop {
            let o = if self.op("+") {
                '+'
            } else if self.op("-") {
                '-'
            } else {
                return Ok(a);
            };
            a = Expr::Bin(o, Box::new(a), Box::new(self.product()?));
        }
    }
    fn product(&mut self) -> R<Expr> {
        let mut a = self.unary()?;
        loop {
            let o = if self.op("*") {
                '*'
            } else if self.op("//") {
                'd'
            } else if self.op("/") {
                '/'
            } else if self.op("%") {
                '%'
            } else {
                return Ok(a);
            };
            a = Expr::Bin(o, Box::new(a), Box::new(self.unary()?));
        }
    }
    fn unary(&mut self) -> R<Expr> {
        if self.op("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.op("+") {
            return self.unary();
        }
        let a = self.postfix()?;
        if self.op("**") {
            return Ok(Expr::Bin('^', Box::new(a), Box::new(self.unary()?)));
        }
        Ok(a)
    }
    fn arguments(&mut self, end: &str) -> R<Vec<Expr>> {
        let mut v = vec![];
        while !self.op(end) {
            // `key=` of `min` and `max`: the function comes last, as a lambda.
            if matches!((&self.t[self.i], self.t.get(self.i + 1)), (Tok::Name(_), Some(Tok::Op("=")))) {
                self.i += 2;
            }
            let e = self.ternary()?;
            v.push(self.comprehension(e)?);
            if !self.op(",") {
                self.need(end)?;
                break;
            }
        }
        Ok(v)
    }
    fn comprehension(&mut self, e: Expr) -> R<Expr> {
        if !self.word("for") {
            return Ok(e);
        }
        let n = self.name()?;
        if !self.word("in") {
            return Err("wanted in".into());
        }
        let list = self.or()?;
        let when = if self.word("if") { Some(Box::new(self.or()?)) } else { None };
        Ok(Expr::For(Box::new(e), n, Box::new(list), when))
    }
    fn postfix(&mut self) -> R<Expr> {
        let mut a = match self.t[self.i].clone() {
            Tok::Num(n) => {
                self.i += 1;
                Expr::Lit(Value::Num(n))
            }
            Tok::Str(s) => {
                self.i += 1;
                Expr::Lit(Value::Str(s))
            }
            Tok::Name(n) => {
                self.i += 1;
                match n.as_str() {
                    "True" | "true" => Expr::Lit(Value::Bool(true)),
                    "False" | "false" => Expr::Lit(Value::Bool(false)),
                    "None" => Expr::Lit(Value::None),
                    "math" => {
                        self.need(".")?;
                        Expr::Name(format!("math.{}", self.name()?))
                    }
                    _ => Expr::Name(n),
                }
            }
            Tok::Op("(") => {
                self.i += 1;
                if self.op(")") {
                    return Ok(Expr::List(vec![]));
                }
                let e = self.ternary()?;
                let e = self.comprehension(e)?;
                if self.op(",") {
                    let mut v = vec![e];
                    v.extend(self.arguments(")")?);
                    Expr::List(v)
                } else {
                    self.need(")")?;
                    e
                }
            }
            Tok::Op(o @ ("[" | "{")) => {
                self.i += 1;
                let mut v = self.arguments(if o == "[" { "]" } else { "}" })?;
                if matches!(v.as_slice(), [Expr::For(..)]) {
                    v.pop().unwrap()
                } else {
                    Expr::List(v)
                }
            }
            t => return Err(format!("unexpected {t:?}")),
        };
        loop {
            if self.op("(") {
                let args = self.arguments(")")?;
                a = match a {
                    Expr::Name(n) => Expr::Call(n, args),
                    _ => return Err("this cannot be called".into()),
                };
            } else if self.op("[") {
                let from = if self.op(":") {
                    None
                } else {
                    let e = self.ternary()?;
                    if self.op("]") {
                        a = Expr::Index(Box::new(a), Box::new(e));
                        continue;
                    }
                    self.need(":")?;
                    Some(Box::new(e))
                };
                let to = if self.op("]") {
                    None
                } else {
                    let e = self.ternary()?;
                    self.need("]")?;
                    Some(Box::new(e))
                };
                a = Expr::Slice(Box::new(a), from, to);
            } else if self.op(".") {
                let n = self.name()?;
                if !self.op("(") {
                    // A method that is handed on instead of called.
                    let x = vec![Expr::Name("x".into())];
                    a = Expr::Lambda(vec!["x".into()], Box::new(Expr::Method(Box::new(a), n, x)));
                    continue;
                }
                let args = self.arguments(")")?;
                a = Expr::Method(Box::new(a), n, args);
            } else {
                return Ok(a);
            }
        }
    }
}

/// Where a formula finds the settings it names.
pub trait Scope {
    fn setting(&self, key: &str) -> R<Value>;
    /// `extruderValue`, or without the user's changes `extruderValueFromContainer`
    fn nozzle(&self, _n: &Value, key: &str, _default: bool) -> R<Value> {
        self.setting(key)
    }
    /// `extruderValues`
    fn nozzles(&self, key: &str) -> R<Vec<Value>> {
        Ok(vec![self.setting(key)?])
    }
    /// `resolveOrValue`
    fn resolved(&self, key: &str) -> R<Value> {
        self.setting(key)
    }
    /// The first nozzle where a setting is true, or whose material says anything about it
    fn first_with(&self, _key: &str, _in_material: bool) -> Option<usize> {
        Some(0)
    }
}

struct Locals<'a> {
    name: &'a str,
    value: Value,
    outer: &'a dyn Scope,
}

impl Scope for Locals<'_> {
    fn setting(&self, key: &str) -> R<Value> {
        if key == self.name {
            Ok(self.value.clone())
        } else {
            self.outer.setting(key)
        }
    }
    fn nozzle(&self, n: &Value, key: &str, default: bool) -> R<Value> {
        self.outer.nozzle(n, key, default)
    }
    fn nozzles(&self, key: &str) -> R<Vec<Value>> {
        self.outer.nozzles(key)
    }
    fn resolved(&self, key: &str) -> R<Value> {
        self.outer.resolved(key)
    }
    fn first_with(&self, key: &str, in_material: bool) -> Option<usize> {
        self.outer.first_with(key, in_material)
    }
}

fn number(v: &Value) -> R<f64> {
    match v {
        Value::Str(_) => Err(format!("{v:?} is not a number")),
        _ => v.num().ok_or_else(|| format!("{v:?} is not a number")),
    }
}

fn less(a: &Value, b: &Value) -> R<bool> {
    match (a, b) {
        (Value::Str(a), Value::Str(b)) => Ok(a < b),
        _ => Ok(number(a)? < number(b)?),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Bool(_) | Value::Num(_), Value::Bool(_) | Value::Num(_)) => a.num() == b.num(),
        _ => a == b,
    }
}

/// Python rounds halves to the even neighbour.
fn round_half_even(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        r
    }
}

pub fn eval(e: &Expr, s: &dyn Scope) -> R<Value> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Name(n) => match n.as_str() {
            "math.pi" => Value::Num(std::f64::consts::PI),
            _ => s.setting(n)?,
        },
        Expr::List(v) => Value::List(v.iter().map(|e| eval(e, s)).collect::<R<_>>()?),
        Expr::Neg(a) => Value::Num(-number(&eval(a, s)?)?),
        Expr::Not(a) => Value::Bool(!eval(a, s)?.truthy()),
        Expr::And(v) => {
            let mut last = Value::Bool(true);
            for e in v {
                last = eval(e, s)?;
                if !last.truthy() {
                    break;
                }
            }
            last
        }
        Expr::Or(v) => {
            let mut last = Value::Bool(false);
            for e in v {
                last = eval(e, s)?;
                if last.truthy() {
                    break;
                }
            }
            last
        }
        Expr::If(c, a, b) => {
            if eval(c, s)?.truthy() {
                eval(a, s)?
            } else {
                eval(b, s)?
            }
        }
        Expr::Compare(a, rest) => {
            let mut a = eval(a, s)?;
            for (c, b) in rest {
                let b = eval(b, s)?;
                let within = |a: &Value| match (&b, a) {
                    (Value::List(l), a) => Ok(l.iter().any(|x| same(x, a))),
                    (Value::Str(b), Value::Str(a)) => Ok(b.contains(a.as_str())),
                    _ => Err(format!("{b:?} holds nothing")),
                };
                let ok = match c {
                    Cmp::Eq => same(&a, &b),
                    Cmp::Ne => !same(&a, &b),
                    Cmp::Lt => less(&a, &b)?,
                    Cmp::Gt => less(&b, &a)?,
                    Cmp::Le => !less(&b, &a)?,
                    Cmp::Ge => !less(&a, &b)?,
                    Cmp::In => within(&a)?,
                    Cmp::NotIn => !within(&a)?,
                };
                if !ok {
                    return Ok(Value::Bool(false));
                }
                a = b;
            }
            Value::Bool(true)
        }
        Expr::Bin(o, a, b) => {
            let (a, b) = (eval(a, s)?, eval(b, s)?);
            match (o, &a, &b) {
                ('+', Value::Str(a), Value::Str(b)) => return Ok(Value::Str(format!("{a}{b}"))),
                ('+', Value::List(a), Value::List(b)) => return Ok(Value::List(a.iter().chain(b).cloned().collect())),
                ('*', Value::List(l), n) | ('*', n, Value::List(l)) => {
                    let n = number(n)?.max(0.0) as usize;
                    return Ok(Value::List((0..n).flat_map(|_| l.iter().cloned()).collect()));
                }
                _ => {}
            }
            let (a, b) = (number(&a)?, number(&b)?);
            if b == 0.0 && matches!(o, '/' | 'd' | '%') {
                return Err("division by zero".into());
            }
            Value::Num(match o {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => a / b,
                'd' => (a / b).floor(),
                '%' => a - b * (a / b).floor(),
                _ => a.powf(b),
            })
        }
        Expr::Index(a, i) => {
            let (a, i) = (eval(a, s)?, number(&eval(i, s)?)? as i64);
            match a {
                Value::List(l) => {
                    let n = l.len() as i64;
                    l.get((if i < 0 { i + n } else { i }) as usize).cloned().ok_or("out of the list")?
                }
                _ => return Err("only lists can be indexed".into()),
            }
        }
        Expr::Slice(a, from, to) => {
            let bound = |e: &Option<Box<Expr>>, n: i64, or: i64| -> R<usize> {
                let i = match e {
                    Some(e) => number(&eval(e, s)?)? as i64,
                    None => or,
                };
                Ok((if i < 0 { i + n } else { i }).clamp(0, n) as usize)
            };
            match eval(a, s)? {
                Value::List(l) => {
                    let n = l.len() as i64;
                    let (f, t) = (bound(from, n, 0)?, bound(to, n, n)?);
                    Value::List(l.get(f..t).unwrap_or(&[]).to_vec())
                }
                Value::Str(l) => {
                    let l: Vec<char> = l.chars().collect();
                    let n = l.len() as i64;
                    let (f, t) = (bound(from, n, 0)?, bound(to, n, n)?);
                    Value::Str(l.get(f..t).unwrap_or(&[]).iter().collect())
                }
                _ => return Err("only lists can be cut".into()),
            }
        }
        Expr::For(e, name, list, when) => {
            let Value::List(l) = eval(list, s)? else {
                return Err("for needs a list".into());
            };
            let mut out = vec![];
            for value in l {
                let inner = Locals { name, value, outer: s };
                if when.as_ref().map_or(Ok(true), |w| eval(w, &inner).map(|v| v.truthy()))? {
                    out.push(eval(e, &inner)?);
                }
            }
            Value::List(out)
        }
        Expr::Lambda(..) => return Err("a lambda has no value of its own".into()),
        Expr::Method(a, name, args) => {
            let a = eval(a, s)?;
            let args = args.iter().map(|e| eval(e, s)).collect::<R<Vec<_>>>()?;
            match (name.as_str(), &a, args.as_slice()) {
                ("lower", Value::Str(t), _) => Value::Str(t.to_lowercase()),
                ("upper", Value::Str(t), _) => Value::Str(t.to_uppercase()),
                ("startswith", Value::Str(t), [Value::Str(p)]) => Value::Bool(t.starts_with(p.as_str())),
                ("endswith", Value::Str(t), [Value::Str(p)]) => Value::Bool(t.ends_with(p.as_str())),
                ("count", Value::List(l), [x]) => Value::Num(l.iter().filter(|y| same(x, y)).count() as f64),
                ("index", Value::List(l), [x]) => {
                    Value::Num(l.iter().position(|y| same(x, y)).ok_or("not in the list")? as f64)
                }
                _ => return Err(format!("no method {name}")),
            }
        }
        Expr::Call(name, args) => call(name, args, s)?,
    })
}

fn call(name: &str, args: &[Expr], s: &dyn Scope) -> R<Value> {
    if let ("map", [f, list]) = (name, args) {
        let Value::List(l) = eval(list, s)? else {
            return Err("map needs a list".into());
        };
        let one = |value: Value| match f {
            Expr::Lambda(names, body) => eval(body, &Locals { name: &names[0], value, outer: s }),
            Expr::Name(n) => call(n, &[Expr::Lit(value)], s),
            _ => Err("map needs a function".into()),
        };
        return Ok(Value::List(l.into_iter().map(one).collect::<R<_>>()?));
    }
    if let ("min" | "max", [list, Expr::Lambda(names, by)]) = (name, args) {
        let Value::List(l) = eval(list, s)? else {
            return Err("this needs a list".into());
        };
        let mut best: Option<(Value, Value)> = None;
        for value in l {
            let k = eval(by, &Locals { name: &names[0], value: value.clone(), outer: s })?;
            if match &best {
                None => true,
                Some((b, _)) if name == "min" => less(&k, b)?,
                Some((b, _)) => less(b, &k)?,
            } {
                best = Some((k, value));
            }
        }
        return best.map(|b| b.1).ok_or("nothing to choose from".into());
    }
    let v = args.iter().map(|e| eval(e, s)).collect::<R<Vec<_>>>()?;
    let key = |i: usize| match v.get(i) {
        Some(Value::Str(k)) => Ok(k.as_str()),
        _ => Err(format!("{name} needs a setting's name")),
    };
    let n = |i: usize| number(v.get(i).ok_or_else(|| format!("{name} needs more"))?);
    let list = || -> Vec<Value> {
        match v.as_slice() {
            [Value::List(l)] => l.clone(),
            v => v.to_vec(),
        }
    };
    Ok(match name {
        "extruderValues" => Value::List(s.nozzles(key(0)?)?),
        "extruderValue" | "extruderValueFromContainer" => {
            s.nozzle(&v[0], key(1)?, name != "extruderValue")?
        }
        "resolveOrValue" | "defaultExtruderValue" | "valueFromContainer" => s.resolved(key(0)?)?,
        "defaultExtruderPosition" => Value::Num(0.0),
        "anyExtruderWithMaterial" | "anyExtruderNrWithOrDefault" => {
            s.first_with(key(0)?, name == "anyExtruderWithMaterial").map_or(Value::None, |n| Value::Num(n as f64))
        }
        "max" | "min" => {
            let mut l = list().into_iter();
            let mut best = l.next().ok_or("nothing to choose from")?;
            for x in l {
                if if name == "max" { less(&best, &x)? } else { less(&x, &best)? } {
                    best = x;
                }
            }
            best
        }
        "sum" => Value::Num(list().iter().map(number).sum::<R<f64>>()?),
        "any" => Value::Bool(list().iter().any(Value::truthy)),
        "all" => Value::Bool(list().iter().all(Value::truthy)),
        "len" => Value::Num(match v.first() {
            Some(Value::List(l)) => l.len() as f64,
            Some(Value::Str(l)) => l.chars().count() as f64,
            _ => return Err("this has no length".into()),
        }),
        "list" | "set" | "tuple" | "sorted" => Value::List(list()),
        "round" => {
            let (x, digits) = (n(0)?, if v.len() > 1 { n(1)? } else { 0.0 });
            // The decimal nearest to what the number really is, as in Python: 0.735 is a little less than that.
            Value::Num(if digits > 0.0 {
                format!("{x:.*}", digits as usize).parse().map_err(|_| "not a number")?
            } else {
                let k = 10f64.powf(digits);
                round_half_even(x * k) / k
            })
        }
        "abs" | "math.fabs" => Value::Num(n(0)?.abs()),
        "int" | "math.trunc" => Value::Num(v.first().and_then(Value::num).ok_or("not a number")?.trunc()),
        "float" => match v.first() {
            Some(Value::Str(t)) if t == "inf" => Value::Num(f64::INFINITY),
            Some(x) => Value::Num(x.num().ok_or("not a number")?),
            None => Value::Num(0.0),
        },
        "str" => Value::Str(v.first().map_or(String::new(), Value::to_string)),
        "bool" => Value::Bool(v.first().is_some_and(Value::truthy)),
        "math.ceil" => Value::Num(n(0)?.ceil()),
        "math.floor" => Value::Num(n(0)?.floor()),
        "math.sqrt" => Value::Num(n(0)?.sqrt()),
        "math.cos" => Value::Num(n(0)?.cos()),
        "math.sin" => Value::Num(n(0)?.sin()),
        "math.tan" => Value::Num(n(0)?.tan()),
        "math.atan" => Value::Num(n(0)?.atan()),
        "math.radians" => Value::Num(n(0)?.to_radians()),
        "math.degrees" => Value::Num(n(0)?.to_degrees()),
        "math.log" => Value::Num(if v.len() > 1 { n(0)?.ln() / n(1)?.ln() } else { n(0)?.ln() }),
        "math.pow" => Value::Num(n(0)?.powf(n(1)?)),
        _ => return Err(format!("no function {name}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct S;
    impl Scope for S {
        fn setting(&self, k: &str) -> R<Value> {
            Ok(match k {
                "line_width" => Value::Num(0.4),
                "pattern" => Value::Str("grid".into()),
                "directions" => Value::List(vec![Value::Num(45.0), Value::Num(135.0)]),
                _ => return Err(format!("no setting {k}")),
            })
        }
    }

    fn e(s: &str) -> String {
        eval(&parse(s).unwrap(), &S).unwrap().to_string()
    }

    #[test]
    fn python() {
        assert_eq!(e("2 + 3 * 4 ** 2 / -8"), "-4");
        assert_eq!(e("1 if pattern == 'grid' and not False else 2"), "1");
        assert_eq!(e("max(extruderValues('line_width')) * 2"), "0.8");
        assert_eq!(e("round(2.5) + round(0.125, 2)"), "2.12");
        assert_eq!(e("round(0.84 * 0.875, 2)"), "0.73");
        assert_eq!(e("'gri' in pattern and 'x' not in ['y']"), "True");
        assert_eq!(e("sum(d for d in directions if d > 50)"), "135");
        assert_eq!(e("directions[-1] % 90 // 2"), "22");
        assert_eq!(e("0 < line_width <= 0.4"), "True");
        assert_eq!(e("len(list(map(lambda x: x + 1, directions)))"), "2");
        assert_eq!(e("min(['none', 'brim'], key=('raft', 'brim', 'none').index)"), "brim");
        assert_eq!(e("[1, 2] + [] if pattern else ()"), "[1,2]");
    }
}
