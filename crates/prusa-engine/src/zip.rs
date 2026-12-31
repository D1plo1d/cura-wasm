//! Zip archives, as 3MF files are

use crate::bgcode::checksum;

pub struct Entry<'a> {
    pub name: String,
    data: &'a [u8],
    method: usize,
    size: usize,
    sum: u32,
}
/// All that is in one, in the order of its list
pub fn entries(d: &[u8]) -> Option<Vec<Entry<'_>>> {
    let num = |i: usize, n: usize| d.get(i..i + n).map(|b| b.iter().rev().fold(0usize, |v, b| v << 8 | *b as usize));
    let (two, four, eight) = (|i| num(i, 2), |i| num(i, 4), |i| num(i, 8));
    const LARGE: usize = 0xffff_ffff;
    let end = (0..d.len().saturating_sub(21)).rev().take(70_000).find(|&i| d[i..].starts_with(b"PK\x05\x06"))?;
    let (mut count, mut at) = (two(end + 10)?, four(end + 16)?);
    if count == 0xffff || at == LARGE {
        let other = eight(end.checked_sub(20)? + 8)?;
        count = eight(other + 32)?;
        at = eight(other + 48)?;
    }
    let mut out = vec![];
    for _ in 0..count {
        if !d.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (method, sum) = (two(at + 10)?, four(at + 16)? as u32);
        let (mut packed, mut size, mut local) = (four(at + 20)?, four(at + 24)?, four(at + 42)?);
        let (name, more, remark) = (two(at + 28)?, two(at + 30)?, two(at + 32)?);
        let text = String::from_utf8_lossy(d.get(at + 46..at + 46 + name)?).replace('\\', "/");
        // Numbers that are too large for their place
        let mut k = at + 46 + name;
        let end = k + more;
        while k + 4 <= end {
            let long = two(k + 2)?;
            if two(k)? == 1 {
                let mut from = k + 4;
                for v in [&mut size, &mut packed, &mut local].into_iter().filter(|v| **v == LARGE) {
                    *v = eight(from)?;
                    from += 8;
                }
            }
            k += 4 + long;
        }
        at = end + remark;
        let start = local + 30 + two(local + 26)? + two(local + 28)?;
        out.push(Entry { name: text, data: d.get(start..start.checked_add(packed)?)?, method, size, sum });
    }
    Some(out)
}
impl Entry<'_> {
    /// Nothing if it is damaged
    pub fn read(&self) -> Option<Vec<u8>> {
        let out = match self.method {
            0 => self.data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(self.data, self.size).ok()?,
            _ => return None,
        };
        (out.len() == self.size && checksum(&[&out]) == self.sum).then_some(out)
    }
}
/// An archive of these files
pub fn write(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out: Vec<u8> = vec![];
    let mut list: Vec<u8> = vec![];
    for (name, data) in files {
        let at = out.len() as u32;
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let mut head = vec![];
        head.extend([20u8, 0, 0, 8, 8, 0, 0, 0, 0x21, 0]);
        for v in [checksum(&[data]), packed.len() as u32, data.len() as u32, name.len() as u32] {
            head.extend(v.to_le_bytes());
        }
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(packed);
        list.extend(b"PK\x01\x02\x14\0");
        list.extend(&head);
        list.extend([0; 10]);
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let n = files.len() as u16;
    let at = out.len() as u32;
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(n.to_le_bytes());
    out.extend(n.to_le_bytes());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}
