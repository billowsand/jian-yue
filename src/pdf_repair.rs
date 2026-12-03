//! Rebuilds a classic cross-reference table when a PDF uses a layout that strict
//! parsers reject. CNKI/ReaderEx exports are known to put the first subsection
//! header on the same line as `xref` (and sometimes contain stale/shifted
//! offsets); Hayro's scanner tolerates that, but lopdf does not. The original
//! file and hash are never changed; only an in-memory parse copy is returned.
use std::collections::BTreeMap;

fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn skip_space(data: &[u8], at: &mut usize) {
    while *at < data.len() && is_space(data[*at]) {
        *at += 1;
    }
}

fn parse_number(data: &[u8], at: &mut usize, max_digits: usize) -> Option<u32> {
    let start = *at;
    let mut value = 0u32;
    while *at < data.len() && data[*at].is_ascii_digit() && *at - start < max_digits {
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(data[*at] - b'0'))?;
        *at += 1;
    }
    (*at > start).then_some(value)
}

/// Collect the byte offset of every `N G obj` header that starts a line.
/// Later definitions win, matching incremental updates. Objects inside object
/// streams are not line-start headers and are intentionally left to lopdf.
fn scan_objects(data: &[u8]) -> BTreeMap<u32, (u64, u16)> {
    let mut objects = BTreeMap::new();
    let mut i = 0;
    while i < data.len() {
        if i == 0 || data[i - 1] == b'\n' || data[i - 1] == b'\r' {
            let mut at = i;
            if let Some(number) = parse_number(data, &mut at, 10) {
                let before = at;
                skip_space(data, &mut at);
                if at > before
                    && let Some(generation) = parse_number(data, &mut at, 5)
                {
                    let before = at;
                    skip_space(data, &mut at);
                    if at > before
                        && data[at..].starts_with(b"obj")
                        && (at + 3 >= data.len()
                            || is_space(data[at + 3])
                            || matches!(data[at + 3], b'/' | b'[' | b'<' | b'('))
                    {
                        if number > 0 && generation <= u16::MAX as u32 {
                            objects.insert(number, (i as u64, generation as u16));
                        }
                        i = at + 3;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    objects
}

fn find_trailer_dict(data: &[u8]) -> Option<&[u8]> {
    let at = data.windows(7).rposition(|window| window == b"trailer")?;
    let start = at + data[at..].windows(2).position(|window| window == b"<<")?;
    let mut depth = 0usize;
    let mut i = start;
    while i + 1 < data.len() {
        match data[i] {
            b'(' => {
                i += 1;
                while i < data.len() {
                    match data[i] {
                        b'\\' => i += 2,
                        b')' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'<' if data[i + 1] == b'<' => {
                depth += 1;
                i += 2;
            }
            b'>' if data[i + 1] == b'>' => {
                depth = depth.checked_sub(1)?;
                i += 2;
                if depth == 0 {
                    return Some(&data[start..i]);
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn find_reference(dict: &[u8], key: &[u8]) -> Option<(u32, u16)> {
    let mut from = 0;
    while from + key.len() <= dict.len() {
        let offset = from + dict[from..].windows(key.len()).position(|w| w == key)?;
        let after = offset + key.len();
        if after < dict.len() && is_space(dict[after]) {
            let mut at = after;
            skip_space(dict, &mut at);
            let number = parse_number(dict, &mut at, 10)?;
            let before = at;
            skip_space(dict, &mut at);
            if at > before
                && let Some(generation) = parse_number(dict, &mut at, 5)
            {
                skip_space(dict, &mut at);
                if dict[at..].starts_with(b"R") {
                    return Some((number, generation as u16));
                }
            }
        }
        from = after;
    }
    None
}

/// Return a repaired copy with a freshly built classic xref table, or `None`
/// when the file does not look like a classic-xref PDF or the rebuilt copy
/// still fails to parse.
pub fn rebuild_xref(bytes: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(b"%PDF-") {
        return None;
    }
    // Keep trailing bytes: some linearized writers put page objects after the
    // last %%EOF, and CNKI appends producer XML after it. Appending a fresh
    // xref at the physical end works for both; the last startxref wins.
    let base = bytes;
    let trailer = find_trailer_dict(base);
    if trailer
        .and_then(|dict| find_reference(dict, b"/Encrypt"))
        .is_some()
    {
        return None;
    }
    // Linearized PDFs often keep /Root in the first-page trailer while the
    // final overflow trailer only repeats /Size and /ID. Cross-reference
    // streams have no `trailer` keyword, so fall back to scanning for /Root.
    let root = trailer
        .and_then(|dict| find_reference(dict, b"/Root"))
        .or_else(|| find_reference(base, b"/Root"))?;
    let info = trailer
        .and_then(|dict| find_reference(dict, b"/Info"))
        .or_else(|| find_reference(base, b"/Info"));
    let objects = scan_objects(base);
    let size = objects.keys().next_back().copied()?.checked_add(1)?;
    let xref_at = base.len() + 2;
    let mut xref = format!("xref\r\n0 {size}\r\n");
    for number in 0..size {
        if number == 0 {
            xref.push_str("0000000000 65535 f\r\n");
        } else if let Some((offset, generation)) = objects.get(&number) {
            xref.push_str(&format!("{offset:010} {generation:05} n\r\n"));
        } else {
            xref.push_str("0000000000 65535 f\r\n");
        }
    }
    let info = info
        .map(|(number, generation)| format!(" /Info {number} {generation} R"))
        .unwrap_or_default();
    let mut repaired = base.to_vec();
    repaired.extend_from_slice(b"\r\n");
    repaired.extend_from_slice(xref.as_bytes());
    repaired.extend_from_slice(
        format!(
            "trailer\r\n<< /Size {size} /Root {} {} R{info} >>\r\nstartxref\r\n{xref_at}\r\n%%EOF\r\n",
            root.0, root.1
        )
        .as_bytes(),
    );
    lopdf::Document::load_mem(&repaired).ok()?;
    Some(repaired)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_reference_after_a_number_without_space() {
        let dict = b"<< /Size 1198/Root 1136 0 R/Info 1134 0 R >>";
        assert_eq!(find_reference(dict, b"/Root"), Some((1136, 0)));
        assert_eq!(find_reference(dict, b"/Info"), Some((1134, 0)));
    }

    #[test]
    fn rebuilds_xref_with_subsection_header_on_one_line() {
        let bytes = include_bytes!("../samples/demo.pdf");
        let xref = bytes
            .windows(4)
            .rposition(|window| window == b"xref")
            .expect("sample xref");
        let after = &bytes[xref + 4..];
        let eol = after
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'))
            .expect("xref eol");
        let mut start = eol;
        while start < after.len() && matches!(after[start], b'\r' | b'\n') {
            start += 1;
        }
        let mut broken = bytes[..xref + 4].to_vec();
        broken.push(b' ');
        broken.extend_from_slice(&after[start..]);
        assert!(lopdf::Document::load_mem(&broken).is_err());
        let repaired = rebuild_xref(&broken).expect("rebuilt");
        let parsed = lopdf::Document::load_mem(&repaired).expect("repaired parses");
        assert!(!parsed.get_pages().is_empty());
    }
}
