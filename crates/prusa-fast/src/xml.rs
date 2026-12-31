//! XML, as far as 3MF files need it

pub enum Event<'a> {
    /// Its name and what it says about itself
    Start(&'a str, Attributes<'a>),
    End(&'a str),
    Text(&'a str),
}
#[derive(Default)]
pub struct Attributes<'a>(Vec<(&'a str, &'a str)>);
impl Attributes<'_> {
    pub fn text(&self, name: &str) -> String {
        self.0.iter().find(|a| a.0 == name).and_then(|a| plain(a.1, true)).unwrap_or_default()
    }
    /// Without what stands for other characters, so only for numbers
    pub fn raw(&self, name: &str) -> &str {
        self.0.iter().find(|a| a.0 == name).map_or("", |a| a.1)
    }
}
/// What a text stands for. Nothing if it is wrong
pub fn plain(s: &str, attribute: bool) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(k) = rest.find(['&', '\n', '\r', '\t']) {
        out.push_str(&rest[..k]);
        let c = rest.as_bytes()[k];
        rest = &rest[k + 1..];
        if c != b'&' {
            // Ends of lines are always the same, and blanks in attributes too.
            if c == b'\r' {
                rest = rest.strip_prefix('\n').unwrap_or(rest);
            }
            out.push(if attribute {
                ' '
            } else if c == b'\t' {
                '\t'
            } else {
                '\n'
            });
            continue;
        }
        let end = rest.find(';')?;
        let name = &rest[..end];
        rest = &rest[end + 1..];
        out.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let n = name.strip_prefix('#')?;
                let v = n.strip_prefix('x').map_or_else(|| n.parse().ok(), |x| u32::from_str_radix(x, 16).ok());
                char::from_u32(v?)?
            }
        });
    }
    out.push_str(rest);
    Some(out)
}
fn blank(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\r' | '\t')
}

/// Tells of all that is in a document, for as long as `f` is content. Nothing if it is not or if the document is wrong
pub fn read<'a>(s: &'a [u8], mut f: impl FnMut(Event<'a>) -> Option<()>) -> Option<()> {
    let s = std::str::from_utf8(s).ok()?;
    let mut s = s.strip_prefix('\u{feff}').unwrap_or(s);
    let mut open: Vec<&str> = vec![];
    let mut done = false;
    while !s.is_empty() {
        let k = s.find('<').unwrap_or(s.len());
        let text = &s[..k];
        if open.is_empty() {
            if !text.trim_matches(blank).is_empty() {
                return None;
            }
        } else if !text.is_empty() {
            plain(text, false)?;
            f(Event::Text(text))?;
        }
        s = &s[k..];
        if s.is_empty() {
            break;
        }
        let past = |s: &'a str, end: &str| s.find(end).map(|k| &s[k + end.len()..]);
        if let Some(r) = s.strip_prefix("<!--") {
            s = past(r, "-->")?;
        } else if s.starts_with("<![CDATA[") {
            // Nobody has texts there that matter here.
            s = past(s, "]]>").filter(|_| !open.is_empty())?;
        } else if s.starts_with("<?") {
            s = past(s, "?>")?;
        } else if s.starts_with("<!") {
            s = past(s, ">").filter(|_| open.is_empty() && !done)?;
        } else if let Some(r) = s.strip_prefix("</") {
            let k = r.find('>')?;
            let name = r[..k].trim_end_matches(blank);
            if open.pop() != Some(name) {
                return None;
            }
            f(Event::End(name))?;
            done = open.is_empty();
            s = &r[k + 1..];
        } else {
            if done {
                return None;
            }
            let r = &s[1..];
            let k = r.find(|c| blank(c) || c == '>' || c == '/').filter(|k| *k > 0)?;
            let name = &r[..k];
            let mut r = &r[k..];
            let mut all = Attributes::default();
            loop {
                let after = r.trim_start_matches(blank);
                if let Some(next) = after.strip_prefix('>') {
                    s = next;
                    open.push(name);
                    f(Event::Start(name, all))?;
                    break;
                }
                if let Some(next) = after.strip_prefix("/>") {
                    s = next;
                    f(Event::Start(name, all))?;
                    f(Event::End(name))?;
                    done = open.is_empty();
                    break;
                }
                if after.len() == r.len() {
                    return None;
                }
                let eq = after.find('=')?;
                let key = after[..eq].trim_end_matches(blank);
                let v = after[eq + 1..].trim_start_matches(blank);
                let quote = v.chars().next().filter(|c| *c == '"' || *c == '\'')?;
                let v = &v[1..];
                let end = v.find(quote)?;
                if key.is_empty() || key.contains(blank) || v[..end].contains('<') || all.0.iter().any(|a| a.0 == key) {
                    return None;
                }
                if v[..end].contains('&') {
                    plain(&v[..end], true)?;
                }
                all.0.push((key, &v[..end]));
                r = &v[end + 1..];
            }
        }
    }
    done.then_some(())
}
