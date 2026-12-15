//! Tiny hexadecimal helpers (no dependency, no panic).

/// Lowercase hexadecimal encoding.
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(digit(byte >> 4));
        text.push(digit(byte & 0x0F));
    }
    text
}

fn digit(value: u8) -> char {
    char::from_digit(u32::from(value), 16).unwrap_or('0')
}

/// Decodes exactly `N` bytes from hexadecimal text of either case.
pub(crate) fn decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits: Vec<u8> = text
        .chars()
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect::<Option<_>>()?;
    if digits.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (index, byte) in out.iter_mut().enumerate() {
        let high = digits.get(index * 2)?;
        let low = digits.get(index * 2 + 1)?;
        *byte = (high << 4) | low;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let bytes = [0x00, 0x0F, 0xA5, 0xFF];
        let text = encode(&bytes);
        assert_eq!(text, "000fa5ff");
        assert_eq!(decode::<4>(&text), Some(bytes));
        assert_eq!(decode::<4>("000FA5FF"), Some(bytes));
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(decode::<2>("abc"), None);
        assert_eq!(decode::<2>("abcdef"), None);
        assert_eq!(decode::<2>("zzzz"), None);
        assert_eq!(decode::<2>("ab cd"), None);
        assert_eq!(decode::<2>("ａｂｃｄ"), None);
    }
}
