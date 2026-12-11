//! Reads the order reference out of an mPAY24 confirmation callback.
//!
//! mPAY24 calls the confirmation URL with `GET` and query parameters such
//! as `TID`, `MPAYTID`, `STATUS` and `PRICE`, without any signature. Only
//! `TID` is taken; every other field is ignored, because evidence comes from
//! a `TransactionStatus` lookup.

/// The `TID` of a callback whose query string (or form body) is `raw`. A
/// leading URL up to `?` is skipped. Returns `None` when `TID` is missing,
/// repeated, empty, longer than 32 characters or holds control characters,
/// when `MPAYTID` is present but not a number, or when the input is not
/// valid percent-encoded UTF-8.
pub(crate) fn tid(raw: &[u8]) -> Option<String> {
    let raw = std::str::from_utf8(raw).ok()?.trim();
    let query = raw.split_once('?').map_or(raw, |(_, query)| query);
    let query = query.split_once('#').map_or(query, |(query, _)| query);
    let mut tid = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value)?;
        match decode(name)?.as_str() {
            "TID" => {
                if tid.replace(value).is_some() {
                    return None;
                }
            }
            "MPAYTID" if !is_number(&value) => return None,
            _ => {}
        }
    }
    tid.filter(|tid| crate::is_text(tid, crate::TID_MAX))
}

/// Non-empty ASCII digits.
pub(crate) fn is_number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Decodes `application/x-www-form-urlencoded` text: `+` is a space and
/// `%XX` a byte.
fn decode(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = char::from(rest.next()?).to_digit(16)?;
                let low = char::from(rest.next()?).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_and_plus() {
        assert_eq!(decode("a%20b+c%C3%A4").as_deref(), Some("a b cä"));
        assert_eq!(decode("%zz"), None);
        assert_eq!(decode("%4"), None);
        assert_eq!(decode("%FF"), None);
    }
}
