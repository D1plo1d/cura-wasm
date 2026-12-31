//! `GCodeFindReplace`: the user's own replacements in G-code

use crate::regex::Regex;

enum Find {
    Plain { what: Vec<u8>, by: Vec<u8>, fold: bool, word: bool },
    Regex(Box<Regex>, Vec<u8>),
}
pub struct Replace(Vec<Find>);

fn all(s: &[u8], what: &[u8], by: &[u8], fold: bool, word: bool) -> Vec<u8> {
    let is = |a: &[u8]| if fold { a.eq_ignore_ascii_case(what) } else { a == what };
    let apart = |c: Option<&u8>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
    let mut out = Vec::with_capacity(s.len());
    let (mut at, mut done) = (0, 0);
    while !what.is_empty() && at + what.len() <= s.len() {
        let end = at + what.len();
        if !is(&s[at..end]) {
            at += 1;
            continue;
        }
        if !word || (at == 0 || apart(s.get(at - 1))) && apart(s.get(end)) {
            out.extend_from_slice(&s[done..at]);
            out.extend_from_slice(by);
            done = end;
        }
        at = end;
    }
    out.extend_from_slice(&s[done..]);
    out
}
/// `unescape_extended_search_mode`. A zero takes away its backslash and itself, as in the original.
fn plain(s: &[u8]) -> Vec<u8> {
    let list: [(&[u8], &[u8]); 5] =
        [(b"\\n", b"\n"), (b"\\r", b"\r"), (b"\\t", b"\t"), (b"\\0", b""), (b"\\\\", b"\\")];
    list.into_iter().fold(s.to_vec(), |s, (a, b)| all(&s, a, b, false, false))
}
impl Replace {
    /// Four texts for each: what, by what, letters for how, and a remark
    pub fn new(list: &[&[u8]]) -> Result<Replace, String> {
        if !list.len().is_multiple_of(4) {
            return Err("Invalid length of gcode_substitutions parameter".into());
        }
        let one = |s: &[&[u8]]| {
            let has = |c: u8| s[2].iter().take_while(|c| **c != 0).any(|d| d.eq_ignore_ascii_case(&c));
            let (fold, word) = (has(b'i'), has(b'w'));
            if !has(b'r') {
                return Ok(Find::Plain { what: plain(s[0]), by: plain(s[1]), fold, word });
            }
            let edge: &[u8] = if word { b"\\b" } else { b"" };
            let r = Regex::new(&[edge, s[0], edge].concat(), fold, has(b's'));
            let r = r.map_err(|e| {
                format!("Invalid gcode_substitutions parameter, failed to compile regular expression: {e}")
            })?;
            Ok(Find::Regex(Box::new(r), s[1].to_vec()))
        };
        list.chunks(4).map(one).collect::<Result<_, _>>().map(Replace)
    }
    pub fn layer(&self, text: &[u8]) -> Result<Vec<u8>, String> {
        let mut now = text.to_vec();
        for f in &self.0 {
            now = match f {
                Find::Regex(r, by) => r.replace(&now, by)?,
                Find::Plain { what, by, .. } if what == by => continue,
                Find::Plain { what, by, fold, word } => all(&now, what, by, *fold, *word),
            };
        }
        Ok(now)
    }
}
