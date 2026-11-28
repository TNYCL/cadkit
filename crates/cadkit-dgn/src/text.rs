//! String decoding for DGN text payloads.
//!
//! Observed encodings (see `docs/dgn/FORMAT_NOTES.md`, "Strings"):
//! - `ff fd` prefix: UTF-16LE follows (V8 string linkages, V7 multibyte text).
//! - `ff fe 01 00` prefix: 8-bit text in the file / element code page follows (V8 text).
//! - `ff fe` followed by anything else, in V8 string linkages: a UTF-16LE byte-order
//!   mark, UTF-16LE text follows ([`decode_linkage_string`]).
//! - `ff fe` / `fe ff` in text payloads: a UTF-16LE / UTF-16BE byte-order mark, honored
//!   only when the rest is clean UTF-16 ([`decode_dgn_string`]).
//! - `ef bb bf` followed by valid UTF-8: a UTF-8 byte-order mark.
//! - otherwise: 8-bit text in the code page. An explicit BOM is a marker; text without
//!   one is never sniffed (MicroStation stores locale code page text, and guessing UTF-8
//!   would mis-decode valid code page bytes).

use cadkit_core::text::OemCodepage;
use encoding_rs::Encoding;

/// 8-bit character decoder: either a WHATWG [`Encoding`] or a legacy DOS [`OemCodepage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextDecoder {
    Whatwg(&'static Encoding),
    Oem(OemCodepage),
}

impl From<&'static Encoding> for TextDecoder {
    fn from(enc: &'static Encoding) -> Self {
        Self::Whatwg(enc)
    }
}

impl From<OemCodepage> for TextDecoder {
    fn from(oem: OemCodepage) -> Self {
        Self::Oem(oem)
    }
}

impl TextDecoder {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Whatwg(e) => e.name(),
            Self::Oem(o) => o.name(),
        }
    }

    pub(crate) fn decode_raw(self, bytes: &[u8]) -> String {
        match self {
            Self::Whatwg(e) => e.decode_without_bom_handling(bytes).0.into_owned(),
            Self::Oem(o) => o.decode(bytes),
        }
    }
}

/// How a string was stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringEncoding {
    /// UTF-16LE after the `ff fd` marker or an `ff fe` byte-order mark.
    Utf16,
    /// `ff fe 01 00` marker followed by 8-bit code page text.
    MarkedCodePage,
    /// Plain 8-bit code page text (ASCII-only text also lands here).
    CodePage,
    /// `ef bb bf` byte-order mark followed by UTF-8.
    Utf8,
    /// `fe ff` byte-order mark followed by UTF-16BE.
    Utf16Be,
}

impl StringEncoding {
    /// Stable name used in props.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Utf16 => "utf-16le",
            Self::MarkedCodePage => "marked-codepage",
            Self::CodePage => "codepage",
            Self::Utf8 => "utf-8",
            Self::Utf16Be => "utf-16be",
        }
    }
}

/// Resolves a WHATWG label (e.g. `"windows-1254"`), DOS/OEM label (e.g. `"cp857"`, `"437"`),
/// or Windows code page number (e.g. `"1254"`, `"cp1254"`) to a [`TextDecoder`].
pub(crate) fn encoding_for(label: Option<&str>) -> TextDecoder {
    let Some(label) = label.map(str::trim).filter(|l| !l.is_empty()) else {
        return TextDecoder::Whatwg(encoding_rs::WINDOWS_1252);
    };
    if let Some(oem) = OemCodepage::from_label(label) {
        return TextDecoder::Oem(oem);
    }
    if let Some(e) = Encoding::for_label(label.as_bytes()) {
        return TextDecoder::Whatwg(e);
    }
    let digits = label.trim_start_matches(|c: char| !c.is_ascii_digit());
    digits
        .parse::<u16>()
        .ok()
        .and_then(encoding_for_codepage)
        .unwrap_or(TextDecoder::Whatwg(encoding_rs::WINDOWS_1252))
}

/// Decoder for a Windows or DOS/OEM code page number, when known.
pub(crate) fn encoding_for_codepage(cp: u16) -> Option<TextDecoder> {
    if let Some(oem) = OemCodepage::from_number(cp) {
        return Some(TextDecoder::Oem(oem));
    }
    let label = match cp {
        65001 => "utf-8",
        1200 => "utf-16le",
        932 => "shift_jis",
        936 => "gbk",
        949 => "euc-kr",
        950 => "big5",
        874 => "windows-874",
        1252 => "windows-1252",
        866 => "ibm866",
        c @ 1250..=1258 => {
            return Encoding::for_label(format!("windows-{c}").as_bytes()).map(TextDecoder::Whatwg);
        }
        c @ 28591..=28606 => {
            return Encoding::for_label(format!("iso-8859-{}", c - 28590).as_bytes())
                .map(TextDecoder::Whatwg);
        }
        _ => return None,
    };
    Encoding::for_label(label.as_bytes()).map(TextDecoder::Whatwg)
}

/// Decodes 8-bit text with `enc`, stopping at the first NUL.
pub(crate) fn decode_8bit(bytes: &[u8], enc: impl Into<TextDecoder>) -> String {
    let enc = enc.into();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = bytes.get(..end).unwrap_or(&[]);
    if s.is_ascii() {
        return s.iter().map(|&b| char::from(b)).collect();
    }
    enc.decode_raw(s)
}

/// Decodes UTF-16LE units, stopping at the first NUL unit. Odd trailing bytes are ignored.
pub(crate) fn decode_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            u16::from_le_bytes([
                c.first().copied().unwrap_or(0),
                c.get(1).copied().unwrap_or(0),
            ])
        })
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Decodes UTF-16LE name fields that carry no marker of their own (model index names,
/// font names). A leading byte-order mark is not part of the name and is dropped.
pub(crate) fn decode_utf16_name(bytes: &[u8]) -> String {
    let rest = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
    decode_utf16(rest)
}

/// The UTF-16LE units after a byte-order mark: `ff fe` not followed by `01 00`.
///
/// `ff fe 01 00` keeps its documented meaning (marked 8-bit text, FORMAT_NOTES
/// "Strings"); as UTF-16 it would start with U+0001, a control character no name holds.
fn utf16_after_bom(bytes: &[u8]) -> Option<&[u8]> {
    let rest = bytes.strip_prefix(&[0xff, 0xfe])?;
    (!rest.starts_with(&[0x01, 0x00])).then_some(rest)
}

/// Text after a UTF-16 BOM, only when clean: code page text may start with `ÿþ` too.
fn strict_utf16_after_bom(bytes: &[u8]) -> Option<(String, StringEncoding)> {
    let (rest, le) = if let Some(r) = bytes.strip_prefix(&[0xff, 0xfe]) {
        (r, true)
    } else {
        (bytes.strip_prefix(&[0xfe, 0xff])?, false)
    };
    let (chunks, odd) = rest.as_chunks::<2>();
    if !odd.is_empty() {
        return None;
    }
    let mut units: Vec<u16> = chunks
        .iter()
        .map(|&c| {
            if le {
                u16::from_le_bytes(c)
            } else {
                u16::from_be_bytes(c)
            }
        })
        .collect();
    if units.last() == Some(&0) {
        units.pop();
    }
    let s = String::from_utf16(&units).ok()?;
    (!s.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n')))
    .then_some((
        s,
        if le {
            StringEncoding::Utf16
        } else {
            StringEncoding::Utf16Be
        },
    ))
}

fn utf8_after_bom(bytes: &[u8]) -> Option<String> {
    let rest = bytes.strip_prefix(&[0xef, 0xbb, 0xbf])?;
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    std::str::from_utf8(rest.get(..end)?)
        .ok()
        .map(str::to_owned)
}

/// Decodes a V8 string linkage payload (level, model, cell and tag set names, unit
/// labels, file names): the markers of [`decode_dgn_string`], and `ff fe` + UTF-16LE
/// (a byte-order mark) for writers that store names that way (reported in
/// cadkit issue #26; no such file is in the test corpus).
pub(crate) fn decode_linkage_string(
    bytes: &[u8],
    enc: impl Into<TextDecoder>,
) -> (String, StringEncoding) {
    if let Some(units) = utf16_after_bom(bytes) {
        return (decode_utf16(units), StringEncoding::Utf16);
    }
    decode_dgn_string(bytes, enc)
}

/// Decodes a DGN string payload, honoring the `ff fd` / `ff fe 01 00` markers and strict
/// UTF-16 / UTF-8 byte-order marks.
pub(crate) fn decode_dgn_string(
    bytes: &[u8],
    enc: impl Into<TextDecoder>,
) -> (String, StringEncoding) {
    let enc = enc.into();
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfd]) {
        return (decode_utf16(rest), StringEncoding::Utf16);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe, 0x01, 0x00]) {
        return (decode_8bit(rest, enc), StringEncoding::MarkedCodePage);
    }
    if let Some(decoded) = strict_utf16_after_bom(bytes) {
        return decoded;
    }
    if let Some(s) = utf8_after_bom(bytes) {
        return (s, StringEncoding::Utf8);
    }
    (decode_8bit(bytes, enc), StringEncoding::CodePage)
}

/// V7 multibyte text: `ff fd` then 16-bit units. Units below 256 are single bytes, larger
/// units are double-byte code page characters (high byte first), as GDAL's dgnlib reads
/// them; the resulting byte string is decoded with `enc`.
pub(crate) fn decode_v7_text(
    bytes: &[u8],
    enc: impl Into<TextDecoder>,
) -> (String, StringEncoding) {
    let enc = enc.into();
    let Some(rest) = bytes.strip_prefix(&[0xff, 0xfd]) else {
        if let Some(s) = utf8_after_bom(bytes) {
            return (s, StringEncoding::Utf8);
        }
        return (decode_8bit(bytes, enc), StringEncoding::CodePage);
    };
    let mut out = Vec::with_capacity(rest.len());
    for c in rest.as_chunks::<2>().0 {
        let u = u16::from_le_bytes([
            c.first().copied().unwrap_or(0),
            c.get(1).copied().unwrap_or(0),
        ]);
        if u == 0 {
            break;
        }
        if u < 256 {
            out.push(u as u8);
        } else {
            out.extend_from_slice(&u.to_be_bytes());
        }
    }
    (enc.decode_raw(&out), StringEncoding::Utf16)
}

/// Reads a NUL-terminated 8-bit string at `off`, returning it and the offset after the NUL.
pub(crate) fn cstr_at(
    b: &[u8],
    off: usize,
    enc: impl Into<TextDecoder>,
) -> Option<(String, usize)> {
    let enc = enc.into();
    let rest = b.get(off..)?;
    let len = rest.iter().position(|&c| c == 0)?;
    let s = decode_8bit(rest.get(..len)?, enc);
    Some((s, off.checked_add(len)?.checked_add(1)?))
}

/// Reads a terminated DGN string at `off`: either `ff fd` + UTF-16LE ending with a 16-bit
/// NUL (observed in V8 tag set definitions with non-ASCII names) or 8-bit text ending with
/// a NUL byte. Returns the text and the offset after the terminator.
pub(crate) fn dgn_cstr_at(
    b: &[u8],
    off: usize,
    enc: impl Into<TextDecoder>,
) -> Option<(String, usize)> {
    let enc = enc.into();
    let rest = b.get(off..)?;
    if let Some(units) = rest.strip_prefix(&[0xff, 0xfd]) {
        let n = units.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])?;
        let text = decode_utf16(units.get(..2 * n)?);
        return Some((text, off.checked_add(2 + 2 * n + 2)?));
    }
    cstr_at(b, off, enc)
}

/// Decodes a RAD-50 word into 3 characters (V7 cell names).
pub(crate) fn rad50(word: u16) -> String {
    let mut v = word;
    let mut out = String::with_capacity(3);
    for div in [1600u16, 40, 1] {
        let d = v / div;
        v -= d * div;
        out.push(match d {
            1..=26 => char::from(b'A' + (d - 1) as u8),
            27 => '$',
            28 => '.',
            30..=39 => char::from(b'0' + (d - 30) as u8),
            _ => ' ',
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_select_the_decoder() {
        let w1252 = encoding_for(None);
        let (s, e) = decode_dgn_string(
            &[0xff, 0xfe, 1, 0, b'm', b'y', b'T', 0xe9, b'x', b't'],
            w1252,
        );
        assert_eq!((s.as_str(), e), ("myTéxt", StringEncoding::MarkedCodePage));
        let mut u16 = vec![0xff, 0xfd];
        for u in "Şişe".encode_utf16() {
            u16.extend_from_slice(&u.to_le_bytes());
        }
        u16.extend_from_slice(&[0, 0, 0x41, 0]);
        assert_eq!(decode_dgn_string(&u16, w1252).0, "Şişe");
        assert_eq!(decode_dgn_string(b"plain\0junk", w1252).0, "plain");
    }

    fn bom(text: &str) -> Vec<u8> {
        let mut b = vec![0xff, 0xfe];
        for u in text.encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        b
    }

    #[test]
    fn string_linkages_honor_a_utf16_byte_order_mark() {
        let w1252 = encoding_for(None);
        // Cyrillic, Turkish and ASCII names after `ff fe`; the NUL unit ends the name.
        for name in ["Стены", "Duvar Çizgisi İç", "A-WALL (7)"] {
            let mut b = bom(name);
            b.extend_from_slice(&[0, 0, b'x', 0]);
            assert_eq!(
                decode_linkage_string(&b, w1252),
                (name.to_string(), StringEncoding::Utf16)
            );
        }
        // `ff fe 01 00` stays marked 8-bit text in every string kind.
        let marked = [0xff, 0xfe, 1, 0, b'm', b'y', b'T', 0xe9, b'x', b't'];
        assert_eq!(
            decode_linkage_string(&marked, w1252),
            ("myTéxt".to_string(), StringEncoding::MarkedCodePage)
        );
        // Text payloads honor a BOM only when the rest is clean UTF-16.
        assert_eq!(
            decode_dgn_string(&bom("AB"), w1252),
            ("AB".to_string(), StringEncoding::Utf16)
        );
        // Truncated input: a lone BOM, an odd unit, a cut `ff fe 01`.
        assert_eq!(decode_linkage_string(&[0xff, 0xfe], w1252).0, "");
        assert_eq!(
            decode_linkage_string(&[0xff, 0xfe, b'A', 0, b'B'], w1252).0,
            "A"
        );
        assert_eq!(decode_linkage_string(&[0xff, 0xfe, 1], w1252).0, "");
        assert_eq!(decode_linkage_string(&[0xff], w1252).0, "ÿ");
        // Plain and `ff fd` names are unchanged.
        assert_eq!(decode_linkage_string(b"Default", w1252).0, "Default");
        let mut fd = vec![0xff, 0xfd];
        fd.extend_from_slice(&bom("Iı")[2..]);
        assert_eq!(decode_linkage_string(&fd, w1252).0, "Iı");
        // Name fields that are UTF-16 by definition drop a leading BOM.
        assert_eq!(decode_utf16_name(&bom("Модель")), "Модель");
        assert_eq!(decode_utf16_name(&bom("Model")[2..]), "Model");
    }

    #[test]
    fn code_pages_resolve() {
        let tr = encoding_for(Some("windows-1254"));
        assert_eq!(decode_8bit(&[0xdd, 0x53], tr), "İS");
        assert_eq!(encoding_for(Some("1254")).name(), "windows-1254");
        assert_eq!(encoding_for(Some("cp1254")).name(), "windows-1254");
        assert_eq!(encoding_for(Some("bogus")).name(), "windows-1252");
        assert_eq!(
            encoding_for_codepage(28599).map(|e| e.name()),
            Some("windows-1254")
        );
        // CP437 and CP857 decode through OEM tables rather than windows-1252.
        let cp437 = encoding_for_codepage(437).unwrap();
        assert_eq!(cp437.name(), "cp437");
        assert_eq!(decode_8bit(&[0xdb, 0xe3], cp437), "█π");
        let cp857 = encoding_for(Some("cp857"));
        assert_eq!(cp857.name(), "cp857");
        assert_eq!(decode_8bit(&[0x98, 0x8d, 0x9e, 0x9f], cp857), "İıŞş");
    }

    #[test]
    fn rad50_and_cstr() {
        // "ABC" = 1*1600 + 2*40 + 3
        assert_eq!(rad50(1683), "ABC");
        assert_eq!(rad50(0), "   ");
        let enc = encoding_for(None);
        assert_eq!(cstr_at(b"ab\0cd\0", 3, enc), Some(("cd".to_string(), 6)));
        assert_eq!(cstr_at(b"ab", 0, enc), None);
        let mut w = vec![b'x', 0xff, 0xfd];
        for u in "Iİ".encode_utf16() {
            w.extend_from_slice(&u.to_le_bytes());
        }
        w.extend_from_slice(&[0, 0, 7]);
        assert_eq!(dgn_cstr_at(&w, 1, enc), Some(("Iİ".to_string(), 9)));
        assert_eq!(dgn_cstr_at(b"ok\0", 0, enc), Some(("ok".to_string(), 3)));
        assert_eq!(dgn_cstr_at(&[0xff, 0xfd, 0x41, 0], 0, enc), None);
    }

    #[test]
    fn v7_multibyte() {
        let enc = encoding_for(Some("windows-1252"));
        let b = [0xff, 0xfd, b'A', 0, b'B', 0, 0, 0];
        assert_eq!(decode_v7_text(&b, enc).0, "AB");
    }

    #[test]
    fn text_payload_byte_order_marks() {
        let w = encoding_for(None);
        let mut le = bom("Đồi\tA");
        le.extend_from_slice(&[0, 0]);
        assert_eq!(
            decode_dgn_string(&le, w),
            ("Đồi\tA".to_string(), StringEncoding::Utf16)
        );
        let mut be = vec![0xfe, 0xff];
        for u in "Đồi".encode_utf16() {
            be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(
            decode_dgn_string(&be, w),
            ("Đồi".to_string(), StringEncoding::Utf16Be)
        );
        assert_eq!(decode_linkage_string(&be, w).1, StringEncoding::Utf16Be);
        for bad in [
            &[0xff, 0xfe, b'A', 0, b'B'][..],
            &[0xff, 0xfe, 0x00, 0xd8, b'A', 0],
            &[0xff, 0xfe, 0x07, 0, b'A', 0],
            &[0xff, 0xfe, b'A', 0, 0, 0, 0, 0],
        ] {
            assert_eq!(
                decode_dgn_string(bad, w),
                (decode_8bit(bad, w), StringEncoding::CodePage)
            );
        }
        let mut u8b = vec![0xef, 0xbb, 0xbf];
        u8b.extend_from_slice("Đồi".as_bytes());
        u8b.push(0);
        assert_eq!(
            decode_dgn_string(&u8b, w),
            ("Đồi".to_string(), StringEncoding::Utf8)
        );
        assert_eq!(
            decode_v7_text(&u8b, w),
            ("Đồi".to_string(), StringEncoding::Utf8)
        );
        let bad8 = [0xef, 0xbb, 0xbf, 0xc3, 0x28];
        assert_eq!(
            decode_dgn_string(&bad8, w),
            ("ï»¿Ã(".to_string(), StringEncoding::CodePage)
        );
        assert_eq!(
            decode_dgn_string(&[0xd0, 0xe5], w),
            ("Ðå".to_string(), StringEncoding::CodePage)
        );
    }
}
