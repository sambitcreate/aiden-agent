//! `utils/hash.js`: pi's `shortHash`, over UTF-16 code units like the JavaScript original.

fn imul(a: u32, b: u32) -> u32 {
    a.wrapping_mul(b)
}

fn to_base36(mut n: u32) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut digits = Vec::new();
    while n > 0 {
        let d = (n % 36) as u8;
        digits.push(if d < 10 { b'0' + d } else { b'a' + d - 10 });
        n /= 36;
    }
    digits.reverse();
    String::from_utf8_lossy(&digits).into_owned()
}

/// `shortHash(str)`.
pub fn short_hash(text: &str) -> String {
    let mut h1: u32 = 0xdead_beef;
    let mut h2: u32 = 0x41c6_ce57;
    for ch in text.encode_utf16() {
        let ch = u32::from(ch);
        h1 = imul(h1 ^ ch, 2_654_435_761);
        h2 = imul(h2 ^ ch, 1_597_334_677);
    }
    h1 = imul(h1 ^ (h1 >> 16), 2_246_822_507) ^ imul(h2 ^ (h2 >> 13), 3_266_489_909);
    h2 = imul(h2 ^ (h2 >> 16), 2_246_822_507) ^ imul(h1 ^ (h1 >> 13), 3_266_489_909);
    format!("{}{}", to_base36(h2), to_base36(h1))
}
