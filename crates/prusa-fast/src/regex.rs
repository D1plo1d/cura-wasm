//! Regular expressions as Boost has them, with the syntax of Perl, and its replacement texts: users can give them for G-code.
//! Everything works on bytes. Recursion, `\X`, `(?|` and names of characters are refused.

use std::collections::HashMap;

type Bytes = [bool; 256];

#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    Line,
    LineEnd,
    Text,
    TextEnd,
    /// The end, or line ends in front of it
    SoftEnd,
    Word,
    NotWord,
    WordStart,
    WordEnd,
    /// Where the search began
    Search,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    Most,
    Least,
    /// As many as possible, and never fewer afterwards
    All,
}
#[derive(Clone, Debug)]
enum Node {
    Set(Box<Bytes>),
    At(At),
    Group(Option<usize>, Box<Node>),
    Row(Vec<Node>),
    Either(Vec<Node>),
    Repeat(Box<Node>, usize, usize, How),
    Again(usize, bool),
    Look {
        ahead: bool,
        not: bool,
        node: Box<Node>,
    },
    Atomic(Box<Node>),
    If(usize, Box<Node>, Box<Node>),
    /// What matched so far does not count
    Keep,
}
const NONE: usize = usize::MAX;

/// Lines end at these.
fn separator(c: u8) -> bool {
    matches!(c, b'\n' | b'\r' | 12)
}
fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
fn space(c: u8) -> bool {
    matches!(c, b' ' | 9..=13)
}
fn bytes(f: impl Fn(u8) -> bool) -> Bytes {
    std::array::from_fn(|k| f(k as u8))
}
fn class(name: &str, fold: bool) -> Option<Bytes> {
    Some(match name.to_ascii_lowercase().as_str() {
        "alnum" => bytes(|c| c.is_ascii_alphanumeric()),
        "alpha" => bytes(|c| c.is_ascii_alphabetic()),
        "l" | "lower" | "u" | "upper" if fold => bytes(|c| c.is_ascii_alphabetic()),
        "l" | "lower" => bytes(|c| c.is_ascii_lowercase()),
        "u" | "upper" => bytes(|c| c.is_ascii_uppercase()),
        "blank" => bytes(|c| space(c) && !separator(c)),
        "h" => bytes(|c| c == b' ' || c == b'\t'),
        "v" => bytes(|c| separator(c) || c == 11),
        "cntrl" => bytes(|c| c.is_ascii_control()),
        "d" | "digit" => bytes(|c| c.is_ascii_digit()),
        "graph" => bytes(|c| c.is_ascii_graphic()),
        "print" => bytes(|c| c.is_ascii_graphic() || c == b' '),
        "punct" => bytes(|c| c.is_ascii_punctuation()),
        "s" | "space" => bytes(space),
        "w" | "word" => bytes(word),
        "xdigit" => bytes(|c| c.is_ascii_hexdigit()),
        "unicode" => bytes(|_| false),
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct Flags {
    fold: bool,
    /// Whether a dot takes line ends, if the pattern says so
    dot: Option<bool>,
    lines: bool,
    spaced: bool,
}
struct Parser<'a> {
    s: &'a [u8],
    at: usize,
    groups: usize,
    names: HashMap<Vec<u8>, usize>,
    /// Whether a dot takes line ends
    dot: bool,
}
type Parsed<T> = Result<T, String>;
fn bad<T>(what: &str) -> Parsed<T> {
    Err(what.to_string())
}
impl Parser<'_> {
    fn now(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }
    fn eat(&mut self, what: &str) -> bool {
        let is = self.s[self.at..].starts_with(what.as_bytes());
        self.at += if is { what.len() } else { 0 };
        is
    }
    fn number(&mut self) -> Option<usize> {
        let from = self.at;
        let mut n = 0usize;
        while let Some(c @ b'0'..=b'9') = self.now() {
            n = n.saturating_mul(10).saturating_add((c - b'0') as usize);
            self.at += 1;
        }
        (self.at > from).then_some(n)
    }
    /// Up to a closing bracket or the end
    fn either(&mut self, f: &mut Flags) -> Parsed<Node> {
        let mut all = vec![self.row(f)?];
        while self.eat("|") {
            all.push(self.row(f)?);
        }
        Ok(if all.len() == 1 { all.remove(0) } else { Node::Either(all) })
    }
    fn dot(&self, f: &Flags) -> Node {
        let all = f.dot.unwrap_or(self.dot);
        Node::Set(Box::new(bytes(|c| all || !separator(c))))
    }
    fn one(&self, c: u8, f: &Flags) -> Node {
        Node::Set(Box::new(bytes(|k| k == c || f.fold && k.eq_ignore_ascii_case(&c))))
    }
    fn row(&mut self, f: &mut Flags) -> Parsed<Node> {
        let mut row = vec![];
        while let Some(c) = self.now() {
            if f.spaced && (space(c) || c == b'#') {
                self.at += if c == b'#' { self.s[self.at..].iter().take_while(|c| !separator(**c)).count() } else { 1 };
                continue;
            }
            let node = match c {
                b'|' | b')' => break,
                b'(' => {
                    self.at += 1;
                    match self.group(f)? {
                        Some(node) => node,
                        None => continue,
                    }
                }
                b'[' => {
                    self.at += 1;
                    Node::Set(Box::new(self.set(f)?))
                }
                b'.' => {
                    self.at += 1;
                    self.dot(f)
                }
                b'^' => {
                    self.at += 1;
                    Node::At(if f.lines { At::Line } else { At::Text })
                }
                b'$' => {
                    self.at += 1;
                    Node::At(if f.lines { At::LineEnd } else { At::TextEnd })
                }
                b'\\' => {
                    self.at += 1;
                    if self.eat("Q") {
                        while self.at < self.s.len() && !self.eat("\\E") {
                            let node = self.one(self.s[self.at], f);
                            self.at += 1;
                            row.push(node);
                        }
                        continue;
                    }
                    self.escape(f)?
                }
                b'*' | b'+' | b'?' => return bad("There is nothing that could be repeated"),
                _ => {
                    self.at += 1;
                    self.one(c, f)
                }
            };
            row.push(self.repeated(node, f)?);
        }
        Ok(if row.len() == 1 { row.remove(0) } else { Node::Row(row) })
    }
    fn repeated(&mut self, mut node: Node, f: &Flags) -> Parsed<Node> {
        loop {
            while f.spaced && self.now().is_some_and(space) {
                self.at += 1;
            }
            let (least, most) = match self.now() {
                Some(b'*') => (0, NONE),
                Some(b'+') => (1, NONE),
                Some(b'?') => (0, 1),
                Some(b'{') => {
                    let from = self.at;
                    self.at += 1;
                    let skip = |p: &mut Self| {
                        while p.now().is_some_and(space) {
                            p.at += 1
                        }
                    };
                    skip(self);
                    let least = self.number();
                    skip(self);
                    let more = self.eat(",");
                    skip(self);
                    let most = if more { self.number() } else { None };
                    skip(self);
                    match least.filter(|_| self.now() == Some(b'}')) {
                        Some(least) => (least, if more { most.unwrap_or(NONE) } else { least }),
                        None => {
                            // It is no repetition, but text.
                            self.at = from;
                            return Ok(node);
                        }
                    }
                }
                _ => return Ok(node),
            };
            if least > most {
                return bad("A repetition with the lower number behind the higher one");
            }
            if matches!(node, Node::At(_) | Node::Keep) {
                return bad("A place cannot be repeated");
            }
            self.at += 1;
            let how = if self.eat("?") {
                How::Least
            } else if self.eat("+") {
                How::All
            } else {
                How::Most
            };
            node = Node::Repeat(Box::new(node), least, most, how);
        }
    }
    fn close(&mut self) -> Parsed<()> {
        if self.eat(")") {
            Ok(())
        } else {
            bad("A bracket that is not closed")
        }
    }
    fn name(&mut self, end: u8) -> Parsed<Vec<u8>> {
        let from = self.at;
        while self.now().is_some_and(|c| c != end) {
            self.at += 1;
        }
        if self.now().is_none() || self.at == from {
            return bad("A name that does not end");
        }
        self.at += 1;
        Ok(self.s[from..self.at - 1].to_vec())
    }
    /// After an opening bracket. None: only something for what follows
    fn group(&mut self, f: &mut Flags) -> Parsed<Option<Node>> {
        let mut inside = *f;
        if !self.eat("?") {
            if self.now() == Some(b'*') {
                return bad("(* is not supported");
            }
            return self.numbered(None, inside).map(Some);
        }
        let look = |ahead: bool, not: bool, p: &mut Self, mut f: Flags| {
            let node = Box::new(p.either(&mut f)?);
            p.close()?;
            if !ahead && width(&node).is_none() {
                return bad("What is looked for in front has to have a length that is known");
            }
            Ok(Some(Node::Look { ahead, not, node }))
        };
        if self.eat("#") {
            self.name(b')')?;
            return Ok(None);
        }
        for (what, ahead, not) in [("=", true, false), ("!", true, true), ("<=", false, false), ("<!", false, true)] {
            if self.eat(what) {
                return look(ahead, not, self, inside);
            }
        }
        if self.eat(">") {
            let node = Box::new(self.either(&mut inside)?);
            self.close()?;
            return Ok(Some(Node::Atomic(node)));
        }
        for (what, end) in [("<", b'>'), ("'", b'\''), ("P<", b'>')] {
            if self.eat(what) {
                let name = self.name(end)?;
                return self.numbered(Some(name), inside).map(Some);
            }
        }
        if self.eat("(") {
            let k = if self.eat("<") {
                let name = self.name(b'>')?;
                self.names.get(&name).copied()
            } else if self.eat("'") {
                let name = self.name(b'\'')?;
                self.names.get(&name).copied()
            } else {
                self.number()
            };
            let Some(k) = k else { return bad("This condition is not supported") };
            self.close()?;
            let yes = self.row(&mut inside)?;
            let no = if self.eat("|") { self.row(&mut inside)? } else { Node::Row(vec![]) };
            self.close()?;
            return Ok(Some(Node::If(k, Box::new(yes), Box::new(no))));
        }
        let mut on = true;
        loop {
            let c = self.now();
            self.at += 1;
            match c {
                Some(b'-') => on = false,
                Some(b'^') => inside = Flags { fold: false, dot: Some(false), lines: false, spaced: false },
                Some(b'i') => inside.fold = on,
                Some(b's') => inside.dot = Some(on),
                Some(b'm') => inside.lines = on,
                Some(b'x') => inside.spaced = on,
                Some(b':') => {
                    let node = self.either(&mut inside)?;
                    self.close()?;
                    return Ok(Some(Node::Group(None, Box::new(node))));
                }
                Some(b')') => {
                    *f = inside;
                    return Ok(None);
                }
                _ => return bad("This kind of bracket is not supported"),
            }
        }
    }
    fn numbered(&mut self, name: Option<Vec<u8>>, mut f: Flags) -> Parsed<Node> {
        self.groups += 1;
        let k = self.groups;
        if let Some(name) = name {
            self.names.entry(name).or_insert(k);
        }
        let node = self.either(&mut f)?;
        self.close()?;
        Ok(Node::Group(Some(k), Box::new(node)))
    }
    /// A character after a backslash
    fn character(&mut self) -> Parsed<u8> {
        let Some(c) = self.now() else { return bad("A backslash at the end") };
        self.at += 1;
        let digits = |p: &mut Self, base: u32, most: usize| {
            let (mut n, from) = (None, p.at);
            while let Some(d) = p.now().and_then(|c| (c as char).to_digit(base)).filter(|_| p.at < from + most) {
                n = Some(n.unwrap_or(0u32).saturating_mul(base).saturating_add(d));
                p.at += 1;
            }
            n
        };
        Ok(match c {
            b'a' => 7,
            b'e' => 27,
            b'f' => 12,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 11,
            b'c' => {
                let c = self.now().ok_or("Nothing after \\c")?;
                self.at += 1;
                c % 32
            }
            b'x' => {
                let brace = self.eat("{");
                let n = digits(self, 16, if brace { 8 } else { 2 });
                if brace && !self.eat("}") {
                    return bad("\\x{ is not closed");
                }
                match n {
                    Some(n @ 0..=255) => n as u8,
                    _ => return bad("\\x with no byte after it"),
                }
            }
            b'0' => match digits(self, 8, 3).unwrap_or(0) {
                n @ 0..=255 => n as u8,
                _ => return bad("\\0 with a number that is too large"),
            },
            b'N' | b'X' => return bad("\\N and \\X are not supported"),
            c => c,
        })
    }
    fn escape(&mut self, f: &Flags) -> Parsed<Node> {
        let Some(c) = self.now() else { return bad("A backslash at the end") };
        if let b'd' | b'D' | b'h' | b'H' | b'l' | b'L' | b's' | b'S' | b'u' | b'U' | b'v' | b'V' | b'w' | b'W' = c {
            self.at += 1;
            let set = class(&(c as char).to_string(), f.fold).ok_or("No class")?;
            return Ok(Node::Set(Box::new(set.map(|b| b != c.is_ascii_uppercase()))));
        }
        let place = match c {
            b'b' => At::Word,
            b'B' => At::NotWord,
            b'<' => At::WordStart,
            b'>' => At::WordEnd,
            b'A' | b'`' => At::Text,
            b'z' | b'\'' => At::TextEnd,
            b'Z' => At::SoftEnd,
            b'G' => At::Search,
            _ => {
                return match c {
                    b'1'..=b'9' => {
                        // One digit, and no more
                        self.at += 1;
                        Ok(Node::Again((c - b'0') as usize, f.fold))
                    }
                    b'g' | b'k' => self.again(c, f),
                    b'K' => {
                        self.at += 1;
                        Ok(Node::Keep)
                    }
                    b'C' => {
                        self.at += 1;
                        Ok(self.dot(f))
                    }
                    b'R' => {
                        self.at += 1;
                        let set = |f: fn(u8) -> bool| Node::Set(Box::new(bytes(f)));
                        let two = Node::Row(vec![set(|c| c == b'\r'), set(|c| c == b'\n')]);
                        let all = Node::Either(vec![two, set(|c| matches!(c, 10..=13))]);
                        Ok(Node::Atomic(Box::new(all)))
                    }
                    b'p' | b'P' => {
                        self.at += 1;
                        let name = if self.eat("{") {
                            self.name(b'}')?
                        } else {
                            self.at += 1;
                            self.s.get(self.at - 1..self.at).ok_or("Nothing after \\p")?.to_vec()
                        };
                        let set = class(&String::from_utf8_lossy(&name), f.fold).ok_or("No such class")?;
                        Ok(Node::Set(Box::new(set.map(|b| b != (c == b'P')))))
                    }
                    _ => {
                        let c = self.character()?;
                        Ok(self.one(c, f))
                    }
                };
            }
        };
        self.at += 1;
        Ok(Node::At(place))
    }
    /// `\g{1}`, `\g-1`, `\k<name>`
    fn again(&mut self, c: u8, f: &Flags) -> Parsed<Node> {
        self.at += 1;
        let end = match self.now() {
            Some(b'{') => Some(b'}'),
            Some(b'<') => Some(b'>'),
            Some(b'\'') => Some(b'\''),
            _ if c == b'k' => return bad("\\k with no name"),
            _ => None,
        };
        self.at += end.is_some() as usize;
        let back = self.eat("-");
        let k = match (self.number(), end) {
            (Some(k), None) => Some(k),
            (Some(k), Some(end)) if self.now() == Some(end) => {
                self.at += 1;
                Some(k)
            }
            (None, Some(end)) => {
                let name = self.name(end)?;
                self.names.get(&name).copied()
            }
            _ => None,
        };
        match k.and_then(|k| if back { (self.groups + 1).checked_sub(k) } else { Some(k) }) {
            Some(k) if k > 0 => Ok(Node::Again(k, f.fold)),
            _ => bad("There is no such part"),
        }
    }
    fn set(&mut self, f: &Flags) -> Parsed<Bytes> {
        let not = self.eat("^");
        let mut all = [false; 256];
        let mut first = true;
        loop {
            let Some(c) = self.now() else { return bad("A [ that is not closed") };
            if c == b']' && !first {
                self.at += 1;
                break;
            }
            first = false;
            // A single one, or a whole class
            let low = if self.eat("[:") {
                let from = self.at;
                while self.at < self.s.len() && !self.s[self.at..].starts_with(b":]") {
                    self.at += 1;
                }
                let name = String::from_utf8_lossy(&self.s[from..self.at]).into_owned();
                if !self.eat(":]") {
                    return bad("A [: that is not closed");
                }
                let (name, not) = name.strip_prefix('^').map_or((name.as_str(), false), |n| (n, true));
                let set = class(name, f.fold).ok_or("No such class")?;
                (0..256).for_each(|k| all[k] |= set[k] != not);
                continue;
            } else if self.eat("[.") || self.eat("[=") {
                let end = [self.s[self.at - 1], b']'];
                let c = self.now().ok_or("A [ that is not closed")?;
                self.at += 1;
                if !self.s[self.at..].starts_with(&end) {
                    return bad("Names of characters are not supported");
                }
                self.at += 2;
                c
            } else if c == b'\\' {
                self.at += 1;
                match self.now() {
                    Some(c) if b"dDhHlLsSuUvVwW".contains(&c) => {
                        self.at += 1;
                        let set = class(&(c as char).to_string(), f.fold).ok_or("No class")?;
                        (0..256).for_each(|k| all[k] |= set[k] != c.is_ascii_uppercase());
                        continue;
                    }
                    _ => self.character()?,
                }
            } else {
                self.at += 1;
                c
            };
            let range = self.now() == Some(b'-') && self.s.get(self.at + 1).is_some_and(|c| *c != b']');
            let mut high = low;
            if range {
                self.at += 1;
                high = self.s[self.at];
                self.at += 1;
                if high == b'\\' {
                    high = self.character()?;
                } else if high == b'[' && matches!(self.now(), Some(b'.' | b'=' | b':')) {
                    return bad("This range is not supported");
                }
                if high < low {
                    return bad("A range with the lower end behind the higher one");
                }
            }
            (low..=high).for_each(|k| all[k as usize] = true);
        }
        Ok(bytes(|c| {
            let is = |c: u8| all[c as usize];
            (is(c) || f.fold && (is(c.to_ascii_lowercase()) || is(c.to_ascii_uppercase()))) != not
        }))
    }
}
/// How many bytes something always takes
fn width(n: &Node) -> Option<usize> {
    match n {
        Node::Set(_) => Some(1),
        Node::At(_) | Node::Look { .. } | Node::Keep => Some(0),
        Node::Group(_, n) | Node::Atomic(n) => width(n),
        Node::Row(all) => all.iter().try_fold(0, |sum, n| Some(sum + width(n)?)),
        Node::Either(all) => {
            let w = width(&all[0])?;
            all.iter().all(|n| width(n) == Some(w)).then_some(w)
        }
        Node::Repeat(n, a, b, _) => width(n).filter(|_| a == b).map(|w| w * a),
        Node::Again(..) => None,
        Node::If(_, a, b) => width(a).filter(|w| width(b) == Some(*w)),
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Set(usize),
    /// As many of a set as it says
    Run(usize, usize, usize, How),
    Split(usize, usize),
    Go(usize),
    Begin(usize),
    End(usize),
    At(At),
    Again(usize, bool),
    /// A part of its own, which ends with `Done`, and where it goes on
    Look {
        ahead: bool,
        not: bool,
        width: usize,
        next: usize,
    },
    Atomic(usize),
    If(usize, usize),
    Keep,
    /// A loop begins.
    Loop(usize),
    /// Another turn, or on to `next`: which loop, how many at least and at most, whether rather more
    Turn {
        k: usize,
        least: usize,
        most: usize,
        more: bool,
        next: usize,
    },
    /// One turn more
    Count(usize),
    Done,
}

pub struct Regex {
    steps: Vec<Step>,
    sets: Vec<Bytes>,
    groups: usize,
    loops: usize,
    names: HashMap<Vec<u8>, usize>,
    /// A run that comes first, and what can follow on it: see `Match::again`.
    leading: Option<(usize, Bytes, bool)>,
    /// What a match can begin with, if it has to begin with something
    first: Option<Bytes>,
}
/// Found parts: the whole and those in brackets
type Parts = Vec<Option<(usize, usize)>>;

impl Regex {
    /// `single`: a dot takes line ends too, and `^` and `$` are only the ends of the text.
    pub fn new(pattern: &[u8], fold: bool, single: bool) -> Parsed<Regex> {
        let mut p = Parser { s: pattern, at: 0, groups: 0, names: HashMap::new(), dot: single };
        let mut flags = Flags { fold, dot: None, lines: !single, spaced: false };
        let node = p.either(&mut flags)?;
        if p.at < pattern.len() {
            return bad("A ) with no (");
        }
        let mut r = Regex {
            steps: vec![],
            sets: vec![],
            groups: p.groups,
            loops: 0,
            names: p.names,
            leading: None,
            first: None,
        };
        if largest(&node) > r.groups {
            return bad("There is no such part");
        }
        r.add(&node)?;
        r.steps.push(Step::Done);
        let mut first = [false; 256];
        if begins(&node, &mut first) {
            r.first = Some(first);
        }
        if !r.steps.iter().any(|s| matches!(s, Step::Again(..))) {
            r.leading = r.leading_run().map(|pc| {
                let (mut after, mut seen) = ([false; 256], vec![false; r.steps.len()]);
                let end = r.starts(pc + 1, &mut after, &mut seen);
                (pc, after, end)
            });
        }
        Ok(r)
    }
    fn leading_run(&self) -> Option<usize> {
        let mut pc = 0;
        loop {
            pc = match self.steps[pc] {
                Step::Begin(_) | Step::End(_) | Step::Atomic(_) => pc + 1,
                Step::At(a) if a != At::SoftEnd => pc + 1,
                Step::Look { next, .. } => next,
                Step::Run(..) => return Some(pc),
                _ => return None,
            }
        }
    }
    /// What can come from a step on. True: also nothing.
    fn starts(&self, mut pc: usize, to: &mut Bytes, seen: &mut [bool]) -> bool {
        while !std::mem::replace(&mut seen[pc], true) {
            let mut add = |k: usize| (0..256).for_each(|c| to[c] |= self.sets[k][c]);
            pc = match self.steps[pc] {
                Step::Set(k) => {
                    add(k);
                    return false;
                }
                Step::Run(k, least, ..) => {
                    add(k);
                    if least > 0 {
                        return false;
                    }
                    pc + 1
                }
                Step::Split(a, b) => {
                    let end = self.starts(a, to, seen);
                    return self.starts(b, to, seen) || end;
                }
                Step::Turn { least, next, .. } => {
                    let end = self.starts(pc + 1, to, seen);
                    return if least == 0 || end { self.starts(next, to, seen) || end } else { false };
                }
                Step::Go(k) => k,
                Step::Look { next, .. } => next,
                Step::Again(..) | Step::If(..) => {
                    *to = [true; 256];
                    return true;
                }
                Step::Done => return true,
                _ => pc + 1,
            };
        }
        false
    }
    fn set(&mut self, s: &Bytes) -> usize {
        self.sets.iter().position(|t| t == s).unwrap_or_else(|| {
            self.sets.push(*s);
            self.sets.len() - 1
        })
    }
    fn add(&mut self, n: &Node) -> Parsed<()> {
        if self.steps.len() > 100_000 {
            return bad("The expression is too large");
        }
        match n {
            Node::Set(s) => {
                let k = self.set(s);
                self.steps.push(Step::Set(k));
            }
            Node::At(a) => self.steps.push(Step::At(*a)),
            Node::Keep => self.steps.push(Step::Keep),
            Node::Again(k, fold) => self.steps.push(Step::Again(*k, *fold)),
            Node::Group(None, n) => self.add(n)?,
            Node::Group(Some(k), n) => {
                self.steps.push(Step::Begin(*k));
                self.add(n)?;
                self.steps.push(Step::End(*k));
            }
            Node::Row(all) => all.iter().try_for_each(|n| self.add(n))?,
            Node::Either(all) => {
                let mut ends = vec![];
                for (i, n) in all.iter().enumerate() {
                    if i + 1 == all.len() {
                        self.add(n)?;
                        break;
                    }
                    let at = self.steps.len();
                    self.steps.push(Step::Done);
                    self.add(n)?;
                    ends.push(self.steps.len());
                    self.steps.push(Step::Done);
                    self.steps[at] = Step::Split(at + 1, self.steps.len());
                }
                let end = self.steps.len();
                ends.into_iter().for_each(|k| self.steps[k] = Step::Go(end));
            }
            Node::Look { ahead, not, node } => {
                let at = self.steps.len();
                self.steps.push(Step::Done);
                self.add(node)?;
                self.steps.push(Step::Done);
                let width = width(node).unwrap_or(0);
                self.steps[at] = Step::Look { ahead: *ahead, not: *not, width, next: self.steps.len() };
            }
            Node::Atomic(n) => {
                let at = self.steps.len();
                self.steps.push(Step::Done);
                self.add(n)?;
                self.steps.push(Step::Done);
                self.steps[at] = Step::Atomic(self.steps.len());
            }
            Node::If(k, yes, no) => {
                let at = self.steps.len();
                self.steps.push(Step::Done);
                self.add(yes)?;
                let end = self.steps.len();
                self.steps.push(Step::Done);
                self.steps[at] = Step::If(*k, self.steps.len());
                self.add(no)?;
                self.steps[end] = Step::Go(self.steps.len());
            }
            Node::Repeat(n, least, most, how) => {
                if let Node::Set(s) = &**n {
                    let k = self.set(s);
                    self.steps.push(Step::Run(k, *least, *most, *how));
                } else if *how == How::All {
                    self.add(&Node::Atomic(Box::new(Node::Repeat(n.clone(), *least, *most, How::Most))))?;
                } else {
                    let k = self.loops;
                    self.loops += 1;
                    let at = self.steps.len() + 1;
                    self.steps.extend([Step::Loop(k), Step::Done, Step::Count(k)]);
                    self.add(n)?;
                    self.steps.push(Step::Go(at));
                    let next = self.steps.len();
                    self.steps[at] = Step::Turn { k, least: *least, most: *most, more: *how == How::Most, next };
                }
            }
        }
        Ok(())
    }

    /// The first match from some place on. `some`: it must not end there. An error: it takes too long.
    fn find(&self, text: &[u8], from: usize, some: bool) -> Parsed<Option<Parts>> {
        let mut m = Match {
            r: self,
            text,
            from,
            some,
            start: 0,
            again: 0,
            begins: vec![NONE; self.groups + 1],
            parts: vec![None; self.groups + 1],
            turns: vec![(0, NONE); self.loops],
            back: vec![],
            left: 200_000_000,
        };
        let mut at = from;
        loop {
            if let Some(first) = &self.first {
                at += text[at..].iter().take_while(|c| !first[**c as usize]).count();
                if at == text.len() {
                    return Ok(None);
                }
            }
            (m.start, m.again) = (at, at);
            m.parts.fill(None);
            if let Some(end) = m.run(0, at, true)? {
                m.parts[0] = Some((m.start, end));
                return Ok(Some(m.parts));
            }
            if m.again >= text.len() {
                return Ok(None);
            }
            at = m.again + 1;
        }
    }
    /// `boost::regex_match`: whether all of a text is what a pattern stands for
    pub fn is(pattern: &str, text: &str) -> Parsed<bool> {
        let r = Regex::new(format!("(?s:{pattern})\\z").as_bytes(), false, false)?;
        Ok(r.find(text.as_bytes(), 0, false)?.is_some_and(|p| p[0].is_some_and(|p| p.0 == 0)))
    }
    /// Puts something else for all that it finds.
    pub fn replace(&self, text: &[u8], by: &[u8]) -> Parsed<Vec<u8>> {
        let mut out = Vec::with_capacity(text.len());
        let (mut at, mut some) = (0, false);
        while let Some(parts) = self.find(text, at, some)? {
            let (from, to) = parts[0].unwrap_or((at, at));
            out.extend_from_slice(&text[at..from.max(at)]);
            Format {
                r: self,
                text,
                by,
                at: 0,
                parts: &parts,
                since: at,
                case: Case::Same,
                before: Case::Same,
                chosen: false,
                out: &mut out,
            }
            .all();
            at = to;
            some = from == to;
        }
        out.extend_from_slice(&text[at..]);
        Ok(out)
    }
}
/// The highest number of a part that it asks for
fn largest(n: &Node) -> usize {
    match n {
        Node::Again(k, _) => *k,
        Node::Row(all) | Node::Either(all) => all.iter().map(largest).max().unwrap_or(0),
        Node::Group(_, n) | Node::Atomic(n) | Node::Repeat(n, ..) | Node::Look { node: n, .. } => largest(n),
        Node::If(_, a, b) => largest(a).max(largest(b)),
        _ => 0,
    }
}
/// What it can begin with. False: it may take nothing.
fn begins(n: &Node, to: &mut Bytes) -> bool {
    match n {
        Node::Set(s) => {
            (0..256).for_each(|k| to[k] |= s[k]);
            true
        }
        Node::Group(_, n) | Node::Atomic(n) => begins(n, to),
        Node::Row(all) => all.iter().any(|n| begins(n, to)),
        Node::Either(all) => all.iter().filter(|n| !begins(n, to)).count() == 0,
        Node::Repeat(n, least, _, _) => begins(n, to) && *least > 0,
        Node::Again(..) => {
            *to = [true; 256];
            false
        }
        Node::If(_, a, b) => begins(a, to) & begins(b, to),
        Node::At(_) | Node::Look { .. } | Node::Keep => false,
    }
}

/// What is to be done when it does not go on
enum Back {
    Try(usize, usize),
    Part(usize, Option<(usize, usize)>),
    Begin(usize, usize),
    Turn(usize, (usize, usize)),
    Start(usize),
    /// Fewer of a run: the step after it, and between which places it can end
    Fewer(usize, usize, usize),
    /// More of a run: its set, the step after it, where it is and how many more there may be
    More(usize, usize, usize, usize),
}
struct Match<'a> {
    r: &'a Regex,
    text: &'a [u8],
    from: usize,
    some: bool,
    start: usize,
    /// Where the search goes on after this start: in a run at the front Boost skips what it went through, and may miss a match.
    again: usize,
    begins: Vec<usize>,
    parts: Parts,
    /// For each loop how many turns there were, and where the last one began
    turns: Vec<(usize, usize)>,
    back: Vec<Back>,
    left: usize,
}
impl Match<'_> {
    fn is(&self, a: At, at: usize) -> bool {
        let t = self.text;
        let before = at.checked_sub(1).map(|k| t[k]);
        let now = t.get(at).copied();
        let words = (before.is_some_and(word), now.is_some_and(word));
        let halves = before == Some(b'\r') && now == Some(b'\n');
        match a {
            At::Text => at == 0,
            At::TextEnd => at == t.len(),
            At::Search => at == self.from,
            At::Line => before.is_none_or(separator) && !halves,
            At::LineEnd => now.is_none_or(separator) && !halves,
            At::SoftEnd => t[at..].iter().all(|c| separator(*c)),
            At::Word => words.0 != words.1,
            At::NotWord => words.0 == words.1,
            At::WordStart => !words.0 && words.1,
            At::WordEnd => words.0 && !words.1,
        }
    }
    /// From a step on until `Done`, and where it is then. `whole`: that is the end of the whole match.
    fn run(&mut self, mut pc: usize, mut at: usize, whole: bool) -> Parsed<Option<usize>> {
        let base = self.back.len();
        let r = self.r;
        loop {
            self.left -= 1;
            if self.left == 0 {
                return bad("It takes too long to find it");
            }
            let goes = match r.steps[pc] {
                Step::Set(k) => {
                    let is = self.text.get(at).is_some_and(|c| r.sets[k][*c as usize]);
                    at += 1;
                    is
                }
                Step::Run(k, least, most, how) => {
                    let set = &r.sets[k];
                    let upto = if how == How::Least { least } else { most };
                    let n = self.text[at..].iter().take(upto).take_while(|c| set[**c as usize]).count();
                    if how != How::Least && n < most && r.leading.as_ref().is_some_and(|l| l.0 == pc) {
                        self.again = at + n;
                    }
                    if n >= least {
                        match how {
                            How::Most if n > least => self.back.push(Back::Fewer(pc + 1, at + least, at + n)),
                            How::Least => self.back.push(Back::More(k, pc + 1, at + n, most - least)),
                            _ => {}
                        }
                    }
                    at += n;
                    n >= least
                }
                Step::Split(a, b) => {
                    self.back.push(Back::Try(b, at));
                    pc = a;
                    continue;
                }
                Step::Go(k) => {
                    pc = k;
                    continue;
                }
                Step::Begin(k) => {
                    self.back.push(Back::Begin(k, self.begins[k]));
                    self.back.push(Back::Part(k, self.parts[k]));
                    self.begins[k] = at;
                    // For a reference to it from inside, it begins here, and ends where it did before.
                    self.parts[k] = self.parts[k].map(|p| (at, p.1));
                    true
                }
                Step::End(k) => {
                    self.back.push(Back::Part(k, self.parts[k]));
                    self.parts[k] = Some((self.begins[k], at));
                    true
                }
                Step::At(a) => self.is(a, at),
                Step::Again(k, fold) => match self.parts[k] {
                    Some((a, b)) if a <= b && at + b - a <= self.text.len() => {
                        let (x, y) = (&self.text[a..b], &self.text[at..at + b - a]);
                        at += b - a;
                        if fold {
                            x.eq_ignore_ascii_case(y)
                        } else {
                            x == y
                        }
                    }
                    _ => false,
                },
                Step::Look { ahead, not, width, next } => {
                    let from = if ahead { Some(at) } else { at.checked_sub(width) };
                    let found = match from {
                        Some(from) => self.run(pc + 1, from, false)?.is_some(),
                        None => false,
                    };
                    pc = next - 1;
                    found != not
                }
                Step::Atomic(next) => match self.run(pc + 1, at, false)? {
                    Some(end) => {
                        at = end;
                        pc = next - 1;
                        true
                    }
                    None => false,
                },
                Step::If(k, no) => {
                    if self.parts.get(k).copied().flatten().is_none() {
                        pc = no - 1;
                    }
                    true
                }
                Step::Keep => {
                    self.back.push(Back::Start(self.start));
                    self.start = at;
                    true
                }
                Step::Loop(k) => {
                    self.back.push(Back::Turn(k, self.turns[k]));
                    self.turns[k] = (0, NONE);
                    true
                }
                Step::Turn { k, least, most, more, next } => {
                    self.back.push(Back::Turn(k, self.turns[k]));
                    let (count, start) = self.turns[k];
                    // After a turn that took nothing, all of them are done.
                    let count = if count > 0 && start == at { most } else { count };
                    self.turns[k] = (count, at);
                    if count >= least && !(more && count < most) {
                        if count < most {
                            self.back.push(Back::Try(pc + 1, at));
                        }
                        pc = next;
                        continue;
                    }
                    if count >= least {
                        self.back.push(Back::Try(next, at));
                    }
                    true
                }
                Step::Count(k) => {
                    self.back.push(Back::Turn(k, self.turns[k]));
                    self.turns[k].0 += 1;
                    true
                }
                Step::Done => {
                    if !whole || !self.some || at != self.from {
                        // Nothing in it is tried in another way. As in Boost, what brackets caught stays, even if the match goes
                        // back to before this.
                        if !whole {
                            self.back.truncate(base);
                        }
                        return Ok(Some(at));
                    }
                    false
                }
            };
            if goes {
                pc += 1;
                continue;
            }
            match self.undo(base) {
                Some(next) => (pc, at) = next,
                None => return Ok(None),
            }
        }
    }
    /// Goes back to where something else can be tried: gives the step and the place.
    fn undo(&mut self, base: usize) -> Option<(usize, usize)> {
        while self.back.len() > base {
            match self.back.pop()? {
                Back::Try(pc, at) => return Some((pc, at)),
                Back::Part(k, v) => self.parts[k] = v,
                Back::Begin(k, v) => self.begins[k] = v,
                Back::Turn(k, v) => self.turns[k] = v,
                Back::Start(v) => self.start = v,
                Back::Fewer(pc, least, at) => {
                    if at - 1 > least {
                        self.back.push(Back::Fewer(pc, least, at - 1));
                    }
                    return Some((pc, at - 1));
                }
                Back::More(set, pc, at, left) => {
                    if left > 0 && self.text.get(at).is_some_and(|c| self.r.sets[set][*c as usize]) {
                        self.back.push(Back::More(set, pc, at + 1, left - 1));
                        if let Some((_, after, end)) = self.r.leading.as_ref().filter(|l| l.0 + 1 == pc) {
                            let goes = self.text.get(at + 1).map_or(*end, |c| after[*c as usize]);
                            // It does not with a dot that stops at line ends.
                            let dot = self.r.sets[set] == bytes(|c| !separator(c));
                            if !dot && left > 1 && (goes || at + 1 == self.text.len()) {
                                self.again = at + 1;
                            }
                        }
                        return Some((pc, at + 1));
                    }
                }
            }
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Same,
    Lower,
    Upper,
    NextLower,
    NextUpper,
    /// Nothing comes out.
    Off,
}
/// `basic_regex_formatter`: the text that takes the place of what was found
struct Format<'a> {
    r: &'a Regex,
    text: &'a [u8],
    by: &'a [u8],
    at: usize,
    parts: &'a [Option<(usize, usize)>],
    /// Where the search began
    since: usize,
    case: Case,
    before: Case,
    /// Inside of what comes after ? and its number
    chosen: bool,
    out: &'a mut Vec<u8>,
}
impl Format<'_> {
    fn now(&self) -> Option<u8> {
        self.by.get(self.at).copied()
    }
    fn put(&mut self, c: u8) {
        let c = match self.case {
            Case::Off => return,
            Case::Same => c,
            Case::Lower => c.to_ascii_lowercase(),
            Case::Upper => c.to_ascii_uppercase(),
            Case::NextLower | Case::NextUpper => {
                let lower = self.case == Case::NextLower;
                self.case = self.before;
                if lower {
                    c.to_ascii_lowercase()
                } else {
                    c.to_ascii_uppercase()
                }
            }
        };
        self.out.push(c);
    }
    fn range(&mut self, a: usize, b: usize) {
        for k in a..b {
            self.put(self.text[k]);
        }
    }
    fn part(&mut self, k: usize) {
        if let Some((a, b)) = self.parts.get(k).copied().flatten() {
            self.range(a, b);
        }
    }
    fn is(&self, k: usize) -> bool {
        self.parts.get(k).copied().flatten().is_some()
    }
    /// A number of up to `most` digits
    fn number(&mut self, most: usize, base: u32) -> Option<usize> {
        let end = self.by.len().min(self.at.saturating_add(most));
        let mut n = None;
        while let Some(d) = self.now().filter(|_| self.at < end).and_then(|c| (c as char).to_digit(base)) {
            n = Some(n.unwrap_or(0usize).saturating_mul(base as usize).saturating_add(d as usize));
            self.at += 1;
        }
        n
    }
    fn all(&mut self) {
        while let Some(c) = self.now() {
            match c {
                b'\\' => self.escape(),
                b'(' => {
                    self.at += 1;
                    let chosen = std::mem::replace(&mut self.chosen, false);
                    self.scope();
                    self.chosen = chosen;
                    if self.now().is_none() {
                        return;
                    }
                    self.at += 1;
                }
                b')' => return,
                b':' if self.chosen => return,
                b'?' => {
                    self.at += 1;
                    self.choose();
                }
                b'$' => self.dollar(),
                _ => {
                    self.put(c);
                    self.at += 1;
                }
            }
        }
    }
    fn scope(&mut self) {
        loop {
            self.all();
            match self.now() {
                None | Some(b')') => return,
                Some(c) => self.put(c),
            }
            self.at += 1;
            if self.now().is_none() {
                return;
            }
        }
    }
    fn choose(&mut self) {
        let from = self.at;
        let k = if self.now() == Some(b'{') {
            self.at += 1;
            let k = self.number(NONE, 10).or_else(|| {
                let from = self.at;
                while self.now().is_some_and(|c| c != b'}') {
                    self.at += 1;
                }
                self.r.names.get(&self.by[from..self.at]).copied()
            });
            let k = k.filter(|_| self.now() == Some(b'}'));
            if k.is_some() {
                self.at += 1;
            } else {
                self.at = from;
            }
            k
        } else {
            self.number(2, 10)
        };
        let Some(k) = k else { return self.put(b'?') };
        let (yes, case) = (self.is(k), self.case);
        if !yes {
            self.case = Case::Off;
        }
        self.chosen = true;
        self.all();
        self.chosen = false;
        if !yes {
            self.case = case;
        }
        if self.now() == Some(b':') {
            self.at += 1;
            let case = self.case;
            if yes {
                self.case = Case::Off;
            }
            self.scope();
            if yes {
                self.case = case;
            }
        }
    }
    fn escape(&mut self) {
        self.at += 1;
        let Some(c) = self.now() else { return self.put(b'\\') };
        self.at += 1;
        match c {
            b'a' => self.put(7),
            b'f' => self.put(12),
            b'n' => self.put(b'\n'),
            b'r' => self.put(b'\r'),
            b't' => self.put(b'\t'),
            b'v' => self.put(11),
            b'e' => self.put(27),
            b'x' => {
                let from = self.at;
                if self.now() != Some(b'{') {
                    match self.number(2, 16) {
                        Some(n) => self.put(n as u8),
                        None => self.put(b'x'),
                    }
                    return;
                }
                self.at += 1;
                match self.number(NONE, 16) {
                    None => {
                        self.put(b'x');
                        self.put(b'{');
                    }
                    Some(n) if self.now() == Some(b'}') => {
                        self.at += 1;
                        self.put(n as u8);
                    }
                    Some(_) => {
                        self.at = from;
                        self.put(b'x');
                    }
                }
            }
            b'c' => match self.now() {
                None => self.put(b'c'),
                Some(c) => {
                    self.at += 1;
                    self.put(c % 32);
                }
            },
            b'l' | b'u' => {
                self.before = self.case;
                self.case = if c == b'l' { Case::NextLower } else { Case::NextUpper };
            }
            b'L' => self.case = Case::Lower,
            b'U' => self.case = Case::Upper,
            b'E' => self.case = Case::Same,
            b'1'..=b'9' => self.part((c - b'0') as usize),
            b'0' => {
                self.at -= 1;
                let n = self.number(4, 8).unwrap_or(0);
                self.put(n as u8);
            }
            _ => self.put(c),
        }
    }
    fn dollar(&mut self) {
        self.at += 1;
        let from = self.at;
        let last = if self.parts.len() > 1 { self.parts.len() - 1 } else { 1 };
        let (a, b) = self.parts[0].unwrap_or((0, 0));
        match self.now() {
            None => self.put(b'$'),
            Some(b'&') => {
                self.at += 1;
                self.part(0);
            }
            Some(b'`') => {
                self.at += 1;
                self.range(self.since, a);
            }
            Some(b'\'') => {
                self.at += 1;
                self.range(b, self.text.len());
            }
            Some(b'$') => {
                self.at += 1;
                self.put(b'$');
            }
            Some(b'+') => {
                self.at += 1;
                if self.now() == Some(b'{') {
                    if let Some(n) = self.by[self.at..].iter().position(|c| *c == b'}') {
                        let k = self.r.names.get(&self.by[self.at + 1..self.at + n]).copied();
                        self.at += n + 1;
                        return k.into_iter().for_each(|k| self.part(k));
                    }
                }
                self.part(last);
            }
            Some(c) => {
                let brace = c == b'{';
                self.at += brace as usize;
                if let Some(k) = self.number(NONE, 10) {
                    if !brace || self.now() == Some(b'}') {
                        self.at += brace as usize;
                        return self.part(k);
                    }
                }
                if self.verb(brace, last) {
                    return;
                }
                self.at = from;
                self.put(b'$');
            }
        }
    }
    /// The names of Perl for what was found
    fn verb(&mut self, brace: bool, last: usize) -> bool {
        self.at += (brace && self.now() == Some(b'^')) as usize;
        let (a, b) = self.parts[0].unwrap_or((0, 0));
        let ends = [a, b];
        for (k, name) in
            ["MATCH", "PREMATCH", "POSTMATCH", "LAST_PAREN_MATCH", "LAST_SUBMATCH_RESULT", "^N"].into_iter().enumerate()
        {
            let Some(rest) = self.by[self.at.min(self.by.len())..].strip_prefix(name.as_bytes()) else { continue };
            if brace && rest.first() != Some(&b'}') {
                return false;
            }
            self.at += name.len() + brace as usize;
            match k {
                0 => self.part(0),
                1 => self.range(self.since, ends[0]),
                2 => self.range(ends[1], self.text.len()),
                3 => self.part(last),
                _ => {
                    // The bracket that was closed last
                    let latest =
                        (1..self.parts.len()).filter(|k| self.is(*k)).max_by_key(|k| self.parts[*k].map(|p| p.1));
                    latest.into_iter().for_each(|k| self.part(k));
                }
            }
            return true;
        }
        false
    }
}
