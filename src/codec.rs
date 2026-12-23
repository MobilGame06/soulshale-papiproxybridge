//! The wire format of PAPIProxyBridge, SDK-free.
//!
//! A frame is what the proxy plugin and the backend plugin exchange as the payload of a plugin
//! message. Everything is big endian, exactly like Java's `DataOutput`:
//!
//! ```text
//! u64 header_msb, u64 header_lsb      the requester (a player UUID)
//! u16 body_len
//! body:
//!   i16 version (1)
//!   u64 request_msb, u64 request_lsb  random per request, echoed in the response
//!   u64 format_for_msb, u64 format_for_lsb
//!   UTF message                       Java modified UTF-8 with a u16 length
//! ```
//!
//! Strings use `DataOutput.writeUTF` / `DataInput.readUTF` semantics: NUL is `C0 80`,
//! supplementary characters are two three-byte surrogates, and a decoder never accepts
//! four-byte sequences. Java strings may hold lone surrogates; a Rust `String` cannot, so a lone
//! surrogate in a request decodes to U+FFFD.
//!
//! Verified against the real 1.8.4 classes: a component answer is a bare JSON string, and the
//! release does not check the frame size itself, so this module refuses to build a frame whose
//! body is longer than 65535 bytes.
//!
//! UUIDs are `u128` values: the most significant 64 bits are Java's `getMostSignificantBits`.

use std::fmt;

/// The namespace of all channels.
pub const NAMESPACE: &str = "papiproxybridge";
/// Proxy to backend, plain text answer wanted.
pub const FORMAT_REQUEST: &str = "papiproxybridge:format-request";
/// Backend to proxy, plain text answer.
pub const FORMAT_RESPONSE: &str = "papiproxybridge:format-response";
/// Proxy to backend, JSON component answer wanted.
pub const COMPONENT_REQUEST: &str = "papiproxybridge:component-request";
/// Backend to proxy, JSON component answer.
pub const COMPONENT_RESPONSE: &str = "papiproxybridge:component-response";

/// The only protocol version the original knows.
pub const VERSION: i16 = 1;
/// The text the proxy sends to detect backends that have the bridge.
pub const HANDSHAKE_PLACEHOLDER: &str = "%papiproxybridge_handshake%";
/// What a backend answers for the handshake placeholder.
pub const HANDSHAKE_RESPONSE: &str = "confirmed";

/// Longest body (a `u16` length).
pub const MAX_BODY: usize = 0xffff;
/// Bytes before the body: the requester UUID and the body length.
pub const PREFIX_LEN: usize = 18;
/// Bytes of the body before the message text: version, two UUIDs and the text length.
pub const BODY_FIXED: usize = 2 + 16 + 16 + 2;
/// Longest frame that can be valid.
pub const MAX_FRAME: usize = PREFIX_LEN + MAX_BODY;

/// Which request channel a message came on, and the matching response channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `papiproxybridge:format-request`
    Format,
    /// `papiproxybridge:component-request`
    Component,
}

impl Kind {
    /// The kind of a request channel, `None` for any other channel.
    #[must_use]
    pub fn of_request_channel(channel: &str) -> Option<Kind> {
        match channel {
            FORMAT_REQUEST => Some(Kind::Format),
            COMPONENT_REQUEST => Some(Kind::Component),
            _ => None,
        }
    }

    /// The channel the answer goes to.
    #[must_use]
    pub fn response_channel(self) -> &'static str {
        match self {
            Kind::Format => FORMAT_RESPONSE,
            Kind::Component => COMPONENT_RESPONSE,
        }
    }
}

/// Why a frame could not be read or built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// Fewer bytes than the layout needs (Java: `EOFException`).
    Truncated,
    /// More bytes than any frame can hold.
    FrameTooLarge,
    /// A version other than 1.
    BadVersion(i16),
    /// The text is not valid modified UTF-8 (Java: `UTFDataFormatException`).
    BadUtf,
    /// A text or body that does not fit its `u16` length.
    TooLong,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::Truncated => f.write_str("truncated frame"),
            CodecError::FrameTooLarge => write!(f, "frame larger than {MAX_FRAME} bytes"),
            CodecError::BadVersion(v) => write!(
                f,
                "Invalid version: {v}. Make sure you are using the latest version of \
                 PapiProxyBridge on all servers."
            ),
            CodecError::BadUtf => f.write_str("malformed modified UTF-8 text"),
            CodecError::TooLong => f.write_str("text or body longer than 65535 bytes"),
        }
    }
}

impl std::error::Error for CodecError {}

/// One decoded frame, request or response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The requester named in the header.
    pub header: u128,
    /// The request id, echoed in the response.
    pub request: u128,
    /// The player the placeholders are resolved for.
    pub format_for: u128,
    /// The text.
    pub message: String,
}

/// Builds a UUID value from Java's two halves.
#[must_use]
pub const fn uuid_of(msb: u64, lsb: u64) -> u128 {
    ((msb as u128) << 64) | lsb as u128
}

/// Formats a UUID like `java.util.UUID.toString`.
#[must_use]
pub fn format_uuid(u: u128) -> String {
    let h = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Parses `8-4-4-4-12` hex (case-insensitive); `None` for anything else.
#[must_use]
pub fn parse_uuid(s: &str) -> Option<u128> {
    let parts: Vec<&str> = s.split('-').collect();
    let sizes = [8, 4, 4, 4, 12];
    if parts.len() != 5 {
        return None;
    }
    let mut out = String::with_capacity(32);
    for (part, size) in parts.iter().zip(sizes) {
        if part.len() != size || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        out.push_str(part);
    }
    u128::from_str_radix(&out, 16).ok()
}

fn be_u64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

/// Decodes Java modified UTF-8 (the bytes after the length of `readUTF`).
///
/// # Errors
/// [`CodecError::BadUtf`] where `readUTF` throws: a lead byte of `80..BF` or `F0..FF`, a
/// sequence cut off by the end, or a continuation byte that is not `10xxxxxx`. Overlong forms
/// and surrogate code units are accepted, like Java.
pub fn decode_modified_utf8(bytes: &[u8]) -> Result<String, CodecError> {
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let c = u16::from(bytes[i]);
        match c >> 4 {
            0..=7 => {
                units.push(c);
                i += 1;
            }
            12 | 13 => {
                if i + 2 > bytes.len() {
                    return Err(CodecError::BadUtf);
                }
                let c2 = u16::from(bytes[i + 1]);
                if c2 & 0xC0 != 0x80 {
                    return Err(CodecError::BadUtf);
                }
                units.push(((c & 0x1F) << 6) | (c2 & 0x3F));
                i += 2;
            }
            14 => {
                if i + 3 > bytes.len() {
                    return Err(CodecError::BadUtf);
                }
                let c2 = u16::from(bytes[i + 1]);
                let c3 = u16::from(bytes[i + 2]);
                if c2 & 0xC0 != 0x80 || c3 & 0xC0 != 0x80 {
                    return Err(CodecError::BadUtf);
                }
                units.push(((c & 0x0F) << 12) | ((c2 & 0x3F) << 6) | (c3 & 0x3F));
                i += 3;
            }
            _ => return Err(CodecError::BadUtf),
        }
    }
    Ok(String::from_utf16_lossy(&units))
}

/// Encodes Java modified UTF-8 without the length prefix.
///
/// # Errors
/// [`CodecError::TooLong`] when the result would not fit a `u16` length.
pub fn encode_modified_utf8(s: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::with_capacity(s.len());
    for unit in s.encode_utf16() {
        match unit {
            0x0001..=0x007F => out.push(unit as u8),
            0x0000 | 0x0080..=0x07FF => {
                out.push(0xC0 | (unit >> 6) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
            _ => {
                out.push(0xE0 | (unit >> 12) as u8);
                out.push(0x80 | ((unit >> 6) & 0x3F) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
        }
        if out.len() > MAX_BODY {
            return Err(CodecError::TooLong);
        }
    }
    Ok(out)
}

/// The number of bytes `writeUTF` would write for the text (without the length prefix),
/// saturating above the `u16` range.
#[must_use]
pub fn modified_utf8_len(s: &str) -> usize {
    let mut n = 0usize;
    for unit in s.encode_utf16() {
        n += match unit {
            0x0001..=0x007F => 1,
            0x0000 | 0x0080..=0x07FF => 2,
            _ => 3,
        };
        if n > MAX_BODY {
            return MAX_BODY + 1;
        }
    }
    n
}

/// Reads a frame (request or response). Bytes after the body, and after the text inside the
/// body, are ignored, like the original does.
///
/// # Errors
/// [`CodecError`] for every way the original would throw; never panics.
pub fn parse_frame(data: &[u8]) -> Result<Frame, CodecError> {
    if data.len() > MAX_FRAME {
        return Err(CodecError::FrameTooLarge);
    }
    if data.len() < PREFIX_LEN {
        return Err(CodecError::Truncated);
    }
    let header = uuid_of(be_u64(&data[0..8]), be_u64(&data[8..16]));
    let body_len = usize::from(u16::from_be_bytes([data[16], data[17]]));
    let rest = &data[PREFIX_LEN..];
    if rest.len() < body_len {
        return Err(CodecError::Truncated);
    }
    let body = &rest[..body_len];
    if body.len() < 2 {
        return Err(CodecError::Truncated);
    }
    let version = i16::from_be_bytes([body[0], body[1]]);
    if version != VERSION {
        return Err(CodecError::BadVersion(version));
    }
    if body.len() < BODY_FIXED {
        return Err(CodecError::Truncated);
    }
    let request = uuid_of(be_u64(&body[2..10]), be_u64(&body[10..18]));
    let format_for = uuid_of(be_u64(&body[18..26]), be_u64(&body[26..34]));
    let text_len = usize::from(u16::from_be_bytes([body[34], body[35]]));
    let text = &body[BODY_FIXED..];
    if text.len() < text_len {
        return Err(CodecError::Truncated);
    }
    let message = decode_modified_utf8(&text[..text_len])?;
    Ok(Frame {
        header,
        request,
        format_for,
        message,
    })
}

/// Builds a frame.
///
/// # Errors
/// [`CodecError::TooLong`] when the text or the body is longer than 65535 bytes (the original
/// throws and drops the message).
pub fn build_frame(frame: &Frame) -> Result<Vec<u8>, CodecError> {
    let text = encode_modified_utf8(&frame.message)?;
    let body_len = BODY_FIXED + text.len();
    if body_len > MAX_BODY {
        return Err(CodecError::TooLong);
    }
    let mut out = Vec::with_capacity(PREFIX_LEN + body_len);
    out.extend_from_slice(&frame.header.to_be_bytes());
    // Checked above: fits a u16.
    out.extend_from_slice(&u16::try_from(body_len).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&frame.request.to_be_bytes());
    out.extend_from_slice(&frame.format_for.to_be_bytes());
    out.extend_from_slice(&u16::try_from(text.len()).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(&text);
    Ok(out)
}

/// What the component channel answers: the JSON of `Component.text(text)` as
/// `GsonComponentSerializer.gson()` writes it. A plain text component is a bare JSON string
/// (`"Hello"`, with the quotes), not an object.
#[must_use]
pub fn component_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    json_escape_into(text, &mut out);
    out.push('"');
    out
}

fn push_unicode_escape(out: &mut String, unit: u32) {
    use std::fmt::Write;
    // Writing to a String cannot fail.
    let _ = write!(out, "\\u{unit:04x}");
}

/// Escapes a string like the JSON writer of the real library: `"` `\`, the short escapes
/// `\n \r \t \b \f`, other control characters below 0x20 as `\u00xx`, and U+2028 and U+2029.
/// Nothing else is escaped (`< > & = '`, DEL, non-ASCII and `§` stay raw).
pub fn json_escape_into(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{2028}' | '\u{2029}' => push_unicode_escape(out, u32::from(c)),
            c if u32::from(c) < 0x20 => push_unicode_escape(out, u32::from(c)),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(msg: &str) -> Frame {
        Frame {
            header: uuid_of(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210),
            request: uuid_of(1, 2),
            format_for: uuid_of(3, 4),
            message: msg.to_owned(),
        }
    }

    fn roundtrip(msg: &str) {
        let f = frame(msg);
        let bytes = build_frame(&f).unwrap();
        assert_eq!(parse_frame(&bytes).unwrap(), f, "{msg:?}");
    }

    #[test]
    fn channels_map_to_responses() {
        assert_eq!(Kind::of_request_channel(FORMAT_REQUEST), Some(Kind::Format));
        assert_eq!(
            Kind::of_request_channel(COMPONENT_REQUEST),
            Some(Kind::Component)
        );
        assert_eq!(Kind::of_request_channel(FORMAT_RESPONSE), None);
        assert_eq!(Kind::of_request_channel("papiproxybridge:other"), None);
        assert_eq!(Kind::Format.response_channel(), FORMAT_RESPONSE);
        assert_eq!(Kind::Component.response_channel(), COMPONENT_RESPONSE);
    }

    #[test]
    fn roundtrips() {
        for m in [
            "",
            "hello",
            "%player_name% has %vault_eco_balance%",
            "ümläut ß € ",
            "日本語のテキスト",
            "emoji \u{1F600} and \u{10FFFF} and \u{10000}",
            "nul\0inside\0",
            "\u{7f}\u{80}\u{7ff}\u{800}\u{ffff}",
            "line\nbreak\ttab",
        ] {
            roundtrip(m);
        }
    }

    #[test]
    fn exact_bytes_of_a_small_frame() {
        let bytes = build_frame(&frame("hi")).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "0123456789abcdef\
             fedcba9876543210\
             0026\
             0001\
             0000000000000001\
             0000000000000002\
             0000000000000003\
             0000000000000004\
             00026869"
        );
    }

    #[test]
    fn nul_is_two_bytes() {
        assert_eq!(encode_modified_utf8("\0").unwrap(), vec![0xC0, 0x80]);
        assert_eq!(decode_modified_utf8(&[0xC0, 0x80]).unwrap(), "\0");
    }

    #[test]
    fn supplementary_chars_are_surrogate_pairs() {
        // U+1F600 = D83D DE00
        assert_eq!(
            encode_modified_utf8("\u{1F600}").unwrap(),
            vec![0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]
        );
        assert_eq!(
            decode_modified_utf8(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]).unwrap(),
            "\u{1F600}"
        );
        assert_eq!(modified_utf8_len("\u{1F600}"), 6);
    }

    #[test]
    fn lone_surrogate_becomes_replacement_char() {
        // A lone high surrogate D83D.
        assert_eq!(
            decode_modified_utf8(&[0xED, 0xA0, 0xBD]).unwrap(),
            "\u{FFFD}"
        );
        // Low then high (wrong order) are two lone surrogates.
        assert_eq!(
            decode_modified_utf8(&[0xED, 0xB8, 0x80, 0xED, 0xA0, 0xBD]).unwrap(),
            "\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn two_and_three_byte_boundaries() {
        assert_eq!(encode_modified_utf8("\u{7f}").unwrap(), vec![0x7f]);
        assert_eq!(encode_modified_utf8("\u{80}").unwrap(), vec![0xC2, 0x80]);
        assert_eq!(encode_modified_utf8("\u{7ff}").unwrap(), vec![0xDF, 0xBF]);
        assert_eq!(
            encode_modified_utf8("\u{800}").unwrap(),
            vec![0xE0, 0xA0, 0x80]
        );
        assert_eq!(
            encode_modified_utf8("\u{ffff}").unwrap(),
            vec![0xEF, 0xBF, 0xBF]
        );
    }

    #[test]
    fn java_accepts_overlong_forms() {
        // Overlong encoding of 'A' in two bytes: Java decodes it, so do we.
        assert_eq!(decode_modified_utf8(&[0xC1, 0x81]).unwrap(), "A");
        assert_eq!(decode_modified_utf8(&[0xE0, 0x81, 0x81]).unwrap(), "A");
    }

    #[test]
    fn invalid_utf_is_rejected() {
        for bad in [
            &[0x80][..],
            &[0xBF],
            &[0xF0, 0x9F, 0x98, 0x80], // four-byte form
            &[0xF8],
            &[0xFF],
            &[0xC3],             // cut off
            &[0xC3, 0x41],       // bad continuation
            &[0xE2, 0x82],       // cut off
            &[0xE2, 0x82, 0x41], // bad continuation
            &[0xE2, 0x41, 0xAC], // bad continuation
            b"ok\xC3",
        ] {
            assert_eq!(
                decode_modified_utf8(bad),
                Err(CodecError::BadUtf),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn truncated_frames() {
        let bytes = build_frame(&frame("hello world")).unwrap();
        for cut in 0..bytes.len() {
            let r = parse_frame(&bytes[..cut]);
            assert!(r.is_err(), "cut {cut} parsed");
        }
        assert_eq!(parse_frame(&[]), Err(CodecError::Truncated));
        assert_eq!(parse_frame(&[0; 17]), Err(CodecError::Truncated));
    }

    #[test]
    fn wrong_version() {
        for v in [0i16, 2, -1, i16::MAX, i16::MIN] {
            let mut bytes = build_frame(&frame("x")).unwrap();
            bytes[18..20].copy_from_slice(&v.to_be_bytes());
            assert_eq!(parse_frame(&bytes), Err(CodecError::BadVersion(v)));
        }
    }

    #[test]
    fn version_is_checked_before_the_rest() {
        // Body of two bytes with a wrong version: a version error, not a truncation error.
        let mut data = vec![0u8; 16];
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&5i16.to_be_bytes());
        assert_eq!(parse_frame(&data), Err(CodecError::BadVersion(5)));
        // Body of one byte.
        let mut data = vec![0u8; 16];
        data.extend_from_slice(&1u16.to_be_bytes());
        data.push(0);
        assert_eq!(parse_frame(&data), Err(CodecError::Truncated));
    }

    #[test]
    fn huge_declared_lengths() {
        // Body length larger than the data.
        let mut bytes = build_frame(&frame("x")).unwrap();
        bytes[16..18].copy_from_slice(&0xffffu16.to_be_bytes());
        assert_eq!(parse_frame(&bytes), Err(CodecError::Truncated));
        // Text length larger than the body.
        let mut bytes = build_frame(&frame("x")).unwrap();
        let at = PREFIX_LEN + 34;
        bytes[at..at + 2].copy_from_slice(&0xffffu16.to_be_bytes());
        assert_eq!(parse_frame(&bytes), Err(CodecError::Truncated));
        // More data than any frame.
        assert_eq!(
            parse_frame(&vec![0u8; MAX_FRAME + 1]),
            Err(CodecError::FrameTooLarge)
        );
    }

    #[test]
    fn trailing_bytes_are_ignored() {
        let f = frame("tail");
        let mut bytes = build_frame(&f).unwrap();
        bytes.extend_from_slice(&[9, 9, 9]);
        assert_eq!(parse_frame(&bytes).unwrap(), f);
        // Inside the body, after the text.
        let mut bytes = build_frame(&f).unwrap();
        let body_len = u16::from_be_bytes([bytes[16], bytes[17]]) + 2;
        bytes[16..18].copy_from_slice(&body_len.to_be_bytes());
        bytes.extend_from_slice(&[7, 7]);
        assert_eq!(parse_frame(&bytes).unwrap(), f);
    }

    #[test]
    fn text_limits() {
        // 65535 bytes of text fit the u16 length but not the body.
        let max_text = "a".repeat(MAX_BODY - BODY_FIXED);
        let bytes = build_frame(&frame(&max_text)).unwrap();
        assert_eq!(bytes.len(), PREFIX_LEN + MAX_BODY);
        assert_eq!(parse_frame(&bytes).unwrap().message, max_text);
        let one_more = "a".repeat(MAX_BODY - BODY_FIXED + 1);
        assert_eq!(build_frame(&frame(&one_more)), Err(CodecError::TooLong));
        let huge = "a".repeat(200_000);
        assert_eq!(build_frame(&frame(&huge)), Err(CodecError::TooLong));
        assert_eq!(encode_modified_utf8(&huge), Err(CodecError::TooLong));
        assert_eq!(modified_utf8_len(&huge), MAX_BODY + 1);
        // Three-byte characters count three bytes each.
        let wide = "\u{20ac}".repeat(21_845);
        assert_eq!(encode_modified_utf8(&wide).unwrap().len(), 65_535);
        let wider = "\u{20ac}".repeat(21_846);
        assert_eq!(encode_modified_utf8(&wider), Err(CodecError::TooLong));
    }

    #[test]
    fn hostile_bytes_never_panic() {
        // A deterministic pseudo random sweep.
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for round in 0..2000 {
            let len = (round * 7) % 300;
            let mut data = Vec::with_capacity(len);
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                data.push((x >> 24) as u8);
            }
            let _ = parse_frame(&data);
            let _ = decode_modified_utf8(&data);
        }
        // Valid prefix with garbage text.
        let mut bytes = build_frame(&frame("abcdef")).unwrap();
        let n = bytes.len();
        for b in 0..=255u8 {
            bytes[n - 1] = b;
            let _ = parse_frame(&bytes);
        }
    }

    #[test]
    fn uuid_text() {
        let u = uuid_of(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
        assert_eq!(format_uuid(u), "01234567-89ab-cdef-fedc-ba9876543210");
        assert_eq!(parse_uuid("01234567-89AB-cdef-fedc-ba9876543210"), Some(u));
        assert_eq!(parse_uuid(""), None);
        assert_eq!(parse_uuid("0123456789abcdeffedcba9876543210"), None);
        assert_eq!(parse_uuid("0123456-789ab-cdef-fedc-ba9876543210"), None);
        assert_eq!(parse_uuid("0123456g-89ab-cdef-fedc-ba9876543210"), None);
        assert_eq!(parse_uuid("+1234567-89ab-cdef-fedc-ba9876543210"), None);
    }

    #[test]
    fn json_plain() {
        assert_eq!(component_json("hello"), "\"hello\"");
        assert_eq!(component_json(""), "\"\"");
    }

    #[test]
    fn json_escapes_minimally() {
        assert_eq!(component_json("a\"b"), "\"a\\\"b\"");
        assert_eq!(component_json("a\\b"), "\"a\\\\b\"");
        assert_eq!(component_json("\n\r\t\u{8}\u{c}"), "\"\\n\\r\\t\\b\\f\"");
        assert_eq!(
            component_json("\u{0}\u{1}\u{1f}"),
            "\"\\u0000\\u0001\\u001f\""
        );
        assert_eq!(component_json("\u{2028}\u{2029}"), "\"\\u2028\\u2029\"");
    }

    #[test]
    fn json_does_not_escape_html_chars() {
        assert_eq!(
            component_json("<a href='x'>&=</a>"),
            "\"<a href='x'>&=</a>\""
        );
    }

    #[test]
    fn json_keeps_unicode_and_del() {
        assert_eq!(
            component_json("\u{7f}\u{e4}\u{20ac}\u{1F600}\u{a7}"),
            "\"\u{7f}\u{e4}\u{20ac}\u{1F600}\u{a7}\""
        );
    }

    #[test]
    fn json_is_valid_json_for_every_control_char() {
        for c in 0u32..0x200 {
            let ch = char::from_u32(c).unwrap();
            let json = component_json(&ch.to_string());
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v.as_str().unwrap(), ch.to_string());
        }
    }
}
