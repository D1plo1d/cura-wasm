//! CRC-32 as in ZIP, PNG and Ethernet

const TABLE: [u32; 256] = {
    let mut t = [0; 256];
    let mut k = 0;
    while k < 256 {
        let (mut v, mut bit) = (k as u32, 0);
        while bit < 8 {
            v = if v & 1 == 1 { v >> 1 ^ 0xEDB8_8320 } else { v >> 1 };
            bit += 1;
        }
        t[k] = v;
        k += 1;
    }
    t
};

#[derive(Clone, Copy)]
pub struct Crc(u32);
impl Default for Crc {
    fn default() -> Crc {
        Crc(!0)
    }
}
impl Crc {
    pub fn add(&mut self, data: &[u8]) {
        self.0 = data.iter().fold(self.0, |v, b| TABLE[(v as u8 ^ b) as usize] ^ v >> 8);
    }
    pub fn end(self) -> u32 {
        !self.0
    }
}
pub fn crc(data: &[u8]) -> u32 {
    let mut c = Crc::default();
    c.add(data);
    c.end()
}

#[test]
fn as_everywhere() {
    assert_eq!(crc(b"123456789"), 0xCBF4_3926);
}
