//! zlib's `deflate` as it is with its usual level: not only something that can be read again, but the same bytes

const WINDOW: usize = 1 << 15;
const LONGEST: usize = 258;
const SHORTEST: usize = 3;
const AHEAD: usize = LONGEST + SHORTEST + 1;
const FAR: usize = WINDOW - AHEAD;
/// Level 6
const GOOD: usize = 8;
const LAZY: usize = 16;
const NICE: usize = 128;
const CHAIN: usize = 128;
/// Matches of 3 bytes that are further away than this are not worth it.
const TOO_FAR: usize = 4096;
/// How many bytes and matches a block has at most
const SYMBOLS: usize = (1 << 14) - 1;

const LITERALS: usize = 256;
const LENGTHS: usize = LITERALS + 1 + 29;
const WAYS: usize = 30;
const LENGTH_BITS: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const WAY_BITS: [u8; WAYS] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const COUNT_BITS: [u8; 19] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// The code for a length or a distance, and what is left of it
fn code(v: usize, bits: &[u8]) -> (usize, usize) {
    let mut from = 0;
    for (k, b) in bits.iter().enumerate() {
        let next = from + (1 << b);
        if v < next {
            return (k, v - from);
        }
        from = next;
    }
    (bits.len() - 1, 0)
}
fn length_code(v: usize) -> (usize, usize) {
    // The longest one has a code of its own.
    if v == LONGEST - SHORTEST {
        (28, 0)
    } else {
        code(v, &LENGTH_BITS[..28])
    }
}

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    now: u64,
    count: u32,
}
impl Bits {
    fn put(&mut self, v: usize, n: u8) {
        self.now |= (v as u64) << self.count;
        self.count += n as u32;
        while self.count >= 8 {
            self.out.push(self.now as u8);
            self.now >>= 8;
            self.count -= 8;
        }
    }
    fn whole(&mut self) {
        if self.count > 0 {
            self.out.push(self.now as u8);
        }
        self.now = 0;
        self.count = 0;
    }
}

/// A Huffman code: how often each comes, and then its bits and how many they are
struct Tree {
    often: Vec<u32>,
    bits: Vec<u16>,
    size: Vec<u8>,
    last: usize,
}
fn backwards(mut v: u32, n: u8) -> u16 {
    let mut out = 0;
    for _ in 0..n {
        out = out << 1 | v & 1;
        v >>= 1;
    }
    out as u16
}
impl Tree {
    fn new(n: usize) -> Tree {
        Tree { often: vec![0; n], bits: vec![0; n], size: vec![0; n], last: 0 }
    }
    fn sized(size: Vec<u8>) -> Tree {
        let mut t = Tree { often: vec![], bits: vec![0; size.len()], last: size.len() - 1, size };
        t.name();
        t
    }
    /// `gen_codes`
    fn name(&mut self) {
        let mut count = [0u32; 16];
        self.size[..=self.last].iter().for_each(|s| count[*s as usize] += 1);
        count[0] = 0;
        let mut next = [0u32; 16];
        for b in 1..16 {
            next[b] = (next[b - 1] + count[b - 1]) << 1;
        }
        for (bits, s) in self.bits.iter_mut().zip(&self.size[..=self.last]).filter(|b| *b.1 > 0) {
            *bits = backwards(next[*s as usize], *s);
            next[*s as usize] += 1;
        }
    }
    /// `build_tree`: gives how many bits it takes, and how many it would with the other
    fn build(&mut self, extra: &[u8], base: usize, most: u8, fixed: Option<&Tree>) -> (i64, i64) {
        let n = self.often.len();
        let size = 2 * n + 1;
        let (mut long, mut other) = (0i64, 0i64);
        let mut often = self.often.clone();
        often.resize(size, 0);
        let mut depth = vec![0u8; size];
        let mut up = vec![0usize; size];
        let mut len = vec![0u8; size];
        let mut heap = vec![0usize];
        let mut last: i32 = -1;
        for (k, _) in self.often.iter().enumerate().filter(|o| *o.1 > 0) {
            heap.push(k);
            last = k as i32;
        }
        // There are at least two.
        while heap.len() < 3 {
            let k = if last < 2 {
                last += 1;
                last as usize
            } else {
                0
            };
            heap.push(k);
            often[k] = 1;
            long -= 1;
            other -= fixed.map_or(0, |f| f.size[k] as i64);
        }
        self.last = last as usize;
        fn down(heap: &mut [usize], often: &[u32], depth: &[u8], mut k: usize) {
            let smaller = |a: usize, b: usize| often[a] < often[b] || often[a] == often[b] && depth[a] <= depth[b];
            let v = heap[k];
            let mut j = k * 2;
            while j < heap.len() {
                if j + 1 < heap.len() && smaller(heap[j + 1], heap[j]) {
                    j += 1;
                }
                if smaller(v, heap[j]) {
                    break;
                }
                heap[k] = heap[j];
                k = j;
                j *= 2;
            }
            heap[k] = v;
        }
        for k in (1..=(heap.len() - 1) / 2).rev() {
            down(&mut heap, &often, &depth, k);
        }
        // From the one that comes least to the whole tree
        let mut sorted = vec![];
        let mut node = n;
        while heap.len() > 2 {
            let a = heap[1];
            heap.swap_remove(1);
            down(&mut heap, &often, &depth, 1);
            let b = heap[1];
            sorted.push(a);
            sorted.push(b);
            // Frequencies have 16 bits.
            often[node] = (often[a] + often[b]) & 0xffff;
            depth[node] = depth[a].max(depth[b]) + 1;
            up[a] = node;
            up[b] = node;
            heap[1] = node;
            node += 1;
            down(&mut heap, &often, &depth, 1);
        }
        sorted.push(heap[1]);

        // `gen_bitlen`
        let mut count = [0i32; 17];
        let mut over = 0;
        for &k in sorted.iter().rev().skip(1) {
            let mut b = len[up[k]] + 1;
            if b > most {
                b = most;
                over += 1;
            }
            len[k] = b;
            if k as i32 > last || k >= n {
                continue;
            }
            count[b as usize] += 1;
            let more = if k >= base { extra[k - base] } else { 0 } as i64;
            long += often[k] as i64 * (b as i64 + more);
            other += fixed.map_or(0, |f| often[k] as i64 * (f.size[k] as i64 + more));
        }
        if over > 0 {
            let top = most as usize;
            while over > 0 {
                let mut b = top - 1;
                while count[b] == 0 {
                    b -= 1;
                }
                count[b] -= 1;
                count[b + 1] += 2;
                count[top] -= 1;
                over -= 2;
            }
            let mut from = sorted.iter();
            for b in (1..=top).rev() {
                let mut left = count[b];
                while left > 0 {
                    let Some(&k) = from.next() else { break };
                    if k as i32 > last || k >= n {
                        continue;
                    }
                    long += (b as i64 - len[k] as i64) * often[k] as i64;
                    len[k] = b as u8;
                    left -= 1;
                }
            }
        }
        self.size.copy_from_slice(&len[..n]);
        self.name();
        (long, other)
    }
    /// `scan_tree` and `send_tree`: the sizes as codes, with what comes after each of them
    fn sizes(&self, mut f: impl FnMut(usize, usize)) {
        let mut before = None;
        let mut k = 0;
        while k <= self.last {
            let s = self.size[k];
            let most = match before {
                _ if s == 0 => 138,
                Some(b) if b == s => 6,
                _ => 7,
            };
            let least = if s == 0 || before == Some(s) { 3 } else { 4 };
            let count = self.size[k..=self.last].iter().take(most).take_while(|n| **n == s).count();
            k += count;
            if count < least {
                (0..count).for_each(|_| f(s as usize, 0));
            } else if s != 0 {
                let mut left = count;
                if before != Some(s) {
                    f(s as usize, 0);
                    left -= 1;
                }
                f(16, left - 3);
            } else if count <= 10 {
                f(17, count - 3);
            } else {
                f(18, count - 11);
            }
            before = Some(s);
        }
    }
    fn put(&self, k: usize, to: &mut Bits) {
        to.put(self.bits[k] as usize, self.size[k]);
    }
}

struct Block {
    /// A distance, or 0 for a byte, and a length less 3 or the byte
    symbols: Vec<(u16, u8)>,
    lengths: Tree,
    ways: Tree,
}
impl Block {
    fn new() -> Block {
        let mut b = Block { symbols: vec![], lengths: Tree::new(LENGTHS), ways: Tree::new(WAYS) };
        b.lengths.often[LITERALS] = 1;
        b
    }
    /// Whether it is full
    fn byte(&mut self, c: u8) -> bool {
        self.symbols.push((0, c));
        self.lengths.often[c as usize] += 1;
        self.symbols.len() == SYMBOLS
    }
    fn again(&mut self, way: usize, length: usize) -> bool {
        self.symbols.push((way as u16, length as u8));
        self.lengths.often[length_code(length).0 + LITERALS + 1] += 1;
        self.ways.often[code(way - 1, &WAY_BITS).0] += 1;
        self.symbols.len() == SYMBOLS
    }
    fn write(&self, lengths: &Tree, ways: &Tree, to: &mut Bits) {
        for &(way, v) in &self.symbols {
            if way == 0 {
                lengths.put(v as usize, to);
            } else {
                let (k, rest) = length_code(v as usize);
                lengths.put(k + LITERALS + 1, to);
                to.put(rest, LENGTH_BITS[k]);
                let (k, rest) = code(way as usize - 1, &WAY_BITS);
                ways.put(k, to);
                to.put(rest, WAY_BITS[k]);
            }
        }
        lengths.put(LITERALS, to);
    }
    /// `_tr_flush_block`. `from`: the bytes themselves, if they are still there
    fn end(&mut self, from: Option<&[u8]>, length: usize, last: bool, to: &mut Bits) {
        let sizes = (0..288).map(|k| match k {
            0..=143 | 280.. => 8,
            144..=255 => 9,
            _ => 7,
        });
        let fixed = (Tree::sized(sizes.collect()), Tree::sized(vec![5; 32]));
        let a = self.lengths.build(&LENGTH_BITS, LITERALS + 1, 15, Some(&fixed.0));
        let b = self.ways.build(&WAY_BITS, 0, 15, Some(&fixed.1));
        let mut counts = Tree::new(19);
        for t in [&self.lengths, &self.ways] {
            t.sizes(|k, _| counts.often[k] += 1);
        }
        let c = counts.build(&COUNT_BITS, 0, 7, None);
        let used = (3..19).rev().find(|k| counts.size[ORDER[*k]] != 0).unwrap_or(2) + 1;
        let long = (a.0 + b.0 + c.0 + 3 * used as i64 + 14 + 3 + 7) >> 3;
        let other = (a.1 + b.1 + 3 + 7) >> 3;
        let last = last as usize;
        if let Some(from) = from.filter(|_| length as i64 + 4 <= long.min(other)) {
            to.put(last, 3);
            to.whole();
            for n in [length as u16, !(length as u16)] {
                to.out.extend(n.to_le_bytes());
            }
            to.out.extend_from_slice(from);
        } else if other <= long {
            to.put(2 + last, 3);
            self.write(&fixed.0, &fixed.1, to);
        } else {
            to.put(4 + last, 3);
            to.put(self.lengths.last + 1 - 257, 5);
            to.put(self.ways.last, 5);
            to.put(used - 4, 4);
            ORDER[..used].iter().for_each(|k| to.put(counts.size[*k] as usize, 3));
            for t in [&self.lengths, &self.ways] {
                t.sizes(|k, rest| {
                    counts.put(k, to);
                    to.put(rest, COUNT_BITS[k]);
                });
            }
            self.write(&self.lengths, &self.ways, to);
        }
        if last == 1 {
            to.whole();
        }
        *self = Block::new();
    }
}

pub fn deflate(s: &[u8]) -> Vec<u8> {
    let mut to = Bits { out: vec![0x78, 0x9c], ..Bits::default() };
    let mut block = Block::new();
    const NONE: usize = usize::MAX;
    let mut head = vec![NONE; WINDOW];
    let mut before = vec![NONE; WINDOW];
    // What of it is in the window
    let (mut base, mut end) = (0, 0);
    let mut start = 0;
    let mut at = 0;
    let (mut length, mut found, mut waits) = (SHORTEST - 1, 0, false);
    let mut insert = |before: &mut [usize], k: usize| {
        let h = ((s[k] as usize) << 10 ^ (s[k + 1] as usize) << 5 ^ s[k + 2] as usize) & (WINDOW - 1);
        let old = std::mem::replace(&mut head[h], k);
        before[k & (WINDOW - 1)] = old;
        old
    };
    loop {
        if end - at < AHEAD {
            // `fill_window`
            while end - at < AHEAD {
                if at - base >= WINDOW + FAR {
                    base += WINDOW;
                }
                if end == s.len() {
                    break;
                }
                end = s.len().min(base + 2 * WINDOW);
            }
            if end == at {
                break;
            }
        }
        let ahead = end - at;
        let first = if ahead >= SHORTEST { insert(&mut before, at) } else { NONE };
        let (old, old_found) = (length, found);
        length = SHORTEST - 1;
        // What is at the start of the window is never found.
        if first != NONE && first > base && old < LAZY && at - first <= FAR {
            // `longest_match`
            let mut best = old;
            let mut chain = if old >= GOOD { CHAIN / 4 } else { CHAIN };
            let nice = NICE.min(ahead);
            let limit = base.max(at.saturating_sub(FAR));
            let mut k = first;
            if best < ahead {
                let most = LONGEST.min(ahead);
                loop {
                    if s[k + best] == s[at + best] && s[k + best - 1] == s[at + best - 1] {
                        let n = s[at..at + most].iter().zip(&s[k..]).take_while(|(a, b)| a == b).count();
                        if n > best && n >= SHORTEST {
                            found = k;
                            best = n;
                            if n >= nice {
                                break;
                            }
                        }
                    }
                    k = before[k & (WINDOW - 1)];
                    chain -= 1;
                    if k == NONE || k <= limit || chain == 0 {
                        break;
                    }
                }
            }
            length = best.min(ahead);
            if length == SHORTEST && at - found > TOO_FAR {
                length = SHORTEST - 1;
            }
        }
        if old >= SHORTEST && length <= old {
            let full = block.again(at - 1 - old_found, old - SHORTEST);
            for k in at + 1..at + old - 1 {
                if k + SHORTEST <= end {
                    insert(&mut before, k);
                }
            }
            at += old - 1;
            waits = false;
            length = SHORTEST - 1;
            if full {
                block.end((start >= base).then(|| &s[start..at]), at - start, false, &mut to);
                start = at;
            }
        } else {
            if waits && block.byte(s[at - 1]) {
                block.end((start >= base).then(|| &s[start..at]), at - start, false, &mut to);
                start = at;
            }
            waits = true;
            at += 1;
        }
    }
    if waits {
        block.byte(s[at - 1]);
    }
    block.end((start >= base).then(|| &s[start..at]), at - start, true, &mut to);
    let (mut a, mut b) = (1u32, 0u32);
    for c in s {
        a = (a + *c as u32) % 65521;
        b = (b + a) % 65521;
    }
    to.out.extend((b << 16 | a).to_be_bytes());
    to.out
}
