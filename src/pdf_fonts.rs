//! Repairs only a render copy for unembedded BMP Unicode Chinese CID fonts,
//! mislabeled CFF fonts, and tiny images that carry a high-resolution soft mask.
//! Original document bytes, extracted text, and signature data are never written back.
use crate::model::Issue;
use anyhow::{Context, Result};
use lopdf::{Dictionary, Object, ObjectId, Stream, dictionary};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

pub type PreparedPdf = (Vec<u8>, Vec<Issue>, Vec<String>, bool);

fn is_raw_cff(data: &[u8]) -> bool {
    data.len() > 4
        && data[0] == 1
        && data[1] == 0
        && data[2] >= 4
        && (1..=4).contains(&data[3])
        && usize::from(data[2]) <= data.len()
}

/// Decode one GBK-EUC code (1-byte ASCII or 2-byte GBK) to Unicode.
fn gbk_unicode(code: u32) -> Option<char> {
    if code <= 0x7F {
        return char::from_u32(code);
    }
    if !(0x8140..=0xFEFE).contains(&code) {
        return None;
    }
    let bytes = [(code >> 8) as u8, (code & 0xFF) as u8];
    let (text, had_errors) = encoding_rs::GBK.decode_without_bom_handling(&bytes);
    if had_errors {
        return None;
    }
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

fn collect_string_codes(bytes: &[u8], codes: &mut BTreeSet<u32>) {
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte < 0x80 {
            codes.insert(u32::from(byte));
            i += 1;
        } else if i + 1 < bytes.len() && byte >= 0x81 {
            codes.insert((u32::from(byte) << 8) | u32::from(bytes[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }
}

fn collect_object_codes(object: &Object, codes: &mut BTreeSet<u32>) {
    match object {
        Object::String(bytes, _) => collect_string_codes(bytes, codes),
        Object::Array(array) => {
            for item in array {
                collect_object_codes(item, codes);
            }
        }
        _ => {}
    }
}

/// Collect the character codes that actually occur in text-showing operators
/// and Form XObjects. The ToUnicode map only needs those codes; a full GBK map
/// makes lopdf re-parse tens of thousands of entries for every page/font.
fn collect_used_codes(doc: &lopdf::Document) -> Option<BTreeSet<u32>> {
    let mut codes = BTreeSet::new();
    let mut scan = |data: &[u8]| {
        let Ok(content) = lopdf::content::Content::decode(data) else {
            return;
        };
        for operation in content.operations {
            if !matches!(operation.operator.as_str(), "Tj" | "TJ" | "'" | "\"") {
                continue;
            }
            for operand in &operation.operands {
                collect_object_codes(operand, &mut codes);
            }
        }
    };
    for page in doc.get_pages().values() {
        if let Ok(data) = doc.get_page_content(*page) {
            scan(&data);
        }
    }
    for object in doc.objects.values() {
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Form") {
            continue;
        }
        if let Ok(data) = stream.decompressed_content() {
            scan(&data);
        }
    }
    (!codes.is_empty() && codes.len() <= 20_000).then_some(codes)
}

#[derive(Debug)]
enum CMapToken {
    Hex(Vec<u8>),
    Word(Vec<u8>),
    ArrayStart,
    ArrayEnd,
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn cmap_tokens(data: &[u8]) -> Vec<CMapToken> {
    let mut tokens = vec![];
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        if byte.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if byte == b'%' {
            while i < data.len() && !matches!(data[i], b'\r' | b'\n') {
                i += 1;
            }
            continue;
        }
        if byte == b'<' {
            if data.get(i + 1) == Some(&b'<') {
                tokens.push(CMapToken::Word(b"<<".to_vec()));
                i += 2;
                continue;
            }
            let mut high = None;
            let mut bytes = vec![];
            i += 1;
            while i < data.len() && data[i] != b'>' {
                if let Some(nibble) = hex_value(data[i]) {
                    if let Some(high_nibble) = high.take() {
                        bytes.push((high_nibble << 4) | nibble);
                    } else {
                        high = Some(nibble);
                    }
                }
                i += 1;
            }
            if let Some(high_nibble) = high {
                bytes.push(high_nibble << 4);
            }
            tokens.push(CMapToken::Hex(bytes));
            i += 1;
            continue;
        }
        if byte == b'[' {
            tokens.push(CMapToken::ArrayStart);
            i += 1;
            continue;
        }
        if byte == b']' {
            tokens.push(CMapToken::ArrayEnd);
            i += 1;
            continue;
        }
        if byte == b'(' {
            i += 1;
            while i < data.len() {
                if data[i] == b'\\' {
                    i += 2;
                } else if data[i] == b')' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        let start = i;
        while i < data.len()
            && !data[i].is_ascii_whitespace()
            && !matches!(data[i], b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%')
        {
            i += 1;
        }
        if i > start {
            tokens.push(CMapToken::Word(data[start..i].to_vec()));
        } else {
            i += 1;
        }
    }
    tokens
}

fn code_value(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |value, byte| (value << 8) | u32::from(*byte))
}

fn unicode_from_bytes(bytes: &[u8]) -> Option<char> {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    char::decode_utf16(units).flatten().next()
}

fn increment_utf16(bytes: &[u8], offset: u32) -> Option<char> {
    let (pairs, _) = bytes.as_chunks::<2>();
    let mut units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    let last = units.last_mut()?;
    *last = last.wrapping_add(offset as u16);
    char::decode_utf16(units).flatten().next()
}

/// Parse the common bfchar/bfrange subset of a ToUnicode CMap.
fn parse_tounicode(data: &[u8]) -> BTreeMap<u32, char> {
    let tokens = cmap_tokens(data);
    let mut map = BTreeMap::new();
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            CMapToken::Word(word) if word.as_slice() == b"beginbfchar" => {
                i += 1;
                while i + 1 < tokens.len() {
                    if matches!(&tokens[i], CMapToken::Word(w) if w.as_slice() == b"endbfchar") {
                        i += 1;
                        break;
                    }
                    if let (CMapToken::Hex(source), CMapToken::Hex(target)) =
                        (&tokens[i], &tokens[i + 1])
                    {
                        if source.len() <= 2
                            && let Some(ch) = unicode_from_bytes(target)
                        {
                            map.insert(code_value(source), ch);
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            CMapToken::Word(word) if word.as_slice() == b"beginbfrange" => {
                i += 1;
                while i < tokens.len() {
                    if matches!(&tokens[i], CMapToken::Word(w) if w.as_slice() == b"endbfrange") {
                        i += 1;
                        break;
                    }
                    if i + 1 >= tokens.len() {
                        break;
                    }
                    let (CMapToken::Hex(low), CMapToken::Hex(high)) = (&tokens[i], &tokens[i + 1])
                    else {
                        i += 1;
                        continue;
                    };
                    let low = code_value(low);
                    let high = code_value(high);
                    i += 2;
                    if i >= tokens.len() {
                        break;
                    }
                    match &tokens[i] {
                        CMapToken::Hex(target) => {
                            if high >= low && high - low <= 65535 {
                                for offset in 0..=high - low {
                                    if let Some(ch) = increment_utf16(target, offset) {
                                        map.insert(low + offset, ch);
                                    }
                                }
                            }
                            i += 1;
                        }
                        CMapToken::ArrayStart => {
                            i += 1;
                            let mut offset = 0u32;
                            while i < tokens.len() {
                                match &tokens[i] {
                                    CMapToken::Hex(target) => {
                                        if low + offset <= high
                                            && let Some(ch) = unicode_from_bytes(target)
                                        {
                                            map.insert(low + offset, ch);
                                        }
                                        offset += 1;
                                        i += 1;
                                    }
                                    CMapToken::ArrayEnd => {
                                        i += 1;
                                        break;
                                    }
                                    _ => i += 1,
                                }
                            }
                        }
                        _ => i += 1,
                    }
                }
            }
            _ => i += 1,
        }
    }
    map
}

fn has_jbig2_filter(doc: &lopdf::Document, stream: &Stream) -> bool {
    let Ok(filter) = stream.dict.get(b"Filter") else {
        return false;
    };
    let (_, filter) = doc.dereference(filter).ok().unwrap_or((None, filter));
    match filter {
        Object::Name(name) => name.as_slice() == b"JBIG2Decode",
        Object::Array(filters) => filters
            .iter()
            .any(|filter| filter.as_name().ok() == Some(b"JBIG2Decode")),
        _ => false,
    }
}

fn jbig2_globals(doc: &lopdf::Document, image: &Stream) -> Option<Vec<u8>> {
    let parms = image.dict.get(b"DecodeParms").ok()?;
    let parms = match parms {
        Object::Array(array) => array.first()?,
        other => other,
    };
    let (_, parms) = doc.dereference(parms).ok()?;
    let parms = parms.as_dict().ok()?;
    let (_, globals) = doc.dereference(parms.get(b"JBIG2Globals").ok()?).ok()?;
    let globals = globals.as_stream().ok()?;
    Some(
        globals
            .decompressed_content()
            .unwrap_or_else(|_| globals.content.clone()),
    )
}

struct Jbig2Luma<'a> {
    data: &'a mut [u8],
    position: usize,
}

impl hayro_jbig2::Decoder for Jbig2Luma<'_> {
    fn push_pixel(&mut self, black: bool) {
        if self.position < self.data.len() {
            self.data[self.position] = if black { 0 } else { 255 };
            self.position += 1;
        }
    }

    fn push_pixel_chunk(&mut self, black: bool, chunk_count: u32) {
        let count = (chunk_count as usize * 8).min(self.data.len() - self.position);
        self.data[self.position..self.position + count].fill(if black { 0 } else { 255 });
        self.position += count;
    }

    fn next_line(&mut self) {}
}

fn deflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder
        .write_all(data)
        .ok()
        .and_then(|()| encoder.finish().ok())
}

fn jbig2_stats(doc: &lopdf::Document) -> (usize, u64) {
    let mut count = 0;
    let mut pixels = 0u64;
    for object in doc.objects.values() {
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        if !has_jbig2_filter(doc, stream) {
            continue;
        }
        count += 1;
        let width = stream.dict.get(b"Width").and_then(Object::as_i64).ok();
        let height = stream.dict.get(b"Height").and_then(Object::as_i64).ok();
        if let (Some(width), Some(height)) = (width, height)
            && width > 0
            && height > 0
        {
            pixels = pixels.saturating_add(width as u64 * height as u64);
        }
    }
    (count, pixels)
}

/// Hayro 0.4 cannot decode JBIG2. Decode scanned-page images once in the render
/// copy, or replace them with a white placeholder if the stream is unsupported,
/// so a single JBIG2 image cannot make the whole page hang.
fn repair_jbig2_images(work: &mut lopdf::Document, original: &lopdf::Document) -> (usize, usize) {
    let candidates: Vec<ObjectId> = original
        .objects
        .iter()
        .filter_map(|(id, object)| {
            let stream = object.as_stream().ok()?;
            has_jbig2_filter(original, stream).then_some(*id)
        })
        .collect();
    let mut repaired = 0;
    let mut failed = 0;
    for id in candidates {
        let Ok(image) = original.get_object(id).and_then(Object::as_stream) else {
            continue;
        };
        let width = image.dict.get(b"Width").and_then(Object::as_i64).ok();
        let height = image.dict.get(b"Height").and_then(Object::as_i64).ok();
        let (Some(width), Some(height)) = (width, height) else {
            continue;
        };
        if width <= 0 || height <= 0 || width as u64 * height as u64 > 16_000_000 {
            continue;
        }
        let (width, height) = (width as u32, height as u32);
        let data = image.content.clone();
        let globals = jbig2_globals(original, image);
        let decoded = hayro_jbig2::Image::new_embedded(&data, globals.as_deref())
            .or_else(|_| hayro_jbig2::Image::new(&data));
        let mut pixels = vec![255u8; width as usize * height as usize];
        let ok = decoded.is_ok_and(|decoded| {
            let mut sink = Jbig2Luma {
                data: &mut pixels,
                position: 0,
            };
            decoded.decode(&mut sink).is_ok()
        });
        let target = work
            .get_object_mut(id)
            .and_then(Object::as_stream_mut)
            .expect("image still exists");
        if ok {
            let compressed = deflate(&pixels);
            if let Some(compressed) = compressed {
                target.content = compressed;
                target.dict.set("Filter", "FlateDecode");
            } else {
                target.content = pixels;
                target.dict.remove(b"Filter");
            }
            target.dict.set("BitsPerComponent", 8);
            target.dict.set("ColorSpace", "DeviceGray");
            target.dict.remove(b"ImageMask");
            target.dict.remove(b"DecodeParms");
            repaired += 1;
        } else {
            // A blank placeholder avoids an infinite/very slow render loop.
            let row = (width as usize).div_ceil(8);
            let white = vec![0xFFu8; row * height as usize];
            target.content = white;
            target.dict.remove(b"Filter");
            target.dict.remove(b"DecodeParms");
            target.dict.set("BitsPerComponent", 1);
            target.dict.set("ColorSpace", "DeviceGray");
            target.dict.remove(b"ImageMask");
            failed += 1;
        }
        target.dict.set("Width", i64::from(width));
        target.dict.set("Height", i64::from(height));
        let length = target.content.len() as i64;
        target.dict.set("Length", length);
    }
    (repaired, failed)
}

fn to_unicode_program(entries: &BTreeMap<u32, char>) -> String {
    let mut program = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let entries: Vec<_> = entries.iter().collect();
    for chunk in entries.chunks(100) {
        program.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (code, ch) in chunk {
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let target = units
                .iter()
                .map(|unit| format!("{unit:04X}"))
                .collect::<String>();
            program.push_str(&format!("<{code:04X}> <{target}>\n"));
        }
        program.push_str("endbfchar\n");
    }
    program.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    program
}

/// Some producers write ToUnicode CMaps that lopdf rejects. Rewrite them into a
/// minimal bfchar-only CMap for Identity-H fonts, where source codes are CIDs.
fn sanitize_identity_tounicode(work: &mut lopdf::Document, original: &lopdf::Document) -> usize {
    let candidates: Vec<(ObjectId, ObjectId)> = original
        .objects
        .iter()
        .filter_map(|(id, object)| {
            let font = object.as_dict().ok()?;
            if font.get(b"Type").and_then(Object::as_name).ok() != Some(b"Font")
                || font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0")
                || font.get(b"Encoding").and_then(Object::as_name).ok() != Some(b"Identity-H")
            {
                return None;
            }
            if font.get_font_encoding(original).is_ok() {
                return None;
            }
            let Object::Reference(to_unicode) = font.get(b"ToUnicode").ok()? else {
                return None;
            };
            Some((*id, *to_unicode))
        })
        .collect();
    let mut sanitized = 0;
    for (font_id, to_unicode) in candidates {
        let Ok(stream) = original.get_object(to_unicode).and_then(Object::as_stream) else {
            continue;
        };
        let data = stream
            .decompressed_content()
            .unwrap_or_else(|_| stream.content.clone());
        let map = parse_tounicode(&data);
        if map.is_empty() {
            continue;
        }
        let replacement = work.add_object(Stream::new(
            Dictionary::new(),
            to_unicode_program(&map).into_bytes(),
        ));
        if let Ok(font) = work.get_object_mut(font_id).and_then(Object::as_dict_mut) {
            font.set("ToUnicode", Object::Reference(replacement));
            sanitized += 1;
        }
    }
    sanitized
}

fn gbk_cmap_program() -> String {
    "/CIDInit /ProcSet findresource begin\n\
     12 dict begin\n\
     begincmap\n\
     /CMapName /JianYue-GBK-H def\n\
     /CMapType 2 def\n\
     2 begincodespacerange\n\
     <00> <7F>\n\
     <8140> <FEFE>\n\
     endcodespacerange\n\
     1 begincidrange\n\
     <00> <7F> 0\n\
     endcidrange\n\
     1 begincidrange\n\
     <8140> <FEFE> 33088\n\
     endcidrange\n\
     endcmap\n\
     CMapName currentdict /CMap defineresource pop\n\
     end\n\
     end\n"
        .to_string()
}

fn gbk_to_unicode_program(entries: &[(u32, char)]) -> String {
    let mut program = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         2 begincodespacerange\n\
         <00> <7F>\n\
         <8140> <FEFE>\n\
         endcodespacerange\n",
    );
    for chunk in entries.chunks(100) {
        program.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (code, ch) in chunk {
            let source = if *code <= 0x7F {
                format!("<{code:02X}>")
            } else {
                format!("<{code:04X}>")
            };
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let target = units
                .iter()
                .map(|unit| format!("{unit:04X}"))
                .collect::<String>();
            program.push_str(&format!("{source} <{target}>\n"));
        }
        program.push_str("endbfchar\n");
    }
    program.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    program
}

fn supports_image_expansion(doc: &lopdf::Document, stream: &Stream) -> bool {
    let supported = |name: &[u8]| {
        matches!(
            name,
            b"FlateDecode"
                | b"LZWDecode"
                | b"ASCIIHexDecode"
                | b"ASCII85Decode"
                | b"RunLengthDecode"
        )
    };
    match stream.dict.get(b"Filter") {
        Err(_) => true,
        Ok(filter) => match doc.dereference(filter).ok().map(|(_, filter)| filter) {
            Some(Object::Name(name)) => supported(name),
            Some(Object::Array(filters)) => filters
                .iter()
                .all(|filter| filter.as_name().ok().is_some_and(supported)),
            _ => false,
        },
    }
}

fn color_components(doc: &lopdf::Document, obj: &Object) -> Option<u32> {
    let (_, obj) = doc.dereference(obj).ok()?;
    match obj {
        Object::Name(name) => match name.as_slice() {
            b"DeviceGray" => Some(1),
            b"DeviceRGB" => Some(3),
            b"DeviceCMYK" => Some(4),
            _ => None,
        },
        Object::Array(array) => {
            let first = array.first()?.as_name().ok()?;
            match first {
                b"Indexed" => Some(1),
                b"CalGray" => Some(1),
                b"CalRGB" | b"Lab" => Some(3),
                b"Separation" => Some(1),
                b"DeviceN" => doc
                    .dereference(array.get(1)?)
                    .ok()?
                    .1
                    .as_array()
                    .ok()
                    .map(|names| names.len() as u32),
                b"ICCBased" => doc
                    .dereference(array.get(1)?)
                    .ok()?
                    .1
                    .as_stream()
                    .ok()?
                    .dict
                    .get(b"N")
                    .and_then(Object::as_i64)
                    .ok()
                    .and_then(|n| (1..=4).contains(&n).then_some(n as u32)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn image_sample(
    data: &[u8],
    row_bytes: usize,
    y: usize,
    x: usize,
    component: usize,
    components: usize,
    bits: usize,
) -> u32 {
    let index = x * components + component;
    match bits {
        8 => u32::from(data[y * row_bytes + index]),
        16 => {
            let offset = y * row_bytes + index * 2;
            (u32::from(data[offset]) << 8) | u32::from(data[offset + 1])
        }
        _ => {
            let bit = index * bits;
            let shift = 8 - bits - (bit % 8);
            (u32::from(data[y * row_bytes + bit / 8]) >> shift) & ((1u32 << bits) - 1)
        }
    }
}

fn put_image_sample(
    row: &mut [u8],
    x: usize,
    component: usize,
    components: usize,
    bits: usize,
    value: u32,
) {
    let index = x * components + component;
    match bits {
        8 => row[index] = value as u8,
        16 => {
            row[index * 2] = (value >> 8) as u8;
            row[index * 2 + 1] = value as u8;
        }
        _ => {
            let bit = index * bits;
            let shift = 8 - bits - (bit % 8);
            row[bit / 8] |= (value as u8) << shift;
        }
    }
}

/// PowerPoint 等导出器会把文字/图标画成“2x2 底图 + 高分辨率 SMask”。Hayro 0.4
/// 按底图尺寸采样 SMask，遮罩被压成几个色块，文字就变成方块。这里在内存阅读
/// 副本中把很小的底图按遮罩分辨率做最近邻放大，使两张图尺寸一致；原文件不变。
fn repair_tiny_soft_mask_images(work: &mut lopdf::Document, original: &lopdf::Document) -> usize {
    let candidates: Vec<(ObjectId, ObjectId)> = original
        .objects
        .iter()
        .filter_map(|(id, obj)| {
            let stream = obj.as_stream().ok()?;
            if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Image") {
                return None;
            }
            let Object::Reference(smask) = stream.dict.get(b"SMask").ok()? else {
                return None;
            };
            Some((*id, *smask))
        })
        .collect();
    let mut repaired = 0;
    for (image_id, smask_id) in candidates {
        let Ok(image) = original.get_object(image_id).and_then(Object::as_stream) else {
            continue;
        };
        let Ok(mask) = original.get_object(smask_id).and_then(Object::as_stream) else {
            continue;
        };
        let num = |dict: &Dictionary, key: &[u8]| dict.get(key).and_then(Object::as_i64).ok();
        let (Some(iw), Some(ih)) = (num(&image.dict, b"Width"), num(&image.dict, b"Height")) else {
            continue;
        };
        let (Some(sw), Some(sh)) = (num(&mask.dict, b"Width"), num(&mask.dict, b"Height")) else {
            continue;
        };
        if iw <= 0 || ih <= 0 || sw < iw || sh < ih {
            continue;
        }
        let source_pixels = iw as u64 * ih as u64;
        let target_pixels = sw as u64 * sh as u64;
        if source_pixels > 65536
            || target_pixels > 16_000_000
            || target_pixels <= source_pixels.saturating_mul(2)
        {
            continue;
        }
        let Some(components) = image
            .dict
            .get(b"ColorSpace")
            .ok()
            .and_then(|cs| color_components(original, cs))
        else {
            continue;
        };
        let bits = num(&image.dict, b"BitsPerComponent").unwrap_or(8);
        if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
            continue;
        }
        if !supports_image_expansion(original, image) {
            continue;
        }
        let data = if image.dict.has(b"Filter") {
            let Ok(data) = image.decompressed_content() else {
                continue;
            };
            data
        } else {
            image.content.clone()
        };
        let source_row = (iw as usize * components as usize * bits as usize).div_ceil(8);
        if data.len() < source_row * ih as usize {
            continue;
        }
        let target_row = (sw as usize * components as usize * bits as usize).div_ceil(8);
        let mut rows: Vec<Option<Vec<u8>>> = vec![None; ih as usize];
        let mut output = Vec::with_capacity(target_row * sh as usize);
        for y in 0..sh as usize {
            let source_y = y * ih as usize / sh as usize;
            if rows[source_y].is_none() {
                let mut row = vec![0u8; target_row];
                for x in 0..sw as usize {
                    let source_x = x * iw as usize / sw as usize;
                    for component in 0..components as usize {
                        let value = image_sample(
                            &data,
                            source_row,
                            source_y,
                            source_x,
                            component,
                            components as usize,
                            bits as usize,
                        );
                        put_image_sample(
                            &mut row,
                            x,
                            component,
                            components as usize,
                            bits as usize,
                            value,
                        );
                    }
                }
                rows[source_y] = Some(row);
            }
            output.extend_from_slice(rows[source_y].as_ref().expect("row was built"));
        }
        let compressed = {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder
                .write_all(&output)
                .ok()
                .and_then(|()| encoder.finish().ok())
        };
        let target = work
            .get_object_mut(image_id)
            .and_then(Object::as_stream_mut)
            .expect("image still exists");
        if let Some(compressed) = compressed {
            target.content = compressed;
            target.dict.set("Filter", "FlateDecode");
        } else {
            target.content = output;
            target.dict.remove(b"Filter");
        }
        target.dict.set("Width", sw);
        target.dict.set("Height", sh);
        target.dict.remove(b"DecodeParms");
        target.dict.remove(b"DL");
        let length = target.content.len() as i64;
        target.dict.set("Length", length);
        repaired += 1;
    }
    repaired
}

pub fn prepare(original: &lopdf::Document, bytes: &[u8]) -> Result<PreparedPdf> {
    let trace = crate::document::OpenTrace::start();
    let mut work = original.clone();
    trace.mark("prepare clone");
    let mut issues = vec![];
    let mut limitations = vec![];
    let mut replacements = vec![];
    let mut gbk_replacements = vec![];
    let mut identity_replacements = vec![];
    for (id, obj) in &original.objects {
        let Ok(font) = obj.as_dict() else { continue };
        if font.get(b"Type").and_then(Object::as_name).ok() != Some(b"Font") {
            continue;
        }
        if font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0") {
            continue;
        }
        let Some(desc) = font
            .get(b"DescendantFonts")
            .ok()
            .and_then(|a| a.as_array().ok())
            .and_then(|a| a.first())
            .and_then(|o| original.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())
        else {
            continue;
        };
        let embedded = desc
            .get(b"FontDescriptor")
            .ok()
            .and_then(|o| original.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())
            .is_some_and(|f| {
                [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                    .iter()
                    .any(|name| f.has(name))
            });
        if embedded {
            continue;
        }
        let encoding = font
            .get(b"Encoding")
            .and_then(Object::as_name)
            .ok()
            .unwrap_or(b"unknown");
        let name = font
            .get(b"BaseFont")
            .and_then(Object::as_name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_default();
        if matches!(encoding, b"UniGB-UCS2-H" | b"UniGB-UTF16-H") {
            replacements.push((*id, font.clone(), desc.clone()));
            issues.push(Issue{severity:"info".into(),clause:"PDF".into(),location:format!("字体 {name}"),message:"未嵌入中文字体；在内存中的阅读副本使用内置 Noto Sans SC 替代，原文件保持不变。替代字体的字形可能与原字体不同。".into()});
        } else if matches!(encoding, b"GBK-EUC-H") {
            gbk_replacements.push((*id, font.clone()));
            issues.push(Issue{severity:"info".into(),clause:"PDF".into(),location:format!("字体 {name}"),message:"未嵌入中文字体，编码 GBK-EUC-H；在内存中的阅读副本按 GBK 映射使用内置 Noto Sans SC 替代，原文件保持不变。".into()});
        } else if matches!(encoding, b"Identity-H") {
            let unicode = font
                .get(b"ToUnicode")
                .ok()
                .and_then(|o| original.dereference(o).ok())
                .and_then(|(_, o)| o.as_stream().ok())
                .map(|stream| {
                    stream
                        .decompressed_content()
                        .unwrap_or_else(|_| stream.content.clone())
                })
                .map(|data| parse_tounicode(&data))
                .unwrap_or_default();
            if unicode.is_empty() {
                let msg = format!(
                    "PDF 字体 {name} 未嵌入，编码 Identity-H 且无可用 ToUnicode 映射，相关文字可能缺失"
                );
                limitations.push(msg.clone());
                issues.push(Issue {
                    severity: "warning".into(),
                    clause: "PDF".into(),
                    location: format!("字体对象 {}", id.0),
                    message: msg,
                });
            } else {
                identity_replacements.push((*id, font.clone(), unicode));
                issues.push(Issue{severity:"info".into(),clause:"PDF".into(),location:format!("字体 {name}"),message:"未嵌入中文字体，编码 Identity-H；已按 ToUnicode 映射在内存阅读副本中使用内置 Noto Sans SC 替代，原文件保持不变。".into()});
            }
        } else {
            let msg = format!(
                "PDF 字体 {name} 未嵌入，编码 {} 暂不支持替代，相关文字可能缺失",
                String::from_utf8_lossy(encoding)
            );
            limitations.push(msg.clone());
            issues.push(Issue {
                severity: "warning".into(),
                clause: "PDF".into(),
                location: format!("字体对象 {}", id.0),
                message: msg,
            });
        }
    }
    // WPS 等生成器有时把裸 CFF 字体写进 /FontFile2（规范要求 TrueType）。
    // hayro 只按 /FontFile2 走 TrueType 解析，字体会静默丢失。阅读副本里把它
    // 改名为 /FontFile3 并标成 CIDFontType0C，原文件不变。
    trace.mark("font scan");
    let mut raw_cff = vec![];
    for (id, obj) in &original.objects {
        let Ok(desc) = obj.as_dict() else { continue };
        if desc.get(b"Type").and_then(Object::as_name).ok() != Some(b"FontDescriptor")
            || desc.has(b"FontFile3")
        {
            continue;
        }
        let Some(stream_id) = desc
            .get(b"FontFile2")
            .ok()
            .and_then(|o| o.as_reference().ok())
        else {
            continue;
        };
        let Ok(stream) = original.get_object(stream_id).and_then(Object::as_stream) else {
            continue;
        };
        let data = stream
            .decompressed_content()
            .unwrap_or_else(|_| stream.content.clone());
        if !is_raw_cff(&data) {
            continue;
        }
        let name = desc
            .get(b"FontName")
            .and_then(Object::as_name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_default();
        raw_cff.push((*id, stream_id, name));
    }
    for (desc_id, stream_id, name) in &raw_cff {
        if let Ok(stream) = work
            .get_object_mut(*stream_id)
            .and_then(Object::as_stream_mut)
        {
            stream.dict.set("Subtype", "CIDFontType0C");
        }
        if let Ok(desc) = work.get_object_mut(*desc_id).and_then(Object::as_dict_mut) {
            desc.remove(b"FontFile2");
            desc.set("FontFile3", Object::Reference(*stream_id));
        }
        issues.push(Issue {
            severity: "info".into(),
            clause: "PDF".into(),
            location: format!("字体 {name}"),
            message: "字体文件以 FontFile2 嵌入但内容为 CFF；已在内存阅读副本中按 CIDFontType0C 修正，原文件保持不变。".into(),
        });
    }
    let repaired_images = repair_tiny_soft_mask_images(&mut work, original);
    trace.mark("soft-mask images");
    if repaired_images > 0 {
        issues.push(Issue {
            severity: "info".into(),
            clause: "PDF".into(),
            location: "图像".into(),
            message: format!(
                "检测到 {repaired_images} 个低分辨率底图叠加高分辨率软遮罩的文字/图标图像；已在内存阅读副本中按遮罩分辨率重建，原文件保持不变。"
            ),
        });
    }
    let (jbig2_count, jbig2_pixels) = jbig2_stats(original);
    trace.mark("jbig2 stats");
    let (repaired_jbig2, failed_jbig2, _skipped_jbig2) = if jbig2_count > 50
        || jbig2_pixels > 64_000_000
    {
        issues.push(Issue {
                severity: "warning".into(),
                clause: "PDF".into(),
                location: "图像".into(),
                message: format!(
                    "检测到 {jbig2_count} 个 JBIG2 扫描图像；为避免打开过慢，未预解码，部分扫描页可能显示不完整。"
                ),
            });
        (0, 0, jbig2_count)
    } else {
        let (repaired, failed) = repair_jbig2_images(&mut work, original);
        (repaired, failed, 0)
    };
    trace.mark("jbig2 decode");
    if repaired_jbig2 > 0 {
        issues.push(Issue {
            severity: "info".into(),
            clause: "PDF".into(),
            location: "图像".into(),
            message: format!(
                "检测到 {repaired_jbig2} 个 JBIG2 扫描图像；已在内存阅读副本中解码，原文件保持不变。"
            ),
        });
    }
    if failed_jbig2 > 0 {
        issues.push(Issue {
            severity: "warning".into(),
            clause: "PDF".into(),
            location: "图像".into(),
            message: format!(
                "{failed_jbig2} 个 JBIG2 图像解码失败，已在阅读副本中用空白占位；原文件保持不变。"
            ),
        });
    }
    let sanitized_tounicode = sanitize_identity_tounicode(&mut work, original);
    trace.mark("tounicode sanitize");
    if sanitized_tounicode > 0 {
        issues.push(Issue {
            severity: "info".into(),
            clause: "PDF".into(),
            location: "字体".into(),
            message: format!(
                "已规范化 {sanitized_tounicode} 个 Identity-H 字体的 ToUnicode 映射；文字提取使用修复后的副本。"
            ),
        });
    }
    if replacements.is_empty()
        && gbk_replacements.is_empty()
        && identity_replacements.is_empty()
        && raw_cff.is_empty()
        && repaired_images == 0
        && repaired_jbig2 == 0
        && failed_jbig2 == 0
        && sanitized_tounicode == 0
    {
        return Ok((bytes.to_vec(), issues, limitations, false));
    }
    let text_repaired = !gbk_replacements.is_empty() || sanitized_tounicode > 0;
    let used_codes = if gbk_replacements.is_empty() {
        None
    } else {
        collect_used_codes(original)
    };
    if !replacements.is_empty() || !gbk_replacements.is_empty() || !identity_replacements.is_empty()
    {
        let face =
            ttf_parser::Face::parse(crate::fonts::DEFAULT_CJK, 0).context("内置中文字体损坏")?;
        let font_file = work.add_object(Stream::new(
            dictionary! {"Length1"=>crate::fonts::DEFAULT_CJK.len()as i64},
            crate::fonts::DEFAULT_CJK.to_vec(),
        ));
        let descriptor=work.add_object(dictionary!{"Type"=>"FontDescriptor","FontName"=>"NotoSansSC-Regular","Flags"=>4,"FontBBox"=>vec![Object::Integer(-1000),Object::Integer(-1000),Object::Integer(2000),Object::Integer(2000)],"ItalicAngle"=>0,"Ascent"=>1160,"Descent"=>-288,"CapHeight"=>733,"StemV"=>80,"FontFile2"=>font_file});
        if !replacements.is_empty() {
            let mut mapping = vec![0u8; 65536 * 2];
            let mut widths: Vec<Object> = vec![];
            for value in 0..=65535u32 {
                if let Some(glyph) = char::from_u32(value).and_then(|c| face.glyph_index(c)) {
                    let width = face.glyph_hor_advance(glyph).unwrap_or(face.units_per_em()) as i64
                        * 1000
                        / face.units_per_em() as i64;
                    if width != 1000 {
                        widths.push(Object::Integer(value as i64));
                        widths.push(Object::Array(vec![Object::Integer(width)]));
                    }
                    mapping[value as usize * 2..value as usize * 2 + 2]
                        .copy_from_slice(&glyph.0.to_be_bytes());
                }
            }
            let gid_map = work.add_object(Stream::new(Dictionary::new(), mapping));
            for (id, mut font, mut desc) in replacements {
                desc.set("Type", "Font");
                desc.set("Subtype", "CIDFontType2");
                desc.set("BaseFont", "NotoSansSC-Regular");
                desc.set("CIDSystemInfo",dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0});
                desc.set("FontDescriptor", descriptor);
                desc.set("CIDToGIDMap", gid_map);
                // In a UniGB-UCS2/UTF16 PDF content codes are BMP Unicode; remapping the
                // render copy to Identity-H lets the explicit CIDToGIDMap select glyphs.
                // Original W tables are keyed by Adobe-GB1 CID and must not be reused.
                desc.remove(b"W");
                desc.remove(b"W2");
                desc.set("DW", 1000);
                desc.set("W", Object::Array(widths.clone()));
                let desc_id = work.add_object(desc);
                font.set("DescendantFonts", vec![Object::Reference(desc_id)]);
                font.set("Encoding", "Identity-H");
                work.objects.insert(id, Object::Dictionary(font));
            }
        }
        if !gbk_replacements.is_empty() {
            // GBK-EUC-H uses 1-byte ASCII and 2-byte GBK codes. Keep the content
            // codes unchanged: a custom CMap maps each code to the same CID, and
            // CIDToGIDMap/W translate those CIDs to Noto glyphs and widths.
            let mut mapping = vec![0u8; 65536 * 2];
            let mut widths: Vec<Object> = vec![];
            let mut unicode: Vec<(u32, char)> = vec![];
            for code in 1..=0xFFFFu32 {
                let Some(ch) = gbk_unicode(code) else {
                    continue;
                };
                if code <= 0x7E
                    || used_codes
                        .as_ref()
                        .is_none_or(|codes| codes.contains(&code))
                {
                    unicode.push((code, ch));
                }
                if let Some(glyph) = face.glyph_index(ch) {
                    let width = face.glyph_hor_advance(glyph).unwrap_or(face.units_per_em()) as i64
                        * 1000
                        / face.units_per_em() as i64;
                    if width != 1000 {
                        widths.push(Object::Integer(code as i64));
                        widths.push(Object::Array(vec![Object::Integer(width)]));
                    }
                    mapping[code as usize * 2..code as usize * 2 + 2]
                        .copy_from_slice(&glyph.0.to_be_bytes());
                }
            }
            let gbk_gid_map = work.add_object(Stream::new(Dictionary::new(), mapping));
            let gbk_encoding = work.add_object(Stream::new(
                dictionary! {"Type"=>"CMap","CMapName"=>"JianYue-GBK-H"},
                gbk_cmap_program().into_bytes(),
            ));
            let gbk_to_unicode = work.add_object(Stream::new(
                Dictionary::new(),
                gbk_to_unicode_program(&unicode).into_bytes(),
            ));
            let gbk_desc = work.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "CIDFontType2",
                "BaseFont" => "NotoSansSC-Regular",
                "CIDSystemInfo" => dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
                "FontDescriptor" => descriptor,
                "CIDToGIDMap" => gbk_gid_map,
                "DW" => 1000,
                "W" => Object::Array(widths),
            });
            for (id, mut font) in gbk_replacements {
                font.set("BaseFont", "NotoSansSC-Regular");
                font.set("Encoding", Object::Reference(gbk_encoding));
                font.set("DescendantFonts", vec![Object::Reference(gbk_desc)]);
                font.set("ToUnicode", Object::Reference(gbk_to_unicode));
                work.objects.insert(id, Object::Dictionary(font));
            }
        }
        if !identity_replacements.is_empty() {
            // Identity-H CIDs are font-specific, so each replaced font gets its
            // own CIDToGIDMap built from that font's ToUnicode CMap.
            for (id, mut font, unicode) in identity_replacements {
                let mut mapping = vec![0u8; 65536 * 2];
                let mut widths: Vec<Object> = vec![];
                for (code, ch) in &unicode {
                    if *code > 0xFFFF {
                        continue;
                    }
                    if let Some(glyph) = face.glyph_index(*ch) {
                        let width = face.glyph_hor_advance(glyph).unwrap_or(face.units_per_em())
                            as i64
                            * 1000
                            / face.units_per_em() as i64;
                        if width != 1000 {
                            widths.push(Object::Integer(*code as i64));
                            widths.push(Object::Array(vec![Object::Integer(width)]));
                        }
                        mapping[*code as usize * 2..*code as usize * 2 + 2]
                            .copy_from_slice(&glyph.0.to_be_bytes());
                    }
                }
                let gid_map = work.add_object(Stream::new(Dictionary::new(), mapping));
                let desc = work.add_object(dictionary! {
                    "Type" => "Font",
                    "Subtype" => "CIDFontType2",
                    "BaseFont" => "NotoSansSC-Regular",
                    "CIDSystemInfo" => dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
                    "FontDescriptor" => descriptor,
                    "CIDToGIDMap" => gid_map,
                    "DW" => 1000,
                    "W" => Object::Array(widths),
                });
                font.set("BaseFont", "NotoSansSC-Regular");
                font.set("Encoding", "Identity-H");
                font.set("DescendantFonts", vec![Object::Reference(desc)]);
                work.objects.insert(id, Object::Dictionary(font));
            }
        }
    }
    let mut result = vec![];
    work.save_to(&mut result)?;
    trace.mark("prepare save");
    Ok((result, issues, limitations, text_repaired))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object, Stream, dictionary};

    #[test]
    fn detects_bare_cff_headers_only() {
        assert!(is_raw_cff(&[1, 0, 4, 3, 0, 0]));
        assert!(!is_raw_cff(b"OTTO...."));
        assert!(!is_raw_cff(&[0, 1, 0, 0, 0, 0]));
    }

    #[test]
    fn retags_raw_cff_fontfile2_in_the_render_copy() {
        let mut doc = Document::with_version("1.4");
        let stream_id = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            vec![1, 0, 4, 3, 0, 0, 0, 0],
        ));
        let desc_id = doc.add_object(dictionary! {
            "Type" => Object::Name(b"FontDescriptor".to_vec()),
            "FontName" => Object::Name(b"TestCFF".to_vec()),
            "FontFile2" => Object::Reference(stream_id),
        });
        let (out, issues, _, _) = prepare(&doc, b"").unwrap();
        assert!(issues.iter().any(|i| i.message.contains("CIDFontType0C")));
        let fixed = Document::load_mem(&out).unwrap();
        let desc = fixed.get_object(desc_id).unwrap().as_dict().unwrap();
        assert!(desc.has(b"FontFile3"));
        assert!(!desc.has(b"FontFile2"));
        let stream = fixed.get_object(stream_id).unwrap().as_stream().unwrap();
        assert_eq!(
            stream.dict.get(b"Subtype").unwrap().as_name().unwrap(),
            b"CIDFontType0C"
        );
    }

    #[test]
    fn parses_tounicode_bfchar_and_bfrange() {
        let data = br#"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
2 beginbfchar
<0001> <4E00>
<0002> <4E8C>
endbfchar
1 beginbfrange
<0010> <0012> <0030>
endbfrange
1 beginbfrange
<0020> <0021> [<4E09> <56DB>]
endbfrange
endcmap
end
end"#;
        let map = parse_tounicode(data);
        assert_eq!(map.get(&0x0001), Some(&'一'));
        assert_eq!(map.get(&0x0002), Some(&'二'));
        assert_eq!(map.get(&0x0010), Some(&'0'));
        assert_eq!(map.get(&0x0011), Some(&'1'));
        assert_eq!(map.get(&0x0012), Some(&'2'));
        assert_eq!(map.get(&0x0020), Some(&'三'));
        assert_eq!(map.get(&0x0021), Some(&'四'));
    }

    #[test]
    fn replaces_unembedded_identity_h_font_from_tounicode() {
        let mut doc = Document::with_version("1.4");
        let content = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 720 Td <0001> Tj ET".to_vec(),
        ));
        let to_unicode = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            br#"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<0001> <4E00>
endbfchar
endcmap
end
end"#
                .to_vec(),
        ));
        let fd = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "SimSun",
            "Flags" => 4,
        });
        let desc = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "SimSun",
            "FontDescriptor" => Object::Reference(fd),
        });
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "SimSun",
            "Encoding" => "Identity-H",
            "ToUnicode" => Object::Reference(to_unicode),
            "DescendantFonts" => vec![Object::Reference(desc)],
        });
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ]),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(font) },
            },
            "Contents" => Object::Reference(content),
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1i64,
        });
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages),
        });
        doc.trailer.set("Root", Object::Reference(catalog));

        let (out, issues, _, _) = prepare(&doc, b"").unwrap();
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("Identity-H"))
        );
        let fixed = Document::load_mem(&out).unwrap();
        let font = fixed.get_object(font).unwrap().as_dict().unwrap();
        let descendant = font
            .get(b"DescendantFonts")
            .unwrap()
            .as_array()
            .unwrap()
            .first()
            .unwrap()
            .as_reference()
            .unwrap();
        let descendant = fixed.get_object(descendant).unwrap().as_dict().unwrap();
        assert!(descendant.has(b"CIDToGIDMap"));
    }

    #[test]
    fn replaces_unembedded_gbk_font_and_keeps_text_extractable() {
        let mut doc = Document::with_version("1.4");
        let content = doc.add_object(Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 720 Td <B0A1> Tj ET".to_vec(),
        ));
        let fd = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "EU-BZ",
            "Flags" => 4,
        });
        let desc = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "EU-BZ",
            "FontDescriptor" => Object::Reference(fd),
        });
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "EU-BZ",
            "Encoding" => "GBK-EUC-H",
            "DescendantFonts" => vec![Object::Reference(desc)],
        });
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ]),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(font) },
            },
            "Contents" => Object::Reference(content),
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1i64,
        });
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages),
        });
        doc.trailer.set("Root", Object::Reference(catalog));

        let (out, issues, _, text_repaired) = prepare(&doc, b"").unwrap();
        assert!(text_repaired);
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("GBK-EUC-H"))
        );
        let fixed = Document::load_mem(&out).unwrap();
        assert_eq!(fixed.extract_text(&[1]).unwrap().trim(), "啊");
    }

    #[test]
    fn upscales_tiny_image_to_soft_mask_resolution() {
        let mut doc = Document::with_version("1.4");
        let mask_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 4i64,
                "Height" => 4i64,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 1i64,
            },
            vec![0b1111_0000, 0b0000_1111, 0b1111_0000, 0b0000_1111],
        ));
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 2i64,
                "Height" => 2i64,
                "ColorSpace" => Object::Array(vec![
                    Object::Name(b"Indexed".to_vec()),
                    Object::Name(b"DeviceRGB".to_vec()),
                    Object::Integer(1),
                    Object::string_literal(vec![0u8, 0, 0, 255, 255, 255]),
                ]),
                "BitsPerComponent" => 1i64,
                "SMask" => Object::Reference(mask_id),
            },
            vec![0b0100_0000, 0b1000_0000],
        ));
        let (out, issues, _, _) = prepare(&doc, b"").unwrap();
        assert!(issues.iter().any(|i| i.message.contains("软遮罩")));
        // 原文件对象保持不变。
        let original = doc.get_object(image_id).unwrap().as_stream().unwrap();
        assert_eq!(original.dict.get(b"Width").unwrap().as_i64().unwrap(), 2);
        let fixed = Document::load_mem(&out).unwrap();
        let stream = fixed.get_object(image_id).unwrap().as_stream().unwrap();
        assert_eq!(stream.dict.get(b"Width").unwrap().as_i64().unwrap(), 4);
        assert_eq!(stream.dict.get(b"Height").unwrap().as_i64().unwrap(), 4);
        assert_eq!(
            stream.decompressed_content().unwrap(),
            vec![0b0011_0000, 0b0011_0000, 0b1100_0000, 0b1100_0000]
        );
    }
}
