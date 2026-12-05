//! R4-08：ISBN-10 / ISBN-13 校验与互相转换。
//!
//! 只认 10 位或 13 位（去掉前缀、连字符、空格后的数字）。13 位必须是
//! 978/979 开头；非法校验位返回 `None`，不猜。

/// 清洗成纯字符：数字保留，ISBN-10 的校验位 `X` 统一大写。
fn compact(raw: &str) -> String {
    raw.chars()
        .filter_map(|c| {
            if c.is_ascii_digit() {
                Some(c)
            } else if c == 'x' || c == 'X' {
                Some('X')
            } else {
                None
            }
        })
        .collect()
}

pub fn isbn10_check_digit(first9: &str) -> Option<char> {
    if first9.len() != 9 || !first9.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let sum: u32 = first9
        .chars()
        .enumerate()
        .map(|(i, c)| (10 - i as u32) * c.to_digit(10).unwrap())
        .sum();
    let rem = (11 - (sum % 11)) % 11;
    Some(if rem == 10 {
        'X'
    } else {
        char::from_digit(rem, 10).unwrap()
    })
}

pub fn is_valid_isbn10(raw: &str) -> bool {
    let s = compact(raw);
    if s.len() != 10 {
        return false;
    }
    let head = &s[..9];
    let Some(expect) = isbn10_check_digit(head) else {
        return false;
    };
    let last = s.chars().nth(9).unwrap();
    expect == last
}

pub fn isbn13_check_digit(first12: &str) -> Option<char> {
    if first12.len() != 12 || !first12.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let sum: u32 = first12
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let d = c.to_digit(10).unwrap();
            if i % 2 == 0 {
                d
            } else {
                d * 3
            }
        })
        .sum();
    let rem = (10 - (sum % 10)) % 10;
    char::from_digit(rem, 10)
}

pub fn is_valid_isbn13(raw: &str) -> bool {
    let s = compact(raw);
    if s.len() != 13 {
        return false;
    }
    if !s.starts_with("978") && !s.starts_with("979") {
        return false;
    }
    let Some(expect) = isbn13_check_digit(&s[..12]) else {
        return false;
    };
    s.chars().nth(12) == Some(expect)
}

/// ISBN-10 → ISBN-13（978 前缀，重算校验位）。
pub fn isbn10_to_13(raw: &str) -> Option<String> {
    if !is_valid_isbn10(raw) {
        return None;
    }
    let s = compact(raw);
    let first12 = format!("978{}", &s[..9]);
    let check = isbn13_check_digit(&first12)?;
    Some(format!("{first12}{check}"))
}

/// 13 → 10；979 前缀没有对应的 ISBN-10，返回 `None`。
pub fn isbn13_to_10(raw: &str) -> Option<String> {
    if !is_valid_isbn13(raw) {
        return None;
    }
    let s = compact(raw);
    if !s.starts_with("978") {
        return None;
    }
    let first9 = &s[3..12];
    let check = isbn10_check_digit(first9)?;
    Some(format!("{first9}{check}"))
}

/// 统一成 13 位；本身是合法 13 位就原样返回，10 位转 13，非法返回 `None`。
pub fn normalize_isbn(raw: &str) -> Option<String> {
    let s = compact(raw);
    match s.len() {
        13 if is_valid_isbn13(&s) => Some(s),
        10 if is_valid_isbn10(&s) => isbn10_to_13(&s),
        _ => None,
    }
}

/// 给人看的短格式（13 位加连字符不好猜前缀，只分组显示）。
pub fn display_isbn(normalized: &str) -> String {
    if normalized.len() == 13 {
        format!(
            "{}-{}-{}-{}",
            &normalized[0..3],
            &normalized[3..6],
            &normalized[6..10],
            &normalized[10..13]
        )
    } else {
        normalized.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_known_numbers() {
        assert!(is_valid_isbn13("9780306406157"));
        assert!(is_valid_isbn10("0306406152"));
        assert!(!is_valid_isbn13("9780306406158"));
        assert!(!is_valid_isbn10("0306406153"));
        assert!(!is_valid_isbn13("1234567890123"), "必须 978/979 开头");
    }

    #[test]
    fn accepts_prefixes_and_separators() {
        assert_eq!(
            normalize_isbn("ISBN 978-0-306-40615-7").as_deref(),
            Some("9780306406157")
        );
        assert_eq!(
            normalize_isbn("0 306 40615 2").as_deref(),
            Some("9780306406157")
        );
        assert_eq!(
            normalize_isbn("（ISBN）978—0306406157").as_deref(),
            Some("9780306406157")
        );
    }

    #[test]
    fn converts_both_directions() {
        assert_eq!(isbn10_to_13("0306406152").as_deref(), Some("9780306406157"));
        assert_eq!(isbn13_to_10("9780306406157").as_deref(), Some("0306406152"));
        assert_eq!(isbn13_to_10("9791234567896"), None, "979 无 ISBN-10");
        assert_eq!(isbn13_to_10("9780306406158"), None, "校验位不对");
    }

    #[test]
    fn x_check_digit() {
        // 097522980X 是合法 ISBN-10
        assert!(is_valid_isbn10("097522980X"));
        assert_eq!(isbn10_to_13("097522980X").as_deref(), Some("9780975229804"));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(normalize_isbn(""), None);
        assert_eq!(normalize_isbn("无 ISBN"), None);
        assert_eq!(normalize_isbn("12345"), None);
        assert_eq!(normalize_isbn("97803064061571"), None);
    }

    #[test]
    fn display_groups() {
        assert_eq!(display_isbn("9780306406157"), "978-030-6406-157");
    }
}
