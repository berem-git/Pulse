//! Numbers with the separators of the Windows settings, the way .NET formatted them.
use std::sync::LazyLock;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocaleInfoEx(locale: *const u16, kind: u32, data: *mut u16, length: i32) -> i32;
}

/// Between the whole and the decimals, between the thousands.
static SEPARATORS: LazyLock<[String; 2]> = LazyLock::new(|| [(0xE, "."), (0xF, "")].map(|(kind, other)| {
    let mut data = [0u16; 8];
    match unsafe { GetLocaleInfoEx(std::ptr::null(), kind, data.as_mut_ptr(), 8) } {
        length @ 1.. => String::from_utf16_lossy(&data[..length as usize - 1]),
        _ => other.into(),
    }
}));

/// `least`..`most` decimals: 0.### is (0, 3), 0.000 is (3, 3).
pub(crate) fn decimal(value: f64, least: usize, most: usize) -> String {
    plain(value, least, most).replace('.', &SEPARATORS[0])
}

fn plain(value: f64, least: usize, most: usize) -> String {
    // .NET looks at 15 digits and rounds halves away from zero.
    let mut text = format!("{:.most$}", value + value * 1e-15);
    while most > least && text.contains('.') && (text.ends_with('0') && text.len() - text.find('.').unwrap() - 1 > least || text.ends_with('.')) {
        text.pop();
    }
    if text.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') {
        text = text.trim_start_matches('-').into();
    }
    text
}

/// N0, N1 and N2: the thousands are apart, as Windows does it.
pub(crate) fn grouped(value: f64, decimals: usize) -> String {
    group(value, decimals).replace('.', &SEPARATORS[0]).replace('\0', &SEPARATORS[1])
}

fn group(value: f64, decimals: usize) -> String {
    let text = plain(value, decimals, decimals);
    let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
    let (sign, digits) = whole.split_at(whole.len() - whole.trim_start_matches('-').len());
    let mut result = sign.to_string();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            result.push('\0');
        }
        result.push(digit);
    }
    result + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_like_before() {
        for (value, least, most, text) in [(1.25, 0, 1, "1.3"), (2.0, 0, 3, "2"), (1.1, 0, 3, "1.1"), (1.2, 3, 3, "1.200"), (0.5, 0, 0, "1"), (100.0, 0, 2, "100"), (-0.01, 0, 1, "0"), (-0.0996, 3, 3, "-0.100")] {
            assert_eq!(plain(value, least, most), text);
        }
        assert_eq!(group(1234567.891, 2), "1\x00234\x00567.89");
        assert_eq!(group(-999.0, 0), "-999");
    }
}
