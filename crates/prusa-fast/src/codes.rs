//! The language of start codes and the like, with `{if ..}`, `[names]` and sums in them: PrusaSlicer's `PlaceholderParser`. It has
//! the same rules in the same order as the original's grammar, so what is odd there is odd here.

use std::collections::BTreeMap;

use crate::config::Share;
use crate::geo::whole32;
use crate::heights::EPSILON;
use crate::options::{def, texts, Def, Settings, Type, Value};
use crate::regex::Regex;
use crate::stream::Stream;
use crate::text::general;

/// A value that is no setting
#[derive(Clone, Debug, PartialEq)]
pub struct Opt {
    pub kind: Type,
    pub many: bool,
    pub value: Value,
}
impl Opt {
    pub fn num(v: f64) -> Opt {
        Opt { kind: Type::Float, many: false, value: Value::Nums(vec![v]) }
    }
    pub fn nums(v: Vec<f64>) -> Opt {
        Opt { kind: Type::Float, many: true, value: Value::Nums(v) }
    }
    pub fn int(v: i32) -> Opt {
        Opt { kind: Type::Int, many: false, value: Value::Ints(vec![v]) }
    }
    pub fn ints(v: Vec<i32>) -> Opt {
        Opt { kind: Type::Int, many: true, value: Value::Ints(v) }
    }
    pub fn yes(v: bool) -> Opt {
        Opt { kind: Type::Bool, many: false, value: Value::Flags(vec![v as u8]) }
    }
    pub fn flags(v: &[bool]) -> Opt {
        Opt { kind: Type::Bool, many: true, value: Value::Flags(v.iter().map(|v| *v as u8).collect()) }
    }
    pub fn text(v: &str) -> Opt {
        Opt { kind: Type::Text, many: false, value: Value::Texts(vec![v.into()]) }
    }
    pub fn texts(v: Vec<String>) -> Opt {
        Opt { kind: Type::Text, many: true, value: Value::Texts(v) }
    }
    pub fn points(v: Vec<[f64; 2]>) -> Opt {
        Opt { kind: Type::Point, many: true, value: Value::Points(v) }
    }
    /// A setting as it is
    pub fn of(key: &str, v: &Value) -> Option<Opt> {
        def(key).map(|d| Opt { kind: d.kind, many: d.many, value: v.clone() })
    }
}
pub type Named = BTreeMap<String, Opt>;

/// What there is to ask for, and to change
pub struct Words<'a> {
    /// What is only for this code, what is known of the print, and its settings: whatever comes first counts.
    pub given: Option<&'a Named>,
    pub known: Option<&'a Named>,
    pub settings: &'a Settings,
    /// What the code can change, and what it can keep for later codes
    pub out: Option<&'a mut Named>,
    pub global: Option<&'a mut Named>,
    pub nozzle: usize,
    /// Changes with each number that it is asked for
    pub random: Option<&'a mut u64>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Where {
    /// Cannot be changed
    Fixed,
    Out,
    Global,
    Local,
}
struct Found<'a> {
    kind: Type,
    many: bool,
    value: &'a Value,
    def: Option<&'static Def>,
    at: Where,
}
impl Found<'_> {
    fn each(&self) -> Vec<String> {
        match self.def {
            Some(d) => d.each(self.value),
            None => texts(self.kind, self.value, |v| v.to_string()),
        }
    }
    fn write(&self) -> String {
        match (self.def, self.value) {
            (Some(d), v) => d.write(v),
            (None, Value::Texts(l)) => crate::options::escape(l.first().map_or("", |s| s)),
            _ => self.each().join(","),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    from: usize,
    to: usize,
}
fn over(a: Span, b: Span) -> Span {
    Span { from: a.from, to: b.to }
}
#[derive(Clone, Debug, PartialEq)]
enum Val {
    /// What comes out of parts that are not in use
    Empty,
    Bool(bool),
    Int(i32),
    Num(f64),
    Text(String),
}
#[derive(Clone, Debug)]
struct Expr {
    v: Val,
    at: Span,
}
/// A name in the code, and which one of its values
#[derive(Clone, Debug, PartialEq)]
struct Var {
    name: String,
    index: Option<usize>,
    at: Span,
    /// Nothing is known of it in parts that are not in use.
    place: Option<Where>,
    many: bool,
}
/// Where something is wrong, and what
#[derive(Debug)]
struct Wrong {
    at: Span,
    why: String,
}
type Out<T> = Result<T, Wrong>;
/// None: it is something else, so try that.
type Maybe<T> = Out<Option<T>>;
fn say<T>(at: Span, why: &str) -> Out<T> {
    Err(Wrong { at, why: format!("*{why}") })
}

impl Expr {
    fn is_num(&self) -> bool {
        matches!(self.v, Val::Int(_) | Val::Num(_))
    }
    fn num(&self) -> f64 {
        match self.v {
            Val::Int(v) => v as f64,
            Val::Num(v) => v,
            _ => 0.0,
        }
    }
    fn int(&self) -> i32 {
        match self.v {
            Val::Int(v) => v,
            _ => whole32(self.num()),
        }
    }
    fn text(&self) -> String {
        match &self.v {
            Val::Empty => String::new(),
            Val::Bool(v) => v.to_string(),
            Val::Int(v) => v.to_string(),
            Val::Num(v) => general(*v),
            Val::Text(v) => v.clone(),
        }
    }
    fn numeric(&self, why: &str) -> Out<()> {
        if self.is_num() {
            Ok(())
        } else {
            say(self.at, why)
        }
    }
    fn truth(&self) -> Out<bool> {
        match self.v {
            Val::Empty => Ok(false),
            Val::Bool(v) => Ok(v),
            _ => say(self.at, "Not a boolean expression"),
        }
    }
    /// `+=` and its kind
    fn change(&mut self, op: char, o: &Expr) -> Out<()> {
        let at = over(self.at, o.at);
        if self.v == Val::Empty {
            return Ok(());
        }
        if op == '+' && (matches!(self.v, Val::Text(_)) || matches!(o.v, Val::Text(_))) {
            *self = Expr { v: Val::Text(self.text() + &o.text()), at };
            return Ok(());
        }
        let (own, other) = match op {
            '+' => ("Cannot add non-numeric types.", "Cannot add non-numeric types."),
            '-' => ("Cannot subtract non-numeric types.", "Cannot subtract non-numeric types."),
            '*' => ("Cannot multiply with non-numeric type.", "Cannot multiply with non-numeric type."),
            _ => ("Cannot divide a non-numeric type.", "Cannot divide with a non-numeric type."),
        };
        self.numeric(own)?;
        o.numeric(other)?;
        if (op == '/' || op == '%') && o.num() == 0.0 {
            return say(o.at, "Division by zero");
        }
        self.v = if let (Val::Int(a), Val::Int(b)) = (&self.v, &o.v) {
            Val::Int(match op {
                '+' => a.wrapping_add(*b),
                '-' => a.wrapping_sub(*b),
                '*' => a.wrapping_mul(*b),
                '/' => a.wrapping_div(*b),
                _ => a.wrapping_rem(*b),
            })
        } else {
            let (a, b) = (self.num(), o.num());
            Val::Num(match op {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => a / b,
                _ => a % b,
            })
        };
        self.at = at;
        Ok(())
    }
    /// `compare_op`. `not`: the opposite
    fn compare(&mut self, op: char, not: bool, o: &Expr) -> Out<()> {
        let order = |less: bool, more: bool| match op {
            '=' => !less && !more,
            '<' => less,
            _ => more,
        };
        let is = match (&self.v, &o.v) {
            (Val::Empty, _) => return Ok(()),
            (Val::Int(a), Val::Int(b)) => order(a < b, a > b),
            _ if self.is_num() && o.is_num() => {
                let (a, b) = (self.num(), o.num());
                if op == '=' {
                    (a - b).abs() < 1e-8
                } else {
                    order(a < b, a > b)
                }
            }
            (Val::Bool(a), Val::Bool(b)) if op == '=' => a == b,
            (Val::Text(_), _) | (_, Val::Text(_)) => {
                let (a, b) = (self.text(), o.text());
                order(a < b, a > b)
            }
            _ => return say(over(self.at, o.at), "Cannot compare the types."),
        };
        self.v = Val::Bool(is != not);
        Ok(())
    }
    fn logical(&mut self, or: bool, o: &Expr) -> Out<()> {
        self.v = match (&self.v, &o.v) {
            (Val::Empty, _) => Val::Empty,
            (Val::Bool(a), Val::Bool(b)) => Val::Bool(if or { *a || *b } else { *a && *b }),
            _ => return say(over(self.at, o.at), "Cannot apply logical operation to non-boolean operators."),
        };
        Ok(())
    }
}

const KEYWORDS: [&str; 24] = [
    "and",
    "digits",
    "zdigits",
    "empty",
    "if",
    "int",
    "is_nil",
    "local",
    "else",
    "elsif",
    "endif",
    "false",
    "global",
    "interpolate_table",
    "min",
    "max",
    "random",
    "repeat",
    "round",
    "not",
    "one_of",
    "or",
    "size",
    "true",
];
struct Reader<'s, 'a> {
    s: &'s str,
    at: usize,
    /// How many conditions that are not met it is in
    off: usize,
    words: Words<'a>,
    local: Named,
}
/// How something ends in a list of statements
#[derive(Clone, Copy)]
enum Ends {
    Brace,
    Branch,
    EndIf,
}
fn part_of_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
impl<'s> Reader<'s, '_> {
    fn skipping(&self) -> bool {
        self.off > 0
    }
    fn rest(&self) -> &'s [u8] {
        &self.s.as_bytes()[self.at..]
    }
    fn blank(&mut self) -> Out<()> {
        while let Some(c) = self.rest().first() {
            if !c.is_ascii() {
                let long = self.s[self.at..].chars().next().map_or(1, char::len_utf8);
                let at = Span { from: self.at, to: self.at + long };
                return say(at, "Non-ASCII7 characters are only allowed inside text blocks and string literals, not inside code blocks.");
            }
            if !matches!(c, b'\r' | b'\n' | b'\t' | b' ') {
                break;
            }
            self.at += 1;
        }
        Ok(())
    }
    /// Whether that comes next, after blanks
    fn is(&mut self, what: &str) -> Out<bool> {
        let start = self.at;
        self.blank()?;
        let is = self.rest().starts_with(what.as_bytes());
        self.at = if is { self.at + what.len() } else { start };
        Ok(is)
    }
    fn word(&mut self, what: &str) -> Out<bool> {
        let start = self.at;
        self.blank()?;
        let r = self.rest();
        let is = r.starts_with(what.as_bytes()) && !r.get(what.len()).is_some_and(|c| part_of_word(*c));
        self.at = if is { self.at + what.len() } else { start };
        Ok(is)
    }
    fn expected<T>(&self, tag: &str) -> Out<T> {
        Err(Wrong { at: Span { from: self.at, to: self.s.len() }, why: tag.into() })
    }
    fn need(&mut self, what: &str) -> Out<()> {
        if self.is(what)? {
            Ok(())
        } else {
            self.blank()?;
            self.expected(if what.len() == 1 { "literal-char" } else { "literal-string" })
        }
    }
    fn must<T>(&mut self, tag: &str, f: impl FnOnce(&mut Self) -> Maybe<T>) -> Out<T> {
        match f(self)? {
            Some(v) => Ok(v),
            None => self.expected(tag),
        }
    }
    /// Where the next thing begins
    fn here(&mut self) -> Out<usize> {
        self.blank()?;
        Ok(self.at)
    }

    fn block_of_text(&mut self) -> Out<String> {
        let mut out = String::new();
        loop {
            let text = &self.s[self.at..];
            let n = text.find(['[', '{']).unwrap_or(text.len());
            out += &text[..n];
            self.at += n;
            let start = self.at;
            if self.is("{")? {
                let Some(s) = self.macros()? else {
                    self.at = start;
                    return Ok(out);
                };
                out += &s;
                self.need("}")?;
            } else if self.is("[")? {
                out += &self.must("legacy_variable_expansion", Self::legacy)?;
                self.need("]")?;
            } else {
                return Ok(out);
            }
        }
    }
    /// `None`: there is not even one.
    fn macros(&mut self) -> Maybe<String> {
        let mut some = false;
        let mut out = String::new();
        while let Some(s) = self.one_macro(Ends::Brace)? {
            some = true;
            out += &s;
        }
        Ok(some.then_some(out))
    }
    fn many_macros(&mut self, ends: Ends) -> Out<String> {
        let mut out = String::new();
        while let Some(s) = self.one_macro(ends)? {
            out += &s;
        }
        Ok(out)
    }
    fn one_macro(&mut self, ends: Ends) -> Maybe<String> {
        if self.word("if")? {
            return self.branches().map(Some);
        }
        if let Some(s) = self.statement()? {
            let start = self.at;
            if !self.semicolons()? {
                let words: &[&str] = match ends {
                    Ends::Brace => &[],
                    Ends::Branch => &["elsif", "else", "endif"],
                    Ends::EndIf => &["endif"],
                };
                let mut fine = words.is_empty() && self.is("}")?;
                for w in words {
                    fine = fine || self.word(w)?;
                }
                self.at = start;
                if !fine {
                    return self.expected("alternative");
                }
            }
            return Ok(Some(s));
        }
        Ok(self.semicolons()?.then(String::new))
    }
    fn semicolons(&mut self) -> Out<bool> {
        let mut some = false;
        while self.is(";")? {
            some = true;
        }
        Ok(some)
    }
    fn branch(&mut self, is_else: bool) -> Out<String> {
        let start = self.at;
        if self.is("}")? {
            let out = self.block_of_text()?;
            self.need("{")?;
            Ok(out)
        } else if is_else {
            self.many_macros(Ends::EndIf)
        } else if self.word("then")? {
            self.many_macros(Ends::Branch)
        } else {
            self.at = start;
            self.expected("alternative")
        }
    }
    /// `block_enter` and `block_exit` around a part
    fn within<T>(&mut self, yes: bool, f: impl FnOnce(&mut Self) -> Out<T>) -> Out<Option<T>> {
        if self.skipping() || !yes {
            self.off += 1;
        }
        let made = f(self)?;
        if self.skipping() {
            self.off -= 1;
            return Ok(None);
        }
        Ok(yes.then_some(made))
    }
    fn condition(&mut self, tag: &str) -> Out<bool> {
        self.must(tag, Self::conditional)?.truth()
    }
    /// What comes after `if`
    fn branches(&mut self) -> Out<String> {
        let mut out = None;
        self.blank()?;
        let yes = self.condition("expect_operator")?;
        out = self.within(yes, |r| r.branch(false))?.or(out);
        while self.word("elsif")? {
            let yes = self.condition("bool_expr_eval")? && out.is_none();
            out = self.within(yes, |r| r.branch(false))?.or(out);
        }
        if self.word("else")? {
            out = self.within(out.is_none(), |r| r.branch(true))?.or(out);
        }
        if !self.word("endif")? {
            return self.expected("distinct");
        }
        Ok(out.unwrap_or_default())
    }
    fn statement(&mut self) -> Maybe<String> {
        if self.assignment()? || self.new_variable()? {
            return Ok(Some(String::new()));
        }
        Ok(self.conditional()?.map(|e| e.text()))
    }

    fn identifier(&mut self) -> Maybe<(String, Span)> {
        let start = self.at;
        self.blank()?;
        let r = self.rest();
        let n = r.iter().take_while(|c| part_of_word(**c)).count();
        // Only the longest of the keywords that it begins with counts.
        let keyword = KEYWORDS.iter().filter(|k| r.starts_with(k.as_bytes())).map(|k| k.len()).max();
        if n == 0 || r[0].is_ascii_digit() || keyword == Some(n) {
            self.at = start;
            return Ok(None);
        }
        let at = Span { from: self.at, to: self.at + n };
        self.at += n;
        Ok(Some((self.s[at.from..at.to].to_string(), at)))
    }
    /// `[name]`, `[name_1]` and `[name[other]]`
    fn legacy(&mut self) -> Maybe<String> {
        let start = self.at;
        let Some((name, at)) = self.identifier()? else { return Ok(None) };
        self.blank()?;
        if self.rest().first() == Some(&b']') {
            return self.old_name(&name, at).map(Some);
        }
        self.at = start;
        let (name, at) = self.must("identifier", Self::identifier)?;
        self.need("[")?;
        let (index, _) = self.must("identifier", Self::identifier)?;
        self.need("]")?;
        self.old_name_with(name, at, &index).map(Some)
    }
    fn old_name(&self, name: &str, at: Span) -> Out<String> {
        if self.skipping() {
            return Ok(String::new());
        }
        let mut index = self.words.nozzle;
        let found = match (self.words.find(name), name.rfind('_')) {
            (None, Some(n)) => {
                let found = self.words.find(&name[..n]);
                if let Some(f) = &found {
                    if !f.many {
                        return say(at, "Trying to index a scalar variable");
                    }
                    let digits = &name[n + 1..];
                    let some = digits.bytes().take_while(u8::is_ascii_digit).count();
                    index = if some == 0 { 0 } else { digits[..some].parse().unwrap_or(usize::MAX) };
                    if some < digits.len() {
                        let from = at.from.saturating_add(index).saturating_add(1);
                        return say(Span { from, to: at.to }, "Invalid vector index");
                    }
                }
                found
            }
            (found, _) => found,
        };
        let Some(f) = found else { return say(at, "Variable does not exist") };
        if !f.many {
            if f.value.is_nil(0) {
                return say(at, "Trying to reference an undefined (nil) optional variable");
            }
            return Ok(f.write());
        }
        Self::old_value(&f, index, at)
    }
    fn old_value(f: &Found, index: usize, at: Span) -> Out<String> {
        let count = f.value.len();
        if count == 0 {
            return say(at, "Indexing an empty vector variable");
        }
        let index = if index < count { index } else { 0 };
        if f.value.is_nil(index) {
            return say(at, "Trying to reference an undefined (nil) element of vector of optional values");
        }
        Ok(f.each().swap_remove(index))
    }
    fn old_name_with(&self, mut name: String, at: Span, index: &str) -> Out<String> {
        if self.skipping() {
            return Ok(String::new());
        }
        if self.words.find(&name).is_none() && name.ends_with('_') {
            name.pop();
        }
        let Some(f) = self.words.find(&name) else { return say(at, "Variable does not exist") };
        if !f.many {
            return say(at, "Trying to index a scalar variable");
        }
        if f.value.len() == 0 {
            return say(at, "Indexing an empty vector variable");
        }
        let Some(i) = self.words.find(index) else { return say(at, "Variable does not exist") };
        match i.value {
            Value::Ints(l) if i.kind == Type::Int && !i.many => match usize::try_from(l[0]) {
                Ok(i) => Self::old_value(&f, i, at),
                Err(_) => say(at, "Negative vector index"),
            },
            _ => say(at, "Indexing variable has to be integer"),
        }
    }

    fn conditional(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.either()? else { return Ok(None) };
        if self.is("?")? {
            let yes = out.truth()?;
            if let Some(e) = self.within(yes, |r| r.must("conditional_expression", Self::conditional))? {
                out = e;
            }
            self.need(":")?;
            if let Some(e) = self.within(!yes, |r| r.must("conditional_expression", Self::conditional))? {
                out = e;
            }
        }
        Ok(Some(out))
    }
    fn either(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.both()? else { return Ok(None) };
        while self.word("or")? || self.is("||")? {
            let o = self.must("logical_and_expression", Self::both)?;
            out.logical(true, &o)?;
        }
        Ok(Some(out))
    }
    fn both(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.equality()? else { return Ok(None) };
        while self.word("and")? || self.is("&&")? {
            let o = self.must("bool expression", Self::equality)?;
            out.logical(false, &o)?;
        }
        Ok(Some(out))
    }
    fn equality(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.relation()? else { return Ok(None) };
        loop {
            if self.is("==")? {
                let o = self.must("relational_expression", Self::relation)?;
                out.compare('=', false, &o)?;
            } else if self.is("!=")? || self.is("<>")? {
                let o = self.must("relational_expression", Self::relation)?;
                out.compare('=', true, &o)?;
            } else if self.is("=~")? {
                let p = self.must("regular_expression", Self::pattern)?;
                self.matches(&mut out, p, false)?;
            } else if self.is("!~")? {
                let p = self.must("regular_expression", Self::pattern)?;
                self.matches(&mut out, p, true)?;
            } else {
                return Ok(Some(out));
            }
        }
    }
    fn matches(&self, e: &mut Expr, p: Span, not: bool) -> Out<()> {
        match &e.v {
            Val::Empty => {}
            Val::Text(t) => match Regex::is(&self.s[p.from + 1..p.to - 1], t) {
                Ok(is) => e.v = Val::Bool(is != not),
                Err(why) => return say(p, &format!("Regular expression compilation failed: {why}")),
            },
            _ => return say(e.at, "Left hand side of a regex match must be a string."),
        }
        Ok(())
    }
    fn relation(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.sum()? else { return Ok(None) };
        loop {
            let (op, not) = if self.is("<=")? {
                ('>', true)
            } else if self.is(">=")? {
                ('<', true)
            } else if self.is("<")? {
                ('<', false)
            } else if self.is(">")? {
                ('>', false)
            } else {
                return Ok(Some(out));
            };
            let o = self.must("additive_expression", Self::sum)?;
            out.compare(op, not, &o)?;
        }
    }
    fn sum(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.product()? else { return Ok(None) };
        loop {
            let op = if self.is("+")? {
                '+'
            } else if self.is("-")? {
                '-'
            } else {
                return Ok(Some(out));
            };
            let o = self.must("multiplicative_expression", Self::product)?;
            out.change(op, &o)?;
        }
    }
    fn product(&mut self) -> Maybe<Expr> {
        let Some(mut out) = self.unary()? else { return Ok(None) };
        loop {
            let op = if self.is("*")? {
                '*'
            } else if self.is("/")? {
                '/'
            } else if self.is("%")? {
                '%'
            } else {
                return Ok(Some(out));
            };
            let o = self.must("unary_expression", Self::unary)?;
            out.change(op, &o)?;
        }
    }
    fn needs_unary(&mut self) -> Out<Expr> {
        self.must("unary_expression", Self::unary)
    }
    fn needs_conditional(&mut self) -> Out<Expr> {
        self.must("conditional_expression", Self::conditional)
    }

    fn unary(&mut self) -> Maybe<Expr> {
        let start = self.at;
        let from = self.here()?;
        if let Some(v) = self.variable()? {
            return self.value(&v).map(Some);
        }
        let mut made: Option<Val> = None;
        if self.is("(")? {
            made = Some(self.needs_conditional()?.v);
            self.need(")")?;
        } else if self.is("-")? {
            let e = self.needs_unary()?;
            let v = match e.v {
                Val::Empty => Val::Empty,
                Val::Int(v) => Val::Int(v.wrapping_neg()),
                Val::Num(v) => Val::Num(-v),
                _ => return say(e.at, "Cannot apply unary minus operator."),
            };
            return Ok(Some(Expr { v, at: Span { from, to: e.at.to } }));
        } else if self.is("+")? {
            made = Some(self.needs_unary()?.v);
        } else if self.word("not")? || self.is("!")? {
            let e = self.needs_unary()?;
            made = Some(match e.v {
                Val::Empty => Val::Empty,
                Val::Bool(v) => Val::Bool(!v),
                _ => return say(e.at, "Cannot apply a not operator."),
            });
        } else if self.word("min")? {
            return self.two(from, |a, b| if b < a { b } else { a }).map(Some);
        } else if self.word("max")? {
            return self.two(from, |a, b| if a < b { b } else { a }).map(Some);
        } else if self.word("random")? {
            let (mut a, b) = self.pair()?;
            self.need(")")?;
            if !self.skipping() {
                self.random(&mut a, &b)?;
            }
            return Ok(Some(a));
        } else if self.word("digits")? {
            return self.digits(false).map(Some);
        } else if self.word("zdigits")? {
            return self.digits(true).map(Some);
        } else if self.word("int")? {
            return self.rounded(from, "Cannot convert to integer.", |v| v).map(Some);
        } else if self.word("round")? {
            return self.rounded(from, "Cannot round a non-numeric value.", f64::round).map(Some);
        } else if self.word("is_nil")? {
            return self.about(Self::is_nil).map(Some);
        } else if self.word("one_of")? {
            self.need("(")?;
            let e = self.one_of()?;
            self.need(")")?;
            return Ok(Some(e));
        } else if self.word("empty")? {
            return self.about(|r, v| r.count(v, "empty").map(|n| Val::Bool(n == 0))).map(Some);
        } else if self.word("size")? {
            return self.about(|r, v| r.count(v, "size").map(|n| Val::Int(n as i32))).map(Some);
        } else if self.word("interpolate_table")? {
            self.need("(")?;
            let e = self.table()?;
            self.need(")")?;
            return Ok(Some(e));
        } else if let Some(v) = self.number()? {
            made = Some(v);
        } else if self.word("true")? {
            made = Some(Val::Bool(true));
        } else if self.word("false")? {
            made = Some(Val::Bool(false));
        } else if let Some(at) = self.quoted('"')? {
            let v = if self.skipping() { Val::Empty } else { Val::Text(self.unquoted(at)?) };
            return Ok(Some(Expr { v, at }));
        }
        let Some(v) = made else {
            self.at = start;
            return Ok(None);
        };
        let to = self.here()?;
        Ok(Some(Expr { v: if self.skipping() { Val::Empty } else { v }, at: Span { from, to } }))
    }
    /// With a dot or an exponent, or else a whole one
    fn number(&mut self) -> Maybe<Val> {
        self.blank()?;
        let r = self.rest();
        let digits = |at: usize| r[at.min(r.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        let whole = digits(0);
        let mut n = whole;
        let mut exact = true;
        if r.get(n) == Some(&b'.') && (whole > 0 || digits(n + 1) > 0) {
            n += 1 + digits(n + 1);
            exact = false;
        } else if whole == 0 {
            return Ok(None);
        }
        if matches!(r.get(n), Some(b'e' | b'E')) {
            let sign = matches!(r.get(n + 1), Some(b'+' | b'-')) as usize;
            let power = digits(n + 1 + sign);
            if power > 0 {
                n += 1 + sign + power;
                exact = false;
            }
        }
        let s = &self.s[self.at..self.at + n];
        let v = if exact { s.parse().map(Val::Int).ok() } else { s.parse().map(Val::Num).ok() };
        self.at += if v.is_some() { n } else { 0 };
        Ok(v)
    }
    /// A text in quotes, or a pattern between slashes, with those
    fn quoted(&mut self, by: char) -> Maybe<Span> {
        let from = self.here()?;
        if !self.s[from..].starts_with(by) {
            return Ok(None);
        }
        let mut all = self.s[from + 1..].char_indices();
        while let Some((i, c)) = all.next() {
            if c == by {
                let to = from + 1 + i + 1;
                self.at = to;
                return Ok(Some(Span { from, to }));
            }
            if c == '\\' {
                all.next();
            }
        }
        self.at = self.s.len();
        self.expected("literal-char")
    }
    fn pattern(&mut self) -> Maybe<Span> {
        self.quoted('/')
    }
    fn unquoted(&self, at: Span) -> Out<String> {
        let mut out = String::new();
        let mut all = self.s[at.from + 1..at.to - 1].char_indices();
        while let Some((i, c)) = all.next() {
            out.push(match c {
                '\\' => match all.next().map(|c| c.1) {
                    Some('r') => '\r',
                    Some('n') => '\n',
                    Some(c @ ('"' | '\\')) => c,
                    _ => {
                        let from = at.from + 1 + i;
                        return say(Span { from, to: from + 2 }, "Invalid escape sequence");
                    }
                },
                c => c,
            });
        }
        Ok(out)
    }
    fn pair(&mut self) -> Out<(Expr, Expr)> {
        self.need("(")?;
        let a = self.needs_conditional()?;
        self.need(",")?;
        Ok((a, self.needs_conditional()?))
    }
    fn two(&mut self, _from: usize, pick: fn(f64, f64) -> f64) -> Out<Expr> {
        let (mut a, b) = self.pair()?;
        self.need(")")?;
        if a.v != Val::Empty {
            a.numeric("Not a numeric type.")?;
            b.numeric("Not a numeric type.")?;
            let v = pick(a.num(), b.num());
            a.v = if matches!((&a.v, &b.v), (Val::Int(_), Val::Int(_))) { Val::Int(v as i32) } else { Val::Num(v) };
        }
        Ok(a)
    }
    /// The original's numbers are others each time, too.
    fn random(&mut self, a: &mut Expr, b: &Expr) -> Out<()> {
        let Some(state) = &mut self.words.random else {
            return say(over(a.at, b.at), "Random number generator not available in this context.");
        };
        a.numeric("Not a numeric type.")?;
        b.numeric("Not a numeric type.")?;
        **state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = **state;
        x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        a.v = if let (Val::Int(low), Val::Int(high)) = (&a.v, &b.v) {
            let count = (*high as i64 - *low as i64 + 1).max(1) as u64;
            Val::Int((*low as i64 + (x % count) as i64) as i32)
        } else {
            Val::Num(a.num() + (b.num() - a.num()) * ((x >> 11) as f64 / (1u64 << 53) as f64))
        };
        Ok(())
    }
    fn digits(&mut self, zeros: bool) -> Out<Expr> {
        let (mut a, b) = self.pair()?;
        let third = if self.is(")")? {
            None
        } else if self.is(",")? {
            let e = self.needs_conditional()?;
            self.need(")")?;
            Some(e)
        } else {
            return self.expected("optional_parameter");
        };
        if a.v == Val::Empty {
            return Ok(a);
        }
        a.numeric("Not a numeric type.")?;
        let Val::Int(wide) = b.v else { return say(b.at, "digits: second parameter must be integer") };
        let wide = wide.clamp(0, 64) as usize;
        let text = match third {
            None => {
                let v = if let Val::Int(v) = a.v { v } else { whole32(a.num().round()) };
                if zeros {
                    format!("{v:0wide$}")
                } else {
                    format!("{v:wide$}")
                }
            }
            Some(Expr { v: Val::Int(n), .. }) => {
                let (n, v) = (n.clamp(0, 64) as usize, a.num());
                if zeros {
                    format!("{v:0wide$.n$}")
                } else {
                    format!("{v:wide$.n$}")
                }
            }
            Some(e) => return say(e.at, "digits: third parameter must be integer"),
        };
        a.v = Val::Text(text);
        Ok(a)
    }
    fn rounded(&mut self, from: usize, why: &str, f: fn(f64) -> f64) -> Out<Expr> {
        self.need("(")?;
        let e = self.needs_conditional()?;
        self.need(")")?;
        let v = match e.v {
            Val::Empty => Val::Empty,
            Val::Int(v) => Val::Int(v),
            Val::Num(v) => Val::Int(whole32(f(v))),
            _ => return say(e.at, why),
        };
        Ok(Expr { v, at: Span { from, to: e.at.to } })
    }
    /// Something about a variable, and not its value
    fn about(&mut self, f: impl FnOnce(&Self, &Var) -> Out<Val>) -> Out<Expr> {
        self.need("(")?;
        let var = self.must("variable reference", Self::variable)?;
        self.need(")")?;
        let v = if self.skipping() { Val::Empty } else { f(self, &var)? };
        Ok(Expr { v, at: var.at })
    }
    fn is_nil(&self, v: &Var) -> Out<Val> {
        let Some(f) = self.look(v) else { return Ok(Val::Empty) };
        if !f.many {
            return Ok(Val::Bool(f.value.is_nil(0)));
        }
        let Some(i) = v.index else { return say(v.at, "Referencing a vector variable when scalar is expected") };
        if f.value.len() == 0 {
            return say(v.at, "Indexing an empty vector variable");
        }
        Ok(Val::Bool(f.value.is_nil(i)))
    }
    fn count(&self, v: &Var, what: &str) -> Out<usize> {
        match self.look(v) {
            Some(f) if f.many && v.index.is_none() => Ok(f.value.len()),
            _ => say(v.at, &format!("parameter of {what}() is not a vector variable")),
        }
    }
    fn one_of(&mut self) -> Out<Expr> {
        const NO_TEXT: &str = "one_of(): First parameter (the string to match against) has to be a string value";
        let what = self.must("one_of", Self::unary)?;
        let mut out = Expr { v: Val::Bool(false), at: what.at };
        if !self.is(",")? {
            return Ok(out);
        }
        loop {
            let done = out.v == Val::Bool(true);
            let start = self.at;
            let test = |e: &Expr, by_pattern: bool| -> Out<bool> {
                let Val::Text(t) = &what.v else { return say(what.at, NO_TEXT) };
                let Val::Text(p) = &e.v else {
                    return say(what.at, "one_of(): Pattern has to be a string value");
                };
                if !by_pattern {
                    return Ok(t == p);
                }
                Regex::is(p, t).or_else(|_| say(e.at, "Regular expression compilation failed"))
            };
            if let Some(e) = self.unary()? {
                if !done && what.v != Val::Empty {
                    out.v = Val::Bool(test(&e, false)?);
                }
            } else if self.is("~")? {
                let e = self.needs_unary()?;
                if !done && what.v != Val::Empty {
                    out.v = Val::Bool(test(&e, true)?);
                }
            } else if let Some(p) = self.pattern()? {
                if !done && what.v != Val::Empty {
                    let mut e = what.clone();
                    if !matches!(e.v, Val::Text(_)) {
                        return say(what.at, NO_TEXT);
                    }
                    self.matches(&mut e, p, false)?;
                    out.v = e.v;
                }
            } else {
                self.at = start;
                return Ok(out);
            }
            if what.v == Val::Empty {
                out.v = Val::Empty;
            }
            self.is(",")?;
        }
    }
    fn table(&mut self) -> Out<Expr> {
        let x = self.needs_unary()?;
        self.need(",")?;
        if x.v != Val::Empty {
            x.numeric("Interpolation value must be a number.")?;
        }
        let mut all: Vec<(f64, Span, f64)> = vec![];
        while self.is("(")? {
            let a = self.needs_unary()?;
            self.need(",")?;
            let b = self.needs_unary()?;
            self.need(")")?;
            if a.v != Val::Empty {
                a.numeric("X value of a table point must be a number.")?;
                b.numeric("Y value of a table point must be a number.")?;
                all.push((a.num(), a.at, b.num()));
            }
            self.is(",")?;
        }
        let mut out = Expr { v: Val::Empty, at: x.at };
        if x.v == Val::Empty {
            return Ok(out);
        }
        let v = x.num();
        let mut made = None;
        for w in all.windows(2) {
            let ((x0, from, y0), (x1, to, y1)) = (w[0], w[1]);
            if x0 > x1 {
                return Err(Wrong { at: over(from, to), why: "X coordinates of the table must be increasing".into() });
            }
            if made.is_none() && v >= x0 && v <= x1 {
                let t = (v - x0) / (x1 - x0);
                made = Some(if v == x0 {
                    y0
                } else if v == x1 {
                    y1
                } else if (x0 - x1).abs() < EPSILON {
                    0.5 * (y0 + y1)
                } else {
                    (1.0 - t) * y0 + t * y1
                });
            }
        }
        if let (None, Some(first), Some(last)) = (made, all.first(), all.last()) {
            if v > first.0 - EPSILON && v < first.0 {
                made = Some(first.2);
            } else if v > last.0 && v < last.0 + EPSILON {
                made = Some(last.2);
            }
        }
        let Some(y) = made else { return say(x.at, "Interpolation value is outside the table range") };
        out.v = Val::Num(y);
        Ok(out)
    }

    /// `variable_reference`
    fn variable(&mut self) -> Maybe<Var> {
        let Some((name, at)) = self.identifier()? else { return Ok(None) };
        let mut out = Var { name, index: None, at, place: None, many: false };
        if !self.skipping() {
            let found = self.words.find(&out.name).or_else(|| self.words.changeable(&self.local, &out.name));
            let Some(f) = found else { return say(at, "Not a variable name") };
            (out.place, out.many) = (Some(f.at), f.many);
        }
        if self.is("[")? {
            let e = self.must("additive_expression", Self::sum)?;
            let index = match e.v {
                Val::Empty => 0,
                Val::Int(v) => v,
                _ => return say(e.at, "Non-integer index is not allowed to address a vector variable."),
            };
            self.need("]")?;
            let to = self.here()?;
            if !self.skipping() {
                if !out.many {
                    return say(out.at, "Cannot index a scalar variable");
                }
                let Ok(index) = usize::try_from(index) else {
                    return say(out.at, "Referencing a vector variable with a negative index");
                };
                out.index = Some(index);
            }
            out.at.to = to;
        } else {
            self.blank()?;
        }
        Ok(Some(out))
    }
    fn look(&self, v: &Var) -> Option<Found<'_>> {
        match v.place? {
            Where::Fixed => self.words.find(&v.name),
            _ => self.words.changeable(&self.local, &v.name),
        }
    }
    /// `variable_value`
    fn value(&self, var: &Var) -> Out<Expr> {
        let at = var.at;
        let Some(f) = self.look(var) else { return Ok(Expr { v: Val::Empty, at }) };
        let mut i = 0;
        if f.many {
            let Some(index) = var.index else {
                return say(at, "Referencing a vector variable when scalar is expected");
            };
            if f.value.len() == 0 {
                return say(at, "Indexing an empty vector variable");
            }
            i = if index < f.value.len() { index } else { 0 };
            if f.value.is_nil(i) {
                return say(at, "Trying to reference an undefined (nil) element of vector of optional values");
            }
            if matches!(f.kind, Type::Enum | Type::Share) {
                return say(at, "Unsupported vector variable type");
            }
        } else if f.value.is_nil(0) {
            return say(at, "Trying to reference an undefined (nil) optional variable");
        }
        let v = match f.value {
            Value::Nums(l) => Val::Num(l[i]),
            Value::Ints(l) if f.kind == Type::Int => Val::Int(l[i]),
            Value::Ints(_) => Val::Text(f.write()),
            Value::Flags(l) => Val::Bool(l[i] != 0),
            Value::Texts(l) => Val::Text(l[i].clone()),
            Value::Points(l) if f.many => Val::Text(format!("[{}, {}]", general(l[i][0]), general(l[i][1]))),
            Value::Points(_) => Val::Text(f.write()),
            Value::Shares(l) => Val::Num(self.words.whole(&var.name, l[0], at)?),
        };
        Ok(Expr { v, at })
    }

    fn slot(&mut self, v: &Var) -> Option<&mut Opt> {
        let words = &mut self.words;
        match v.place? {
            Where::Fixed => None,
            Where::Out => words.out.as_mut()?.get_mut(&v.name),
            Where::Global => words.global.as_mut()?.get_mut(&v.name),
            Where::Local => self.local.get_mut(&v.name),
        }
    }
    fn writable(&self, v: &Var) -> Out<()> {
        if v.place == Some(Where::Fixed) {
            return say(v.at, "Cannot modify a read-only variable");
        }
        Ok(())
    }
    /// What can be given to a variable, whatever can: `= (1, 2)`, `= other`, `= 1 + 2`, `= repeat(3, 1)`. Where it can be the whole of
    /// another variable, `whole` says.
    fn assigned(
        &mut self,
        whole: impl Fn(&Self) -> bool,
        mut to: impl FnMut(&mut Self, Given) -> Out<bool>,
    ) -> Out<()> {
        if self.is("(")? {
            let mut list = vec![];
            if !self.is(")")? {
                let mut tag = "alternative";
                self.blank()?;
                loop {
                    let e = self.must(tag, Self::conditional)?;
                    tag = "conditional_expression";
                    if e.v != Val::Empty {
                        list.push(e);
                    }
                    if !self.is(",")? {
                        break;
                    }
                }
                self.need(")")?;
            }
            to(self, Given::List(list))?;
            return Ok(());
        }
        if whole(self) {
            let start = self.at;
            if let Some(v) = self.variable()? {
                if to(self, Given::Same(v))? {
                    return Ok(());
                }
                self.at = start;
            }
        }
        if let Some(e) = self.conditional()? {
            to(self, Given::One(e))?;
            return Ok(());
        }
        if self.word("repeat")? {
            self.need("(")?;
            let count = self.must("additive_expression", Self::sum)?;
            self.need(",")?;
            let e = self.needs_conditional()?;
            self.need(")")?;
            to(self, Given::Repeat(count, e))?;
            return Ok(());
        }
        self.expected("alternative")
    }
    fn assignment(&mut self) -> Out<bool> {
        let start = self.at;
        let Some(v) = self.variable()? else { return Ok(false) };
        if !self.is("=")? {
            self.at = start;
            return Ok(false);
        }
        let whole = v.place.is_some() && v.index.is_none() && v.many;
        self.assigned(|_| whole, |r, given| if r.skipping() { Ok(true) } else { r.assign(&v, given).map(|()| true) })?;
        Ok(true)
    }
    fn assign(&mut self, v: &Var, given: Given) -> Out<()> {
        self.writable(v)?;
        match given {
            Given::One(e) => self.assign_one(v, &e),
            Given::List(l) => {
                if !v.many {
                    return match &l[..] {
                        [one] => self.assign_one(v, one),
                        _ => say(v.at, "Cannot assign a vector value to a scalar variable."),
                    };
                }
                let kind = self.slot(v).map_or(Type::Float, |o| o.kind);
                let made = list(kind, &l)?;
                if let Some(o) = self.slot(v) {
                    o.value = made;
                }
                Ok(())
            }
            Given::Repeat(count, e) => {
                if !v.many {
                    return say(e.at, "Cannot assign a vector value to a scalar variable.");
                }
                let count = many(&count)?;
                let kind = self.slot(v).map_or(Type::Float, |o| o.kind);
                let made = repeated(kind, count, &e)?;
                if let Some(o) = self.slot(v) {
                    o.value = made;
                }
                Ok(())
            }
            Given::Same(from) => {
                let Some(f) = self.look(&from).filter(|f| f.many && from.index.is_none()) else {
                    return say(v.at, "Cannot assign scalar to a vector");
                };
                if (0..f.value.len()).any(|i| f.value.is_nil(i)) {
                    return say(
                        from.at,
                        "Some elements of the right hand side vector variable of optional values are undefined (nil)",
                    );
                }
                let (kind, value) = (f.kind, f.value.clone());
                let Some(o) = self.slot(v) else { return Ok(()) };
                if o.kind != kind {
                    let what = match o.kind {
                        Type::Float => "a float",
                        Type::Int => "an int",
                        Type::Text => "a string",
                        Type::Bool => "a bool",
                        _ => return say(v.at, "Left hand side / right hand side vectors are not compatible."),
                    };
                    return say(v.at, &format!("Left hand side is {what} vector, while the right hand side is not."));
                }
                o.value = value;
                Ok(())
            }
        }
    }
    fn assign_one(&mut self, v: &Var, e: &Expr) -> Out<()> {
        self.writable(v)?;
        let Some(o) = self.slot(v) else { return Ok(()) };
        let mut i = 0;
        if o.many {
            let Some(index) = v.index else {
                return say(v.at, "Referencing an output vector variable when scalar is expected");
            };
            if o.value.len() == 0 {
                return say(v.at, "Indexing an empty vector variable");
            }
            if index >= o.value.len() {
                return say(v.at, "Index out of range");
            }
            i = index;
        }
        match &mut o.value {
            Value::Texts(l) => l[i] = e.text(),
            Value::Flags(l) => match e.v {
                Val::Bool(v) => l[i] = v as u8,
                _ => return say(e.at, "Right side is not a boolean expression"),
            },
            Value::Nums(l) => {
                e.numeric("Right side is not a numeric expression")?;
                l[i] = e.num();
            }
            Value::Ints(l) if o.kind == Type::Int => {
                e.numeric("Right side is not a numeric expression")?;
                l[i] = e.int();
            }
            _ => return say(v.at, "Unsupported output scalar variable type"),
        }
        Ok(())
    }
    fn new_variable(&mut self) -> Out<bool> {
        let global = if self.word("local")? {
            false
        } else if self.word("global")? {
            true
        } else {
            return Ok(false);
        };
        let (name, at) = self.must("identifier", Self::identifier)?;
        let mut old: Option<(Type, bool)> = None;
        if !self.skipping() {
            if self.words.find(&name).is_some() {
                return say(at, "Symbol is already defined in read-only system dictionary");
            }
            if self.words.out.as_ref().is_some_and(|o| o.contains_key(&name)) {
                return say(at, "Symbol is already defined as system output variable");
            }
            let there = |all: &Named| all.get(&name).map(|o| (o.kind, o.many));
            let before = self.words.global.as_ref().and_then(|g| there(g));
            if global {
                if self.words.global.is_none() {
                    return say(at, "Global variables are not available in this context");
                }
                if self.local.contains_key(&name) {
                    return say(at, "Variable name already defined in local scope");
                }
                old = before;
            } else {
                if before.is_some() {
                    return say(at, "Variable name already defined in global scope");
                }
                old = there(&self.local);
            }
        }
        self.need("=")?;
        let place = Some(if global { Where::Global } else { Where::Local });
        let var = Var { name, index: None, at, place, many: old.is_some_and(|o| o.1) };
        let whole = old.is_none_or(|o| o.1);
        self.assigned(
            |_| whole,
            |r, given| {
                if r.skipping() {
                    return Ok(true);
                }
                if old.is_some() {
                    match &given {
                        Given::One(e) if var.many => {
                            return say(e.at, "Cannot assign a scalar value to a vector variable.");
                        }
                        _ => return r.assign(&var, given).map(|()| true),
                    }
                }
                let Some(o) = r.made(&var, given)? else { return Ok(false) };
                match (&mut r.words.global, global) {
                    (Some(g), true) => g.insert(var.name.clone(), o),
                    _ => r.local.insert(var.name.clone(), o),
                };
                Ok(true)
            },
        )?;
        Ok(true)
    }
    /// A new variable. None: it is no list, so there is more to it.
    fn made(&self, var: &Var, given: Given) -> Maybe<Opt> {
        let kind = |e: &Expr| match e.v {
            Val::Bool(_) => Type::Bool,
            Val::Num(_) => Type::Float,
            Val::Text(_) => Type::Text,
            _ => Type::Int,
        };
        let (kind, value) = match given {
            Given::One(e) => {
                let kind = kind(&e);
                return Ok(Some(Opt { kind, many: false, value: list(kind, &[e])? }));
            }
            Given::Repeat(count, e) => (kind(&e), repeated(kind(&e), many(&count)?, &e)?),
            Given::List(l) => {
                let (Some(first), Some(last)) = (l.first(), l.last()) else {
                    return say(var.at, "Cannot create vector variable from an empty initializer list, because its type cannot be deduced.");
                };
                let any = |k: Type| l.iter().any(|e| kind(e) == k);
                let kind = if any(Type::Text) {
                    Type::Text
                } else if any(Type::Bool) {
                    if any(Type::Float) || any(Type::Int) {
                        return say(
                            over(first.at, last.at),
                            "Right side is not valid: Mixing numeric and boolean types.",
                        );
                    }
                    Type::Bool
                } else if any(Type::Float) {
                    Type::Float
                } else {
                    Type::Int
                };
                (kind, list(kind, &l)?)
            }
            Given::Same(from) => {
                let Some(f) = self.look(&from).filter(|f| f.many && from.index.is_none()) else { return Ok(None) };
                if (0..f.value.len()).any(|i| f.value.is_nil(i)) {
                    return say(
                        from.at,
                        "Some elements of the right hand side vector variable of optional values are undefined (nil)",
                    );
                }
                let kind = match f.kind {
                    Type::Float | Type::Percent => Type::Float,
                    k @ (Type::Int | Type::Text | Type::Bool) => k,
                    _ => return say(from.at, "Duplicating this type of vector variable is not supported"),
                };
                (kind, f.value.clone())
            }
        };
        Ok(Some(Opt { kind, many: true, value }))
    }
}
enum Given {
    One(Expr),
    List(Vec<Expr>),
    /// All of another list
    Same(Var),
    Repeat(Expr, Expr),
}
fn many(e: &Expr) -> Out<usize> {
    match e.v {
        Val::Int(n) => usize::try_from(n).or_else(|_| say(e.at, "Negative number of elements specified.")),
        _ => say(e.at, "Expected number of elements to fill a vector with."),
    }
}
fn repeated(kind: Type, count: usize, e: &Expr) -> Out<Value> {
    let one = list(kind, std::slice::from_ref(e))?;
    Ok(match one {
        Value::Nums(l) => Value::Nums(l.repeat(count)),
        Value::Ints(l) => Value::Ints(l.repeat(count)),
        Value::Texts(l) => Value::Texts(vec![l[0].clone(); count]),
        Value::Flags(l) => Value::Flags(l.repeat(count)),
        other => other,
    })
}
fn list(kind: Type, l: &[Expr]) -> Out<Value> {
    let numeric = || l.iter().try_for_each(|e| e.numeric("Right side is not a numeric expression"));
    Ok(match kind {
        Type::Text => Value::Texts(l.iter().map(Expr::text).collect()),
        Type::Bool => {
            let one = |e: &Expr| match e.v {
                Val::Bool(v) => Ok(v as u8),
                _ => say(e.at, "Right side is not a boolean expression"),
            };
            Value::Flags(l.iter().map(one).collect::<Out<_>>()?)
        }
        Type::Int => {
            numeric()?;
            Value::Ints(l.iter().map(Expr::int).collect())
        }
        _ => {
            numeric()?;
            Value::Nums(l.iter().map(Expr::num).collect())
        }
    })
}

impl Words<'_> {
    fn find(&self, key: &str) -> Option<Found<'_>> {
        fn named<'b>(all: Option<&'b Named>, key: &str) -> Option<Found<'b>> {
            let o = all?.get(key)?;
            let def = def(key).filter(|d| d.kind == Type::Enum && o.kind == Type::Enum);
            Some(Found { kind: o.kind, many: o.many, value: &o.value, def, at: Where::Fixed })
        }
        named(self.given, key).or_else(|| named(self.known, key)).or_else(|| {
            let (value, d) = (self.settings.get(key)?, def(key)?);
            Some(Found { kind: d.kind, many: d.many, value, def: Some(d), at: Where::Fixed })
        })
    }
    /// `resolve_output_symbol`
    fn changeable<'b>(&'b self, local: &'b Named, key: &str) -> Option<Found<'b>> {
        let named = |all: &'b Named, at: Where| {
            all.get(key).map(|o| Found { kind: o.kind, many: o.many, value: &o.value, def: None, at })
        };
        let out = self.out.as_deref().and_then(|o| named(o, Where::Out));
        out.or_else(|| self.global.as_deref().and_then(|g| named(g, Where::Global)))
            .or_else(|| named(local, Where::Local))
    }
    /// A share as a number. Widths of lines depend on more than others.
    fn whole(&self, key: &str, own: Share, at: Span) -> Out<f64> {
        if key.ends_with("extrusion_width") {
            return self.width(key, own, at);
        }
        if !own.percent {
            return Ok(own.value);
        }
        let mut v = own.value * 0.01;
        let mut key = key;
        loop {
            let over = def(key).map_or("", |d| &d.over[..]);
            let Some(f) = self.find(over) else {
                return say(at, "FloatOrPercent variable failed to resolve the \"ratio_over\" dependencies");
            };
            match f.value {
                Value::Shares(l) if over.ends_with("extrusion_width") => return Ok(v * self.width(over, l[0], at)?),
                Value::Nums(l) if f.kind == Type::Float => return Ok(v * l[0]),
                Value::Shares(l) => {
                    v *= l[0].value;
                    if !l[0].percent {
                        return Ok(v);
                    }
                    v *= 0.01;
                }
                _ => {}
            }
            key = over;
        }
    }
    /// `Flow::extrusion_width`
    fn width(&self, key: &str, mut w: Share, at: Span) -> Out<f64> {
        let missing = |what: &str| {
            say(at, &format!("Cannot calculate extrusion width for {key}: Variable \"{what}\" not accessible."))
        };
        let mut first = key.starts_with("first_layer_");
        if w.value == 0.0 {
            match self.find("extrusion_width").map(|f| f.value) {
                Some(Value::Shares(l)) => w = l[0],
                _ => return missing("extrusion_width"),
            }
            first = false;
        }
        if w.percent {
            let height = if first { "first_layer_height" } else { "layer_height" };
            return match self.find(height).map(|f| f.value) {
                Some(Value::Nums(l)) => Ok(w.of(l[0])),
                Some(Value::Shares(l)) => Ok(w.of(l[0].value)),
                _ => missing(height),
            };
        }
        if w.value != 0.0 {
            return Ok(w.value);
        }
        let Some(Value::Nums(l)) = self.find("nozzle_diameter").map(|f| f.value) else {
            return missing("nozzle_diameter");
        };
        let nozzle = l.get(self.nozzle).or(l.first()).copied().unwrap_or(0.0) as f32;
        let thin = ["support_material_extrusion_width", "top_infill_extrusion_width"].contains(&key);
        Ok(if thin { nozzle } else { 1.125 * nozzle } as f64)
    }
}

const MEANINGS: [(&str, &str); 13] = [
    ("eoi", "Unknown syntax error"),
    ("legacy_variable_expansion", "Expecting a legacy variable expansion format"),
    ("identifier", "Expecting an identifier."),
    ("conditional_expression", "Expecting a conditional expression."),
    ("logical_or_expression", "Expecting a boolean expression."),
    ("logical_and_expression", "Expecting a boolean expression."),
    ("bool_expr_eval", "Expecting a boolean expression."),
    ("relational_expression", "Expecting an expression."),
    ("additive_expression", "Expecting an expression."),
    ("multiplicative_expression", "Expecting an expression."),
    ("unary_expression", "Expecting an expression."),
    ("optional_parameter", "Expecting a closing brace or an optional parameter."),
    ("regular_expression", "Expecting a regular expression."),
];
/// `process_error_message`
fn message(s: &str, w: &Wrong) -> String {
    let at = w.at.from.min(s.len());
    let line = s[..at].matches('\n').count() + 1;
    let from = s[..at].rfind('\n').map_or(0, |i| i + 1);
    let rest = &s[at..];
    let what = match (w.why.strip_prefix('*'), MEANINGS.iter().find(|m| m.0 == w.why)) {
        (Some(why), _) => format!(": {why}"),
        (_, Some(m)) => format!(". {}", m.1),
        _ => format!(". Expecting tag {}", w.why),
    };
    let shown = format!("{}{}", &s[from..at], &rest[..rest.find('\n').unwrap_or(rest.len())]);
    format!("Parsing error at line {line}{what}\n{shown}\n{}^\n", " ".repeat(at - from))
}
/// `PlaceholderParser::process`: what comes out of a code, or what is wrong with it
pub fn process(code: &str, words: Words) -> Result<String, String> {
    let mut r = Reader { s: code, at: 0, off: 0, words, local: Named::new() };
    let mut all = || {
        r.blank()?;
        let out = r.block_of_text()?;
        if r.at < code.len() {
            return r.expected("eoi");
        }
        Ok(out)
    };
    all().map_err(|w| message(code, &w))
}
/// `PlaceholderParser::evaluate_boolean_expression`
pub fn truth(code: &str, words: Words) -> Result<bool, String> {
    let mut r = Reader { s: code, at: 0, off: 0, words, local: Named::new() };
    let mut all = || {
        let e = r.must("start", Reader::conditional)?;
        r.blank()?;
        if r.at < code.len() {
            return r.expected("eoi");
        }
        match e.v {
            Val::Bool(v) => Ok(v),
            _ => say(e.at, "Not a boolean expression"),
        }
    };
    all().map_err(|w| message(code, &w))
}

/// Runs a code with what C++ packed, and says what differs from what it got.
pub fn compare(s: &mut Stream) -> Option<String> {
    let named = |s: &mut Stream| -> Named {
        let one = |s: &mut Stream| {
            let (key, kind) = (s.text(), s.size());
            let nums = s.list(|s| Share { value: s.f64(), percent: s.flag() });
            let texts = s.list(Stream::text);
            let ints = || nums.iter().map(|n| n.value as i32).collect();
            let plain = || nums.iter().map(|n| n.value).collect();
            let (kind, many) = (Type::numbered(kind), kind & 0x4000 != 0);
            let value = match kind {
                Type::Float | Type::Percent => Value::Nums(plain()),
                Type::Int | Type::Enum => Value::Ints(ints()),
                Type::Text => Value::Texts(texts),
                Type::Share => Value::Shares(nums),
                Type::Point | Type::Point3 => {
                    Value::Points(nums.chunks_exact(2).map(|p| [p[0].value, p[1].value]).collect())
                }
                Type::Bool => Value::Flags(nums.iter().map(|n| n.value as u8).collect()),
            };
            (key, Opt { kind, many, value })
        };
        s.list(one).into_iter().collect()
    };
    let (code, nozzle) = (s.text(), s.size());
    let (given, known, settings) = (named(s), named(s), Settings::unpack(s));
    let (mut out, mut global, mut random) = (named(s), named(s), 1);
    let words = Words {
        given: Some(&given),
        known: Some(&known),
        settings: &settings,
        out: Some(&mut out),
        global: Some(&mut global),
        nozzle,
        random: Some(&mut random),
    };
    let ours = process(&code, words);
    let theirs = if s.flag() { Ok(s.text()) } else { Err(s.text()) };
    let (their_out, their_global) = (named(s), named(s));
    if ours != theirs {
        return Some(format!("{ours:?} and not {theirs:?}"));
    }
    if ours.is_ok() && (out != their_out || global != their_global) {
        return Some(format!("{out:?} {global:?} and not {their_out:?} {their_global:?}"));
    }
    None
}
