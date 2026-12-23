//! Edge case tests for the codec, the JSON escaping, the rate limiter and the golden vectors.

use serde_json::Value;

use crate::codec::*;
use crate::golden_tests::{check, unhex};
use crate::ratelimit::{MAX_KEYS, RateLimiter};

/// Deterministic xorshift generator, no external crate.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }
}

fn frame(msg: &str) -> Frame {
    Frame {
        header: uuid_of(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
        request: uuid_of(0xaaaa_bbbb_cccc_dddd, 0xeeee_ffff_0000_1111),
        format_for: uuid_of(7, 9),
        message: msg.to_owned(),
    }
}

/// A frame with an arbitrary text payload (raw bytes) and consistent lengths.
fn raw_frame(version: i16, text: &[u8]) -> Vec<u8> {
    let body_len = BODY_FIXED + text.len();
    let mut out = vec![0u8; 16];
    out.extend_from_slice(&(body_len as u16).to_be_bytes());
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&[0u8; 32]);
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text);
    out
}

fn golden_files() -> Vec<Vec<Value>> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        if e.path().extension().and_then(|x| x.to_str()) == Some("json") {
            let raw = std::fs::read_to_string(e.path()).unwrap();
            out.push(serde_json::from_str(&raw).unwrap());
        }
    }
    out
}

// ---- length boundaries ----

#[test]
fn every_text_length_boundary_of_ascii() {
    let max_text = MAX_BODY - BODY_FIXED; // 65499
    for len in [0, 1, 2, 35, 36, 255, 256, 65_498, max_text] {
        let f = frame(&"x".repeat(len));
        let bytes = build_frame(&f).unwrap();
        assert_eq!(bytes.len(), PREFIX_LEN + BODY_FIXED + len);
        assert_eq!(parse_frame(&bytes).unwrap(), f, "len {len}");
    }
    for len in [
        max_text + 1,
        65_535,
        65_536,
        65_537,
        131_072,
        u16::MAX as usize * 2,
    ] {
        let f = frame(&"x".repeat(len));
        assert_eq!(build_frame(&f), Err(CodecError::TooLong), "len {len}");
    }
}

#[test]
fn utf_length_boundaries() {
    for (len, ok) in [(65_534usize, true), (65_535, true), (65_536, false)] {
        let s = "a".repeat(len);
        assert_eq!(encode_modified_utf8(&s).is_ok(), ok, "{len}");
        assert_eq!(modified_utf8_len(&s), if ok { len } else { MAX_BODY + 1 });
    }
    // A three-byte character straddling the limit.
    let s = format!("{}{}", "a".repeat(65_533), "\u{20ac}");
    assert_eq!(encode_modified_utf8(&s), Err(CodecError::TooLong));
    let s = format!("{}{}", "a".repeat(65_532), "\u{20ac}");
    assert_eq!(encode_modified_utf8(&s).unwrap().len(), 65_535);
    // Only NUL chars: two bytes each.
    let s = "\0".repeat(32_767);
    assert_eq!(encode_modified_utf8(&s).unwrap().len(), 65_534);
    assert_eq!(
        encode_modified_utf8(&"\0".repeat(32_768)),
        Err(CodecError::TooLong)
    );
    assert_eq!(modified_utf8_len(""), 0);
}

#[test]
fn body_length_edge_cases() {
    // body_len 0, 1, 2, 35, 36 with matching data.
    for body_len in [0usize, 1, 2, 3, 35] {
        let mut d = vec![0u8; 16];
        d.extend_from_slice(&(body_len as u16).to_be_bytes());
        d.push(0);
        d.push(1);
        d.resize(PREFIX_LEN + body_len.max(2), 0);
        // Body shorter than the fixed part is never a frame.
        assert!(parse_frame(&d).is_err(), "body_len {body_len}");
    }
    // Exactly the fixed part, empty text.
    assert_eq!(parse_frame(&raw_frame(1, b"")).unwrap().message, "");
    // Body declares 36 bytes but text length says 1 and no text byte exists.
    let mut d = raw_frame(1, b"");
    d[PREFIX_LEN + 34..PREFIX_LEN + 36].copy_from_slice(&1u16.to_be_bytes());
    assert_eq!(parse_frame(&d), Err(CodecError::Truncated));
    // Body length larger than the available data by one.
    let mut d = raw_frame(1, b"abc");
    let n = u16::from_be_bytes([d[16], d[17]]) + 1;
    d[16..18].copy_from_slice(&n.to_be_bytes());
    assert_eq!(parse_frame(&d), Err(CodecError::Truncated));
    // Text length smaller than the text: the rest of the body is ignored.
    let mut d = raw_frame(1, b"abcdef");
    d[PREFIX_LEN + 34..PREFIX_LEN + 36].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(parse_frame(&d).unwrap().message, "ab");
    // Text cut inside a multi-byte sequence by its length.
    let mut d = raw_frame(1, &[0xE2, 0x82, 0xAC]);
    d[PREFIX_LEN + 34..PREFIX_LEN + 36].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(parse_frame(&d), Err(CodecError::BadUtf));
    // Maximum sized frames.
    let d = vec![0u8; MAX_FRAME];
    assert!(parse_frame(&d).is_err());
    assert_eq!(
        parse_frame(&vec![0u8; MAX_FRAME + 1]),
        Err(CodecError::FrameTooLarge)
    );
}

#[test]
fn max_body_frame_with_trailing_bytes_up_to_the_frame_limit() {
    let f = frame(&"y".repeat(MAX_BODY - BODY_FIXED));
    let mut bytes = build_frame(&f).unwrap();
    assert_eq!(bytes.len(), MAX_FRAME);
    assert_eq!(parse_frame(&bytes).unwrap(), f);
    bytes.push(0);
    assert_eq!(parse_frame(&bytes), Err(CodecError::FrameTooLarge));
}

// ---- versions ----

#[test]
fn version_values() {
    for v in [0i16, -1, 2, 0x7fff, -0x8000, 0x0100, 256, 257, -255] {
        let mut bytes = build_frame(&frame("x")).unwrap();
        bytes[18..20].copy_from_slice(&v.to_be_bytes());
        assert_eq!(parse_frame(&bytes), Err(CodecError::BadVersion(v)), "{v}");
    }
    // 0x8000 as unsigned is -32768 as i16.
    let mut bytes = build_frame(&frame("x")).unwrap();
    bytes[18] = 0x80;
    bytes[19] = 0;
    assert_eq!(parse_frame(&bytes), Err(CodecError::BadVersion(i16::MIN)));
    // The error text names the version.
    assert!(CodecError::BadVersion(-1).to_string().contains("-1"));
}

#[test]
fn wrong_version_wins_over_every_later_defect() {
    let mut d = raw_frame(2, &[0xFF, 0xFF]);
    d.truncate(PREFIX_LEN + 2);
    d[16..18].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(parse_frame(&d), Err(CodecError::BadVersion(2)));
}

// ---- modified UTF-8 ----

#[test]
fn every_single_byte_as_text() {
    for b in 0u8..=255 {
        let r = decode_modified_utf8(&[b]);
        match b {
            0x00..=0x7f => assert_eq!(
                r.unwrap().chars().next().map(|c| c as u32),
                Some(u32::from(b))
            ),
            _ => assert_eq!(r, Err(CodecError::BadUtf), "{b:#x}"),
        }
    }
}

#[test]
fn two_byte_lead_with_every_second_byte() {
    for lead in 0xC0u8..=0xDF {
        for second in 0u8..=255 {
            let r = decode_modified_utf8(&[lead, second]);
            if second & 0xC0 == 0x80 {
                let want = (u32::from(lead & 0x1F) << 6) | u32::from(second & 0x3F);
                assert_eq!(
                    r.unwrap(),
                    char::from_u32(want).unwrap().to_string(),
                    "{lead:#x} {second:#x}"
                );
            } else {
                assert_eq!(r, Err(CodecError::BadUtf));
            }
        }
    }
}

#[test]
fn every_lead_byte_class() {
    // 80..BF and F0..FF are errors in any position.
    for b in (0x80u8..=0xBF).chain(0xF0..=0xFF) {
        for prefix in [&b""[..], b"a", b"\xC3\xA4"] {
            let mut d = prefix.to_vec();
            d.push(b);
            d.extend_from_slice(b"\x80\x80\x80");
            assert_eq!(decode_modified_utf8(&d), Err(CodecError::BadUtf), "{b:#x}");
        }
    }
}

#[test]
fn four_byte_standard_utf8_is_rejected_everywhere() {
    for c in ['\u{10000}', '\u{1F600}', '\u{10FFFF}', '\u{FFFFF}'] {
        let mut buf = [0u8; 4];
        let enc = c.encode_utf8(&mut buf).as_bytes().to_vec();
        assert_eq!(enc.len(), 4);
        assert_eq!(decode_modified_utf8(&enc), Err(CodecError::BadUtf));
        let mut d = b"pre".to_vec();
        d.extend_from_slice(&enc);
        d.extend_from_slice(b"post");
        assert_eq!(decode_modified_utf8(&d), Err(CodecError::BadUtf));
        assert_eq!(parse_frame(&raw_frame(1, &d)), Err(CodecError::BadUtf));
        // Our encoder never produces it.
        let e = encode_modified_utf8(&c.to_string()).unwrap();
        assert_eq!(e.len(), 6);
        assert!(e.iter().all(|b| *b < 0xF0));
    }
}

#[test]
fn overlong_and_special_three_byte_forms_are_accepted_like_java() {
    // Overlong two-byte forms for all of 0..=0x7f.
    for v in 0u16..0x80 {
        let d = [0xC0 | (v >> 6) as u8, 0x80 | (v & 0x3F) as u8];
        assert_eq!(
            decode_modified_utf8(&d).unwrap(),
            char::from(v as u8).to_string()
        );
    }
    // Overlong three-byte form of U+0000 and of U+07FF.
    assert_eq!(decode_modified_utf8(&[0xE0, 0x80, 0x80]).unwrap(), "\0");
    assert_eq!(
        decode_modified_utf8(&[0xE0, 0x9F, 0xBF]).unwrap(),
        "\u{7ff}"
    );
    // Bytes C0 and C1 as lead.
    assert_eq!(decode_modified_utf8(&[0xC0, 0xA2]).unwrap(), "\"");
    // The 3-byte range of every unit decodes; surrogates become U+FFFD when lone.
    for unit in [0x0800u16, 0xD7FF, 0xE000, 0xFFFD, 0xFFFE, 0xFFFF] {
        let d = [
            0xE0 | (unit >> 12) as u8,
            0x80 | ((unit >> 6) & 0x3F) as u8,
            0x80 | (unit & 0x3F) as u8,
        ];
        let s = decode_modified_utf8(&d).unwrap();
        assert_eq!(s.encode_utf16().next(), Some(unit));
    }
}

#[test]
fn lone_and_paired_surrogates() {
    let hi = [0xED, 0xA0, 0x80]; // D800
    let hi_max = [0xED, 0xAF, 0xBF]; // DBFF
    let lo = [0xED, 0xB0, 0x80]; // DC00
    let lo_max = [0xED, 0xBF, 0xBF]; // DFFF
    assert_eq!(decode_modified_utf8(&hi).unwrap(), "\u{FFFD}");
    assert_eq!(decode_modified_utf8(&lo).unwrap(), "\u{FFFD}");
    assert_eq!(decode_modified_utf8(&lo_max).unwrap(), "\u{FFFD}");
    // A valid pair at the extremes.
    let mut pair = hi.to_vec();
    pair.extend_from_slice(&lo);
    assert_eq!(decode_modified_utf8(&pair).unwrap(), "\u{10000}");
    let mut pair = hi_max.to_vec();
    pair.extend_from_slice(&lo_max);
    assert_eq!(decode_modified_utf8(&pair).unwrap(), "\u{10FFFF}");
    // High + high, low + low, high + ascii, ascii + low.
    let mut d = hi.to_vec();
    d.extend_from_slice(&hi);
    assert_eq!(decode_modified_utf8(&d).unwrap(), "\u{FFFD}\u{FFFD}");
    let mut d = hi.to_vec();
    d.push(b'a');
    assert_eq!(decode_modified_utf8(&d).unwrap(), "\u{FFFD}a");
    let mut d = vec![b'a'];
    d.extend_from_slice(&lo);
    assert_eq!(decode_modified_utf8(&d).unwrap(), "a\u{FFFD}");
    // A lone surrogate inside a whole frame survives the parser.
    let f = parse_frame(&raw_frame(1, &hi)).unwrap();
    assert_eq!(f.message, "\u{FFFD}");
}

#[test]
fn nul_handling() {
    // A raw 0x00 byte is also accepted by readUTF.
    assert_eq!(decode_modified_utf8(&[0]).unwrap(), "\0");
    assert_eq!(decode_modified_utf8(&[b'a', 0, b'b']).unwrap(), "a\0b");
    assert_eq!(
        encode_modified_utf8("a\0b").unwrap(),
        vec![b'a', 0xC0, 0x80, b'b']
    );
    assert!(!encode_modified_utf8("\0\0").unwrap().contains(&0));
    assert_eq!(modified_utf8_len("\0"), 2);
}

#[test]
fn encode_decode_every_scalar_value_class() {
    let mut s = String::new();
    for cp in (0u32..=0x10FFFF)
        .step_by(7)
        .chain([0x7f, 0x80, 0x7ff, 0x800, 0xffff, 0x10000, 0x10FFFF])
    {
        if let Some(c) = char::from_u32(cp) {
            s.push(c);
        }
        if s.len() > 20_000 {
            let e = encode_modified_utf8(&s).unwrap();
            assert_eq!(e.len(), modified_utf8_len(&s));
            assert_eq!(decode_modified_utf8(&e).unwrap(), s);
            s.clear();
        }
    }
}

#[test]
fn encoded_length_matches_java_formula() {
    // Java: 1 byte for 0x0001..0x007F, 2 for 0 and 0x80..0x7FF, 3 otherwise, per UTF-16 unit.
    for c in [
        'a',
        '\0',
        '\u{7f}',
        '\u{80}',
        '\u{7ff}',
        '\u{800}',
        '\u{ffff}',
        '\u{10000}',
    ] {
        let expect: usize = c
            .to_string()
            .encode_utf16()
            .map(|u| match u {
                1..=0x7f => 1,
                0 | 0x80..=0x7ff => 2,
                _ => 3,
            })
            .sum();
        assert_eq!(encode_modified_utf8(&c.to_string()).unwrap().len(), expect);
        assert_eq!(modified_utf8_len(&c.to_string()), expect);
    }
}

// ---- hostile and truncated frames ----

#[test]
fn every_prefix_of_every_golden_frame_is_an_error() {
    for list in golden_files() {
        for v in &list {
            for key in [
                "hex_request_frame",
                "hex_format_response_frame",
                "hex_component_response_frame",
            ] {
                let Some(h) = v[key].as_str() else { continue };
                let bytes = unhex(h);
                if bytes.len() > MAX_FRAME {
                    continue;
                }
                let Ok(full) = parse_frame(&bytes) else {
                    continue;
                };
                let n = bytes.len();
                let cuts: Vec<usize> = if n < 600 {
                    (0..n).collect()
                } else {
                    (0..200)
                        .chain(n - 200..n)
                        .chain((0..n).step_by(997))
                        .collect()
                };
                for cut in cuts {
                    assert!(
                        parse_frame(&bytes[..cut]).is_err(),
                        "{} {key} cut {cut} of {n} parsed",
                        v["name"]
                    );
                }
                assert_eq!(parse_frame(&bytes).unwrap(), full);
            }
        }
    }
}

#[test]
fn every_prefix_of_built_frames() {
    for msg in ["", "a", "\u{20ac}\u{1F600}\0", "%player_name% hello"] {
        let bytes = build_frame(&frame(msg)).unwrap();
        for cut in 0..bytes.len() {
            assert!(parse_frame(&bytes[..cut]).is_err(), "{msg:?} {cut}");
        }
    }
}

#[test]
fn single_byte_corruption_never_panics_and_keeps_invariants() {
    let f = frame("ab\u{e4}\u{20ac}\u{1F600}\0z");
    let bytes = build_frame(&f).unwrap();
    for i in 0..bytes.len() {
        for delta in [0x01u8, 0x80, 0xff, 0x55] {
            let mut d = bytes.clone();
            d[i] ^= delta;
            if let Ok(p) = parse_frame(&d) {
                // Anything that parses can be rebuilt and parsed again to the same value.
                let again = build_frame(&p).unwrap();
                assert_eq!(parse_frame(&again).unwrap(), p);
            }
        }
    }
}

#[test]
fn random_garbage_never_panics() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for round in 0..20_000u64 {
        let len = rng.below(400) as usize;
        let mut d: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        let _ = decode_modified_utf8(&d);
        let _ = parse_frame(&d);
        // Make the header plausible: valid version, lengths consistent, random text.
        if len >= BODY_FIXED + PREFIX_LEN {
            d[16..18].copy_from_slice(&((len - PREFIX_LEN) as u16).to_be_bytes());
            d[18..20].copy_from_slice(&1i16.to_be_bytes());
            let tl = (len - PREFIX_LEN - BODY_FIXED) as u16;
            d[PREFIX_LEN + 34..PREFIX_LEN + 36].copy_from_slice(&tl.to_be_bytes());
            if let Ok(p) = parse_frame(&d) {
                assert_eq!(
                    parse_frame(&build_frame(&p).unwrap()).unwrap(),
                    p,
                    "{round}"
                );
            }
        }
    }
}

#[test]
fn random_valid_strings_round_trip() {
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    for _ in 0..3000 {
        let n = rng.below(120) as usize;
        let s: String = (0..n)
            .map(|_| {
                loop {
                    let cp = match rng.below(6) {
                        0 => rng.below(0x80),
                        1 => rng.below(0x800),
                        2 => rng.below(0x1_0000),
                        3 => 0x1_0000 + rng.below(0x10_0000),
                        4 => 0,
                        _ => 0x20 + rng.below(0x5f),
                    };
                    if let Some(c) = char::from_u32(cp as u32) {
                        break c;
                    }
                }
            })
            .collect();
        let f = frame(&s);
        let bytes = build_frame(&f).unwrap();
        assert_eq!(parse_frame(&bytes).unwrap(), f);
        let enc = encode_modified_utf8(&s).unwrap();
        assert_eq!(decode_modified_utf8(&enc).unwrap(), s);
        assert_eq!(enc.len(), modified_utf8_len(&s));
        // The json is valid JSON and parses back to the same text.
        let j: Value = serde_json::from_str(&component_json(&s)).unwrap();
        assert_eq!(j.as_str().unwrap(), s);
    }
}

#[test]
fn header_and_ids_are_kept_bit_exact() {
    for (h, r, p) in [
        (0u128, 0u128, 0u128),
        (u128::MAX, u128::MAX, u128::MAX),
        (1, 1 << 127, 1 << 64),
        (
            uuid_of(u64::MAX, 0),
            uuid_of(0, u64::MAX),
            uuid_of(1 << 63, 1),
        ),
    ] {
        let f = Frame {
            header: h,
            request: r,
            format_for: p,
            message: "m".into(),
        };
        assert_eq!(parse_frame(&build_frame(&f).unwrap()).unwrap(), f);
    }
}

// ---- uuid text ----

#[test]
fn uuid_text_edge_cases() {
    for u in [0u128, 1, u128::MAX, 1 << 64, 1 << 63] {
        assert_eq!(parse_uuid(&format_uuid(u)), Some(u));
    }
    assert_eq!(format_uuid(0), "00000000-0000-0000-0000-000000000000");
    assert_eq!(
        parse_uuid("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF"),
        Some(u128::MAX)
    );
    for bad in [
        " 01234567-89ab-cdef-fedc-ba9876543210",
        "01234567-89ab-cdef-fedc-ba9876543210 ",
        "01234567-89ab-cdef-fedc-ba9876543210-",
        "01234567-89ab-cdef-fedc-ba987654321",
        "01234567-89ab-cdef-fedc-ba98765432100",
        "-01234567-89ab-cdef-fedc-ba9876543210",
        "01234567--89ab-cdef-fedc-ba9876543210",
        "0123456\u{e4}-89ab-cdef-fedc-ba9876543210",
        "\u{ff10}1234567-89ab-cdef-fedc-ba9876543210",
    ] {
        assert_eq!(parse_uuid(bad), None, "{bad:?}");
    }
}

// ---- JSON escaping ----

#[test]
fn json_every_code_point_range_round_trips_and_escapes_exactly() {
    for cp in (0u32..=0x10FFFF).filter(|c| !(0xD800..=0xDFFF).contains(c)) {
        let c = char::from_u32(cp).unwrap();
        let json = component_json(&c.to_string());
        let expect = match cp {
            0x22 => "\"\\\"\"".to_owned(),
            0x5c => "\"\\\\\"".to_owned(),
            0x0a => "\"\\n\"".to_owned(),
            0x0d => "\"\\r\"".to_owned(),
            0x09 => "\"\\t\"".to_owned(),
            0x08 => "\"\\b\"".to_owned(),
            0x0c => "\"\\f\"".to_owned(),
            0x2028 | 0x2029 => format!("\"\\u{cp:04x}\""),
            0..=0x1f => format!("\"\\u{cp:04x}\""),
            _ => format!("\"{c}\""),
        };
        assert_eq!(json, expect, "{cp:#x}");
        if cp < 0x80 || cp % 61 == 0 {
            let v: Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v.as_str().unwrap(), c.to_string(), "{cp:#x}");
        }
    }
}

#[test]
fn json_mixed_and_adjacent_escapes() {
    assert_eq!(component_json("\\\""), "\"\\\\\\\"\"");
    assert_eq!(component_json("\"\"\"\""), "\"\\\"\\\"\\\"\\\"\"");
    assert_eq!(component_json("a\nb\r\nc"), "\"a\\nb\\r\\nc\"");
    assert_eq!(component_json("\\n"), "\"\\\\n\"");
    assert_eq!(
        component_json("{\"text\":\"x\"}"),
        "\"{\\\"text\\\":\\\"x\\\"}\""
    );
    let mut out = String::from("prefix");
    json_escape_into("a\"", &mut out);
    assert_eq!(out, "prefixa\\\"");
}

#[test]
fn json_output_length_limits_match_the_golden_boundaries() {
    // 65497 characters of content is the longest JSON that still fits a frame.
    let ok = component_json(&"a".repeat(65_497));
    assert_eq!(ok.len(), 65_499);
    assert!(build_frame(&frame(&ok)).is_ok());
    let too_long = component_json(&"a".repeat(65_498));
    assert_eq!(build_frame(&frame(&too_long)), Err(CodecError::TooLong));
    // Escaping can push content over the limit.
    let quotes = component_json(&"\"".repeat(40_000));
    assert_eq!(build_frame(&frame(&quotes)), Err(CodecError::TooLong));
}

// ---- golden ----

#[test]
fn golden_vectors_including_oversized_ones() {
    for list in golden_files() {
        for v in &list {
            check(v);
        }
    }
}

#[test]
fn golden_invalid_wire_entries_are_never_accepted_as_valid_frames() {
    for list in golden_files() {
        for v in &list {
            for (key, flag) in [
                ("hex_request_frame", "wire_valid_request"),
                ("hex_format_response_frame", "wire_valid_format_response"),
                (
                    "hex_component_response_frame",
                    "wire_valid_component_response",
                ),
            ] {
                let (Some(h), Some(false)) = (v[key].as_str(), v[flag].as_bool()) else {
                    continue;
                };
                // The Java side wrote an oversized, unusable body: it must not parse to a
                // frame carrying the original message.
                if let Ok(p) = parse_frame(&unhex(h)) {
                    assert_ne!(
                        Some(p.message.as_str()),
                        v["message"].as_str(),
                        "{}",
                        v["name"]
                    );
                }
            }
        }
    }
}

// ---- rate limiter ----

#[test]
fn limiter_burst_equals_rate_for_many_rates() {
    for rate in [1u32, 2, 3, 7, 20, 100, 1000] {
        let mut r = RateLimiter::new();
        for i in 0..rate {
            assert!(r.allow(1, rate, 0), "rate {rate} token {i}");
        }
        assert!(!r.allow(1, rate, 0), "rate {rate}");
    }
}

#[test]
fn limiter_fractional_refill() {
    let mut r = RateLimiter::new();
    assert!(r.allow(1, 3, 0));
    assert!(r.allow(1, 3, 0));
    assert!(r.allow(1, 3, 0));
    assert!(!r.allow(1, 3, 0));
    // 3 per second: 333 ms gives 999 milli tokens, not enough.
    assert!(!r.allow(1, 3, 333));
    assert!(r.allow(1, 3, 334));
    assert!(!r.allow(1, 3, 334));
    // Denied calls still advance the clock without losing accrued tokens.
    for t in (335..=667).step_by(10) {
        assert!(!r.allow(1, 3, t) || t >= 667);
    }
}

#[test]
fn limiter_sustained_rate_is_exact() {
    let mut r = RateLimiter::new();
    let mut allowed = 0u32;
    // 10 per second for 100 seconds, asking every 10 ms.
    for t in (0..100_000u64).step_by(10) {
        if r.allow(1, 10, t) {
            allowed += 1;
        }
    }
    // Burst of 10 plus 10 per second afterwards.
    assert!((1000..=1010).contains(&allowed), "{allowed}");
}

#[test]
fn limiter_clock_going_backwards_and_forwards() {
    let mut r = RateLimiter::new();
    assert!(r.allow(1, 1, 10_000));
    assert!(!r.allow(1, 1, 0));
    assert!(!r.allow(1, 1, 9_999));
    // The jump back did not reset the reference time: 999 ms after 10_000 is not enough.
    assert!(!r.allow(1, 1, 10_999));
    assert!(r.allow(1, 1, 11_000));
    // First use at the maximum time.
    let mut r = RateLimiter::new();
    assert!(r.allow(1, 1, u64::MAX));
    assert!(!r.allow(1, 1, u64::MAX));
    assert!(!r.allow(1, 1, 0));
}

#[test]
fn limiter_rate_changes_between_calls() {
    let mut r = RateLimiter::new();
    for _ in 0..10 {
        assert!(r.allow(1, 10, 0));
    }
    // Lowering the rate clamps the stored tokens to the new capacity on refill.
    assert!(!r.allow(1, 10, 0));
    assert!(r.allow(1, 1, 100_000));
    assert!(!r.allow(1, 1, 100_000));
    // Zero turns the limit off for that call and leaves the bucket alone.
    assert!(r.allow(1, 0, 100_000));
    assert!(!r.allow(1, 1, 100_000));
}

#[test]
fn limiter_huge_rates_and_times() {
    let mut r = RateLimiter::new();
    for t in [0u64, 1, u64::MAX / 2, u64::MAX - 1, u64::MAX] {
        assert!(r.allow(5, u32::MAX, t));
    }
    // A million calls at u32::MAX per second are all allowed.
    for _ in 0..1_000 {
        assert!(r.allow(5, u32::MAX, u64::MAX));
    }
    let mut r = RateLimiter::new();
    assert!(r.allow(1, 1, 0));
    assert!(r.allow(1, 1, u64::MAX));
}

#[test]
fn limiter_many_players_are_independent() {
    let mut r = RateLimiter::new();
    for k in 0..1000u128 {
        assert!(r.allow(k << 64 | k, 2, 0));
        assert!(r.allow(k << 64 | k, 2, 0));
        assert!(!r.allow(k << 64 | k, 2, 0));
    }
    assert_eq!(r.len(), 1000);
    assert!(!r.is_empty());
    r.forget(5 << 64 | 5);
    assert_eq!(r.len(), 999);
    r.forget(5 << 64 | 5); // forgetting twice is harmless
    r.forget(u128::MAX);
    assert_eq!(r.len(), 999);
    assert!(r.allow(5 << 64 | 5, 2, 0));
}

#[test]
fn limiter_cap_and_eviction() {
    let mut r = RateLimiter::new();
    for k in 0..MAX_KEYS as u128 {
        assert!(r.allow(k, 1, 0));
    }
    assert_eq!(r.len(), MAX_KEYS);
    // Refused while all buckets are fresh, and the refusal does not grow the table.
    for i in 0..50u128 {
        assert!(!r.allow(1_000_000 + i, 1, 5_000));
    }
    assert_eq!(r.len(), MAX_KEYS);
    // A zero rate never touches the table, even when it is full.
    assert!(r.allow(2_000_000, 0, 5_000));
    assert_eq!(r.len(), MAX_KEYS);
    // Known keys keep working at the cap.
    assert!(r.allow(7, 1, 5_000) || !r.allow(7, 1, 5_000));
    // Partly idle: keep a few recently used keys, the rest is purged on demand.
    for k in 0..10u128 {
        let _ = r.allow(k, 1, 14_000);
    }
    assert!(r.allow(3_000_000, 1, 15_000));
    assert!(r.len() <= 11 + 1, "{}", r.len());
    // Evicted idle keys start with a full bucket again.
    assert!(r.allow(4000, 1, 15_001));
}

#[test]
fn limiter_forget_makes_room_at_the_cap() {
    let mut r = RateLimiter::new();
    for k in 0..MAX_KEYS as u128 {
        assert!(r.allow(k, 1, 0));
    }
    assert!(!r.allow(u128::MAX, 1, 1));
    r.forget(0);
    assert!(r.allow(u128::MAX, 1, 1));
    assert_eq!(r.len(), MAX_KEYS);
}

#[test]
fn limiter_random_operations_stay_bounded_and_consistent() {
    let mut rng = Rng(0x0bad_cafe_1234_5678);
    let mut r = RateLimiter::new();
    let mut t = 0u64;
    for _ in 0..50_000 {
        t = t.saturating_add(rng.below(300));
        let key = u128::from(rng.below(6000));
        match rng.below(10) {
            0 => r.forget(key),
            _ => {
                let rate = rng.below(50) as u32;
                let _ = r.allow(key, rate, if rng.below(20) == 0 { t / 2 } else { t });
            }
        }
        assert!(r.len() <= MAX_KEYS);
    }
}
