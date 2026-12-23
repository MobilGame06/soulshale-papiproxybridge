//! Byte-for-byte comparison with frames produced by the real Java classes of the original
//! (`tests/golden/*.json`). The test does nothing when the folder is absent.
//!
//! Entry fields: `name`, `player` (the requester), `request_uuid`, `format_for`, `message`,
//! `formatted` (what the placeholder API returned), `component_json`, `hex_request_frame`,
//! `hex_format_response_frame`, `hex_component_response_frame`, `wire_valid_*`, and `lossy`
//! (the text holds a lone surrogate, which a Rust string cannot; only the frame is parsed).

use serde_json::Value;

use crate::codec::{self, COMPONENT_REQUEST, FORMAT_REQUEST};
use crate::config::{Config, MAX_REQUEST_CHARS_LIMIT};
use crate::handler::Handler;
use crate::handler::mock::Mock;

pub(crate) fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str()
}

fn uuid(v: &Value, key: &str) -> u128 {
    codec::parse_uuid(text(v, key).unwrap()).unwrap()
}

fn valid(v: &Value, which: &str) -> bool {
    v[format!("wire_valid_{which}")].as_bool() == Some(true)
}

pub(crate) fn check(v: &Value) {
    let name = text(v, "name").unwrap_or("?");
    let lossy = v["lossy"].as_bool() == Some(true);
    let requester = uuid(v, "player");
    let format_for = uuid(v, "format_for");

    if valid(v, "request") {
        let bytes = unhex(text(v, "hex_request_frame").unwrap());
        let f = codec::parse_frame(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(f.header, requester, "{name}");
        assert_eq!(f.request, uuid(v, "request_uuid"), "{name}");
        assert_eq!(f.format_for, format_for, "{name}");
        if !lossy {
            assert_eq!(f.message, text(v, "message").unwrap(), "{name}");
            assert_eq!(codec::build_frame(&f).unwrap(), bytes, "{name}: request");
        }
    }
    if lossy {
        return;
    }
    // Entries whose Java side failed to write a request (`writeUTF` threw) carry no frames.
    let (Some(formatted), Some(request_hex)) = (text(v, "formatted"), text(v, "hex_request_frame"))
    else {
        return;
    };
    if let Some(j) = text(v, "component_json") {
        assert_eq!(codec::component_json(formatted), j, "{name}: json");
    }
    // The whole handler: request in, answer frames out, compared with the Java bytes.
    let request = unhex(request_hex);
    for (channel, which, response_hex) in [
        (
            FORMAT_REQUEST,
            "format_response",
            "hex_format_response_frame",
        ),
        (
            COMPONENT_REQUEST,
            "component_response",
            "hex_component_response_frame",
        ),
    ] {
        if !valid(v, "request") || !valid(v, which) {
            continue;
        }
        let m = Mock::with_online(&[requester, format_for]);
        *m.fixed.lock().unwrap() = Some(formatted.to_owned());
        // The most permissive request limit the config allows. The original has no such limit,
        // so longer requests are the one intended difference: they get no answer.
        let config = Config {
            max_request_chars: MAX_REQUEST_CHARS_LIMIT,
            requests_per_second: 0,
            ..Config::default()
        };
        let too_long = text(v, "message")
            .is_some_and(|t| t.chars().count() > MAX_REQUEST_CHARS_LIMIT as usize);
        let h = Handler::new(config);
        // The proxy sends on the connection of the player to format for.
        h.handle(&m, format_for, channel, &request, 0);
        let sent = m.sent.lock().unwrap();
        if too_long {
            assert!(sent.is_empty(), "{name}: {channel} over the request limit");
            continue;
        }
        assert_eq!(sent.len(), 1, "{name}: {channel}");
        assert_eq!(
            sent[0].2,
            unhex(text(v, response_hex).unwrap()),
            "{name}: {channel}"
        );
    }
}

#[test]
fn golden_vectors_match_the_real_classes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let list: Vec<Value> = serde_json::from_str(&raw).unwrap();
        for v in &list {
            check(v);
        }
    }
}

#[test]
fn the_checker_accepts_a_self_made_entry() {
    let requester = codec::uuid_of(1, 2);
    let f = codec::Frame {
        header: requester,
        request: codec::uuid_of(3, 4),
        format_for: requester,
        message: "m".into(),
    };
    let hex = |b: Vec<u8>| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let resp = |msg: &str| {
        hex(codec::build_frame(&codec::Frame {
            message: msg.into(),
            ..f.clone()
        })
        .unwrap())
    };
    let v = serde_json::json!({
        "name": "self",
        "player": codec::format_uuid(requester),
        "request_uuid": codec::format_uuid(f.request),
        "format_for": codec::format_uuid(requester),
        "message": "m",
        "formatted": "a\"b",
        "component_json": "\"a\\\"b\"",
        "hex_request_frame": hex(codec::build_frame(&f).unwrap()),
        "hex_format_response_frame": resp("a\"b"),
        "hex_component_response_frame": resp("\"a\\\"b\""),
        "wire_valid_request": true,
        "wire_valid_format_response": true,
        "wire_valid_component_response": true,
    });
    check(&v);
}
