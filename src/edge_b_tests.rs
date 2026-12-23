//! Edge case tests for the request handler (every decision path of prepare and execute).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::codec::{
    self, COMPONENT_REQUEST, COMPONENT_RESPONSE, FORMAT_REQUEST, FORMAT_RESPONSE, Frame, uuid_of,
};
use crate::config::{Config, LogLevel};
use crate::handler::{Handler, Host, Job, Outcome, Prepared, Skip, Stats};

const ALICE: u128 = uuid_of(1, 1);
const BOB: u128 = uuid_of(2, 2);
const CAROL: u128 = uuid_of(3, 3);
const REQ: u128 = uuid_of(9, 9);

type Sent = Vec<(u128, String, Vec<u8>)>;

/// A host whose behavior each test scripts.
#[derive(Default)]
struct TestHost {
    online: Mutex<HashSet<u128>>,
    sent: Mutex<Sent>,
    resolved: Mutex<Vec<(Option<u128>, String)>>,
    logs: Mutex<Vec<(LogLevel, String)>>,
    fail_send: AtomicBool,
    /// `None`: replace `%x%` with `VALUE`; `Some(Err)`: fail; `Some(Ok)`: fixed answer.
    answer: Mutex<Option<Result<String, String>>>,
}

impl TestHost {
    fn online(ids: &[u128]) -> TestHost {
        let h = TestHost::default();
        h.online.lock().unwrap().extend(ids.iter().copied());
        h
    }
    fn answer(&self, a: Result<String, String>) {
        *self.answer.lock().unwrap() = Some(a);
    }
    fn sent_count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
    fn last_reply(&self) -> (u128, String, Frame) {
        let s = self.sent.lock().unwrap();
        let (p, c, d) = s.last().unwrap().clone();
        (p, c, codec::parse_frame(&d).unwrap())
    }
    fn log_text(&self) -> String {
        let l = self.logs.lock().unwrap();
        l.iter()
            .map(|(_, m)| m.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn warns(&self) -> usize {
        self.logs
            .lock()
            .unwrap()
            .iter()
            .filter(|(l, _)| *l == LogLevel::Warn)
            .count()
    }
}

impl Host for TestHost {
    fn is_online(&self, p: u128) -> bool {
        self.online.lock().unwrap().contains(&p)
    }
    fn resolve(&self, p: Option<u128>, text: &str) -> Result<String, String> {
        self.resolved.lock().unwrap().push((p, text.to_owned()));
        match self.answer.lock().unwrap().clone() {
            Some(a) => a,
            None => Ok(text.replace("%x%", "VALUE")),
        }
    }
    fn send(&self, p: u128, c: &str, d: &[u8]) -> Result<(), String> {
        if self.fail_send.load(Ordering::Relaxed) {
            return Err("nope".into());
        }
        self.sent
            .lock()
            .unwrap()
            .push((p, c.to_owned(), d.to_vec()));
        Ok(())
    }
    fn log(&self, l: LogLevel, m: &str) {
        self.logs.lock().unwrap().push((l, m.to_owned()));
    }
}

fn frame(header: u128, format_for: u128, msg: &str) -> Vec<u8> {
    frame_id(header, REQ, format_for, msg)
}

fn frame_id(header: u128, request: u128, format_for: u128, msg: &str) -> Vec<u8> {
    codec::build_frame(&Frame {
        header,
        request,
        format_for,
        message: msg.into(),
    })
    .unwrap()
}

fn with(f: impl FnOnce(&mut Config)) -> Handler {
    let mut c = Config::default();
    f(&mut c);
    Handler::new(c)
}

fn stats(requests: u64, answered: u64, errors: u64, dropped: u64) -> Stats {
    Stats {
        requests,
        answered,
        errors,
        dropped,
    }
}

fn skip(r: Prepared) -> Skip {
    match r {
        Prepared::Skip(s) => s,
        Prepared::Job(j) => panic!("expected a skip, got {j:?}"),
    }
}

fn job(r: Prepared) -> Job {
    match r {
        Prepared::Job(j) => j,
        Prepared::Skip(s) => panic!("expected a job, got {s:?}"),
    }
}

// ---- channel, enabled, component ----

#[test]
fn channel_matching_is_exact() {
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    let b = frame(ALICE, ALICE, "x");
    for ch in [
        "PAPIPROXYBRIDGE:FORMAT-REQUEST",
        "Papiproxybridge:format-request",
        "papiproxybridge:Format-Request",
        "minecraft:format-request",
        "papiproxybridge:format-request ",
        " papiproxybridge:format-request",
        "papiproxybridge:format-request\0",
        "papiproxybridge:format_request",
        "papiproxybridge:component-requests",
        "papiproxybridge",
        "BungeeCord",
    ] {
        assert_eq!(
            skip(h.prepare(&m, ALICE, ch, &b, 0)),
            Skip::NotOurs,
            "{ch:?}"
        );
    }
    assert_eq!(h.stats(), Stats::default());
}

#[test]
fn disabled_wins_over_everything_and_counts_requests() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.enabled = false);
    // Garbage and valid frames are both Disabled and never parsed (no error counted).
    for ch in [FORMAT_REQUEST, COMPONENT_REQUEST] {
        assert_eq!(
            skip(h.prepare(&m, ALICE, ch, b"garbage", 0)),
            Skip::Disabled
        );
        let b = frame(ALICE, ALICE, "x");
        assert_eq!(skip(h.prepare(&m, ALICE, ch, &b, 0)), Skip::Disabled);
    }
    assert_eq!(h.stats(), stats(4, 0, 0, 4));
    assert!(m.logs.lock().unwrap().is_empty());
    // Re-enabling works at once.
    h.set_config(Config::default());
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0),
        Prepared::Job(_)
    ));
}

#[test]
fn component_off_only_affects_the_component_channel_and_skips_parsing() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.component_channel = false);
    assert_eq!(
        skip(h.prepare(&m, ALICE, COMPONENT_REQUEST, b"\xff\xff", 0)),
        Skip::ComponentOff
    );
    assert_eq!(h.stats(), stats(1, 0, 0, 1));
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0),
        Some(Outcome::Answered)
    );
}

#[test]
fn component_off_does_not_consume_rate_limit_tokens() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| {
        c.component_channel = false;
        c.requests_per_second = 1;
    });
    for _ in 0..10 {
        assert_eq!(
            skip(h.prepare(&m, ALICE, COMPONENT_REQUEST, b"x", 0)),
            Skip::ComponentOff
        );
    }
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0),
        Prepared::Job(_)
    ));
}

// ---- routing: requester, connection, format_for ----

#[test]
fn routing_matrix() {
    // Ok when the connection is the requester or the format target; a different format target
    // additionally needs allow_format_for_other_players.
    let players = [ALICE, BOB, CAROL];
    for allow in [true, false] {
        for &header in &players {
            for &connection in &players {
                for &format_for in &players {
                    let m = TestHost::online(&players);
                    let h = with(|c| c.allow_format_for_other_players = allow);
                    let b = frame(header, format_for, "x");
                    let r = h.prepare(&m, connection, FORMAT_REQUEST, &b, 0);
                    let involved = header == connection || format_for == connection;
                    let other = format_for != header;
                    let want = if !involved {
                        Some(Skip::NotAllowed)
                    } else if other && !allow {
                        Some(Skip::OtherPlayerDenied)
                    } else {
                        None
                    };
                    match (want, r) {
                        (None, Prepared::Job(j)) => {
                            assert_eq!(j.connection, connection);
                            assert_eq!(j.requester, header);
                            assert_eq!(j.format_for, format_for);
                        }
                        (Some(w), Prepared::Skip(s)) => assert_eq!(w, s),
                        (w, r) => {
                            panic!("{header:x} {connection:x} {format_for:x} {allow}: {w:?} {r:?}")
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn requester_must_be_online_unless_it_is_the_connection() {
    let h = Handler::new(Config::default());
    let m = TestHost::online(&[BOB]);
    assert_eq!(
        h.handle(&m, BOB, FORMAT_REQUEST, &frame(ALICE, BOB, "x"), 0),
        Some(Outcome::UnknownPlayer)
    );
    assert_eq!(m.sent_count(), 0);
    assert!(m.resolved.lock().unwrap().is_empty());
    m.online.lock().unwrap().insert(ALICE);
    assert_eq!(
        h.handle(&m, BOB, FORMAT_REQUEST, &frame(ALICE, BOB, "x"), 0),
        Some(Outcome::Answered)
    );
    let (to, ch, f) = m.last_reply();
    assert_eq!(
        (to, ch.as_str(), f.header, f.format_for),
        (BOB, FORMAT_RESPONSE, ALICE, BOB)
    );
    assert_eq!(h.stats(), stats(2, 1, 0, 1));
}

#[test]
fn requester_is_the_connection_and_formats_for_an_offline_player() {
    // The original formats for an OfflinePlayer; format_for need not be online.
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    assert_eq!(
        h.handle(&m, ALICE, COMPONENT_REQUEST, &frame(ALICE, BOB, "%x%"), 0),
        Some(Outcome::Answered)
    );
    assert_eq!(m.resolved.lock().unwrap()[0].0, Some(BOB));
    let (to, ch, f) = m.last_reply();
    assert_eq!((to, ch.as_str()), (ALICE, COMPONENT_RESPONSE));
    assert_eq!(f.message, "\"VALUE\"");
}

#[test]
fn reply_header_is_the_requester_not_the_connection() {
    let m = TestHost::online(&[ALICE, BOB]);
    let h = Handler::new(Config::default());
    h.handle(&m, BOB, FORMAT_REQUEST, &frame_id(ALICE, REQ, BOB, "x"), 0);
    let (_, _, f) = m.last_reply();
    assert_eq!((f.header, f.request, f.format_for), (ALICE, REQ, BOB));
}

#[test]
fn player_leaving_between_prepare_and_execute() {
    let m = TestHost::online(&[ALICE, BOB]);
    let h = Handler::new(Config::default());
    // Requester leaves: ignored.
    let j = job(h.prepare(&m, BOB, FORMAT_REQUEST, &frame(ALICE, BOB, "x"), 0));
    m.online.lock().unwrap().remove(&ALICE);
    assert_eq!(h.execute(&m, j), Outcome::UnknownPlayer);
    // Connection player leaves (requester == connection): the host's send fails, counted.
    let j = job(h.prepare(&m, BOB, FORMAT_REQUEST, &frame(BOB, BOB, "x"), 0));
    m.fail_send.store(true, Ordering::Relaxed);
    m.online.lock().unwrap().remove(&BOB);
    assert_eq!(h.execute(&m, j), Outcome::Failed);
    assert_eq!(h.stats(), stats(2, 0, 1, 1));
    assert_eq!(m.sent_count(), 0);
}

// ---- size limits ----

#[test]
fn max_request_chars_boundaries() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.max_request_chars = 10);
    let go = |s: &str| h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, s), 0);
    assert!(matches!(go(""), Prepared::Job(_)));
    assert!(matches!(go(&"a".repeat(10)), Prepared::Job(_)));
    assert_eq!(skip(go(&"a".repeat(11))), Skip::TooLong);
    // Multi-byte characters count once: 10 euro signs (30 bytes) pass, 11 do not.
    assert!(matches!(go(&"\u{20ac}".repeat(10)), Prepared::Job(_)));
    assert_eq!(skip(go(&"\u{20ac}".repeat(11))), Skip::TooLong);
    // Supplementary characters count once too (not as two UTF-16 units).
    assert!(matches!(go(&"\u{1F600}".repeat(10)), Prepared::Job(_)));
    assert_eq!(skip(go(&"\u{1F600}".repeat(11))), Skip::TooLong);
    // NUL counts as a character.
    assert!(matches!(go(&"\0".repeat(10)), Prepared::Job(_)));
    assert_eq!(skip(go(&"\0".repeat(11))), Skip::TooLong);
    assert_eq!(h.stats().dropped, 4);
}

#[test]
fn max_request_chars_one_and_the_largest_value() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.max_request_chars = 1);
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "a"), 0),
        Prepared::Job(_)
    ));
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "ab"), 0)),
        Skip::TooLong
    );
    let limit = crate::config::MAX_REQUEST_CHARS_LIMIT;
    let h = with(|c| c.max_request_chars = limit);
    let max = "a".repeat(limit as usize);
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, &max), 0),
        Prepared::Job(_)
    ));
}

#[test]
fn frame_size_boundaries_on_input() {
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    // The largest frame the codec can build is exactly MAX_FRAME; it parses, but is far over
    // the default max_request_chars: TooLong, not Malformed.
    let text = "a".repeat(codec::MAX_BODY - codec::BODY_FIXED);
    let b = frame(ALICE, ALICE, &text);
    assert_eq!(b.len(), codec::MAX_FRAME);
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0)),
        Skip::TooLong
    );
    // One byte more than any frame can hold is malformed (and does not panic).
    let mut big = b.clone();
    big.push(0);
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &big, 0)),
        Skip::Malformed
    );
    assert_eq!(h.stats(), stats(2, 0, 1, 1));
}

#[test]
fn empty_data_and_empty_message() {
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &[], 0)),
        Skip::Malformed
    );
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, ""), 0),
        Some(Outcome::Answered)
    );
    assert_eq!(m.last_reply().2.message, "");
    assert_eq!(
        h.handle(&m, ALICE, COMPONENT_REQUEST, &frame(ALICE, ALICE, ""), 0),
        Some(Outcome::Answered)
    );
    assert_eq!(m.last_reply().2.message, "\"\"");
    assert_eq!(h.stats(), stats(3, 2, 1, 0));
}

// ---- rate limit ----

#[test]
fn rate_limit_exact_burst_and_recovery() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.requests_per_second = 2);
    let b = frame(ALICE, ALICE, "x");
    let go = |t| h.prepare(&m, ALICE, FORMAT_REQUEST, &b, t);
    assert!(matches!(go(0), Prepared::Job(_)));
    assert!(matches!(go(0), Prepared::Job(_)));
    assert_eq!(skip(go(0)), Skip::RateLimited);
    assert_eq!(skip(go(499)), Skip::RateLimited);
    assert!(matches!(go(500), Prepared::Job(_)));
    assert_eq!(skip(go(500)), Skip::RateLimited);
    // After a long pause only the burst (2) is available again.
    assert!(matches!(go(100_000), Prepared::Job(_)));
    assert!(matches!(go(100_000), Prepared::Job(_)));
    assert_eq!(skip(go(100_000)), Skip::RateLimited);
}

#[test]
fn rate_limit_applies_before_parsing_and_to_garbage() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.requests_per_second = 1);
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, b"junk", 0)),
        Skip::Malformed
    );
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, b"junk", 0)),
        Skip::RateLimited
    );
    assert_eq!(h.stats(), stats(2, 0, 1, 1));
}

#[test]
fn rate_limit_zero_is_unlimited_and_keyed_by_connection() {
    let m = TestHost::online(&[ALICE, BOB]);
    let h = with(|c| c.requests_per_second = 0);
    for _ in 0..1000 {
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0),
            Prepared::Job(_)
        ));
    }
    let h = with(|c| c.requests_per_second = 1);
    // Bob's connection, frame claims alice as requester: still bob's bucket.
    assert!(matches!(
        h.prepare(&m, BOB, FORMAT_REQUEST, &frame(ALICE, BOB, "x"), 0),
        Prepared::Job(_)
    ));
    assert_eq!(
        skip(h.prepare(&m, BOB, FORMAT_REQUEST, &frame(BOB, BOB, "x"), 0)),
        Skip::RateLimited
    );
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0),
        Prepared::Job(_)
    ));
}

#[test]
fn rate_limit_change_through_reload_applies() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.requests_per_second = 1);
    let b = frame(ALICE, ALICE, "x");
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0),
        Prepared::Job(_)
    ));
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0)),
        Skip::RateLimited
    );
    h.reload_from(Ok("requests_per_second = 0".into()));
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0),
        Prepared::Job(_)
    ));
}

#[test]
fn clock_going_backwards_does_not_panic_or_grant_tokens() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.requests_per_second = 1);
    let b = frame(ALICE, ALICE, "x");
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 10_000),
        Prepared::Job(_)
    ));
    assert_eq!(
        skip(h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0)),
        Skip::RateLimited
    );
    // A huge forward jump refills (and must not overflow).
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &b, u64::MAX),
        Prepared::Job(_)
    ));
}

// ---- handshake and text replacement ----

#[test]
fn handshake_variants() {
    let h = Handler::new(Config::default());
    let hs = codec::HANDSHAKE_PLACEHOLDER;
    let cases: Vec<(String, String)> = vec![
        (hs.into(), "confirmed".into()),
        (format!("{hs}{hs}"), "confirmedconfirmed".into()),
        (
            format!("{hs}papiproxybridge_handshake%"),
            "confirmedpapiproxybridge_handshake%".into(),
        ),
        (format!("%{hs}%"), "%confirmed%".into()),
        (
            "%PAPIPROXYBRIDGE_HANDSHAKE%".into(),
            "%PAPIPROXYBRIDGE_HANDSHAKE%".into(),
        ),
        (
            "%papiproxybridge_handshake".into(),
            "%papiproxybridge_handshake".into(),
        ),
        (
            "%papiproxybridge_handshake %".into(),
            "%papiproxybridge_handshake %".into(),
        ),
        (
            format!("a.*[b](c){hs}$1\\"),
            "a.*[b](c)confirmed$1\\".into(),
        ),
        (format!("{hs} %x%"), "confirmed VALUE".into()),
    ];
    for (input, want) in cases {
        let m = TestHost::online(&[ALICE]);
        let b = frame(ALICE, ALICE, &input);
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
            Some(Outcome::Answered)
        );
        assert_eq!(m.last_reply().2.message, want, "{input:?}");
    }
}

#[test]
fn regex_and_replacement_specials_are_literal() {
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    let text = "^$.*+?()[]{}|\\ $0 ${x} %x%";
    h.handle(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, text), 0);
    assert_eq!(m.last_reply().2.message, "^$.*+?()[]{}|\\ $0 ${x} VALUE");
}

// ---- resolver results ----

#[test]
fn resolver_results_empty_nul_unicode() {
    let h = Handler::new(Config::default());
    for kind in [FORMAT_REQUEST, COMPONENT_REQUEST] {
        for answer in [
            "",
            "\0",
            "a\0b",
            "\u{FFFD}",
            "\u{1F600}\u{10FFFF}",
            "\u{ffff}",
            "\n\r\t\\\"/",
        ] {
            let m = TestHost::online(&[ALICE]);
            m.answer(Ok(answer.into()));
            let b = frame(ALICE, ALICE, "x");
            assert_eq!(
                h.handle(&m, ALICE, kind, &b, 0),
                Some(Outcome::Answered),
                "{answer:?}"
            );
            let (_, _, f) = m.last_reply();
            if kind == FORMAT_REQUEST {
                assert_eq!(f.message, answer);
            } else {
                let json = &f.message;
                assert!(json.starts_with('"') && json.ends_with('"'));
                assert!(!json.contains('\0') && !json.contains('\n'), "{json:?}");
            }
        }
    }
}

#[test]
fn resolver_error_is_counted_and_logged_without_the_message() {
    let m = TestHost::online(&[ALICE]);
    m.answer(Err("placeholder blew up".into()));
    let h = Handler::new(Config::default());
    let b = frame(ALICE, ALICE, "SECRET-TEXT");
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
        Some(Outcome::Failed)
    );
    assert_eq!(h.stats(), stats(1, 0, 1, 0));
    assert_eq!(m.sent_count(), 0);
    let logs = m.logs.lock().unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, LogLevel::Warn);
    assert!(logs[0].1.contains("placeholder blew up"));
    assert!(!logs[0].1.contains("SECRET-TEXT"));
}

#[test]
fn huge_resolver_output_is_dropped_not_truncated() {
    let h = Handler::new(Config::default());
    for kind in [FORMAT_REQUEST, COMPONENT_REQUEST] {
        let m = TestHost::online(&[ALICE]);
        m.answer(Ok("a".repeat(10_000_000)));
        let b = frame(ALICE, ALICE, "x");
        assert_eq!(
            h.handle(&m, ALICE, kind, &b, 0),
            Some(Outcome::ReplyTooLarge)
        );
        assert_eq!(m.sent_count(), 0);
    }
    // Multi-byte output: 21846 euro signs are 65538 bytes in modified UTF-8.
    // NUL takes two bytes there, so 32768 of them do not fit either.
    for answer in ["\u{20ac}".repeat(21_846), "\0".repeat(32_768)] {
        let m = TestHost::online(&[ALICE]);
        m.answer(Ok(answer));
        let b = frame(ALICE, ALICE, "x");
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
            Some(Outcome::ReplyTooLarge)
        );
    }
    assert_eq!(h.stats(), stats(4, 0, 0, 4));
}

#[test]
fn send_failure_is_an_error_and_does_not_count_as_answered() {
    let m = TestHost::online(&[ALICE]);
    m.fail_send.store(true, Ordering::Relaxed);
    let h = Handler::new(Config::default());
    let b = frame(ALICE, ALICE, "x");
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
        Some(Outcome::Failed)
    );
    assert_eq!(h.stats(), stats(1, 0, 1, 0));
    m.fail_send.store(false, Ordering::Relaxed);
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
        Some(Outcome::Answered)
    );
    assert_eq!(h.stats(), stats(2, 1, 1, 0));
}

// ---- counters ----

#[test]
fn counters_add_up_for_a_mixed_run() {
    let m = TestHost::online(&[ALICE, BOB]);
    let h = with(|c| {
        c.max_request_chars = 4;
        c.allow_format_for_other_players = false;
        c.requests_per_second = 0;
    });
    let ok = frame(ALICE, ALICE, "x");
    let go = |data: &[u8], ch: &str| h.handle(&m, ALICE, ch, data, 0);
    assert_eq!(go(&ok, FORMAT_REQUEST), Some(Outcome::Answered));
    assert_eq!(go(&ok, "x:y"), None); // not counted
    assert_eq!(go(b"zz", FORMAT_REQUEST), None); // error
    let mut v = ok.clone();
    v[19] = 7;
    assert_eq!(go(&v, FORMAT_REQUEST), None); // error (version)
    assert_eq!(go(&frame(BOB, BOB, "x"), FORMAT_REQUEST), None); // dropped
    assert_eq!(go(&frame(ALICE, BOB, "x"), FORMAT_REQUEST), None); // dropped
    assert_eq!(go(&frame(ALICE, ALICE, "12345"), FORMAT_REQUEST), None); // dropped
    m.fail_send.store(true, Ordering::Relaxed);
    assert_eq!(go(&ok, FORMAT_REQUEST), Some(Outcome::Failed)); // error
    assert_eq!(h.stats(), stats(7, 1, 3, 3));
    h.note_error();
    assert_eq!(h.stats().errors, 4);
}

// ---- re-entrancy, duplicates, concurrency ----

/// A host that calls back into the handler from inside `resolve`, `send` and `log`.
struct Reentrant {
    handler: Arc<Handler>,
    depth: AtomicUsize,
    inner: Mutex<Vec<Prepared>>,
}

impl Host for Reentrant {
    fn is_online(&self, _: u128) -> bool {
        true
    }
    fn resolve(&self, _: Option<u128>, text: &str) -> Result<String, String> {
        if self.depth.fetch_add(1, Ordering::Relaxed) == 0 {
            // None of this may deadlock on a handler lock.
            let b = frame(ALICE, ALICE, "inner");
            let r = self.handler.prepare(self, ALICE, FORMAT_REQUEST, &b, 0);
            self.inner.lock().unwrap().push(r);
            let _ = self.handler.stats();
            self.handler.set_debug(true);
            self.handler.set_config(Config::default());
            self.handler.forget_player(BOB);
        }
        Ok(text.to_owned())
    }
    fn send(&self, _: u128, _: &str, _: &[u8]) -> Result<(), String> {
        let _ = self.handler.config();
        Ok(())
    }
    fn log(&self, _: LogLevel, _: &str) {
        let _ = self.handler.stats();
        let _ = self.handler.config();
    }
}

#[test]
fn reentrant_host_does_not_deadlock() {
    let h = Arc::new(Handler::new(Config::default()));
    let host = Reentrant {
        handler: Arc::clone(&h),
        depth: AtomicUsize::new(0),
        inner: Mutex::new(Vec::new()),
    };
    let b = frame(ALICE, ALICE, "outer");
    let j = job(h.prepare(&host, ALICE, FORMAT_REQUEST, &b, 0));
    assert_eq!(h.execute(&host, j), Outcome::Answered);
    assert!(matches!(host.inner.lock().unwrap()[0], Prepared::Job(_)));
    assert_eq!(h.stats().requests, 2);
    assert_eq!(h.stats().answered, 1);
}

#[test]
fn duplicate_request_ids_are_both_answered() {
    let m = TestHost::online(&[ALICE]);
    let h = Handler::new(Config::default());
    let b = frame(ALICE, ALICE, "%x%");
    for _ in 0..2 {
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &b, 0),
            Some(Outcome::Answered)
        );
    }
    assert_eq!(m.sent_count(), 2);
    assert_eq!(h.stats().answered, 2);
}

#[test]
fn jobs_can_run_out_of_order_and_repeatedly() {
    let m = TestHost::online(&[ALICE, BOB]);
    let h = Handler::new(Config::default());
    let ba = frame_id(ALICE, uuid_of(5, 1), ALICE, "a");
    let bb = frame_id(BOB, uuid_of(5, 2), BOB, "b");
    let ja = job(h.prepare(&m, ALICE, FORMAT_REQUEST, &ba, 0));
    let jb = job(h.prepare(&m, BOB, FORMAT_REQUEST, &bb, 0));
    assert_eq!(h.execute(&m, jb), Outcome::Answered);
    assert_eq!(h.execute(&m, ja.clone()), Outcome::Answered);
    assert_eq!(h.execute(&m, ja), Outcome::Answered);
    let s = m.sent.lock().unwrap();
    assert_eq!(s.len(), 3);
    assert_eq!((s[0].0, s[1].0, s[2].0), (BOB, ALICE, ALICE));
}

#[test]
fn many_players_concurrently() {
    let players: Vec<u128> = (1..=64u64).map(|i| uuid_of(100, i)).collect();
    let m = Arc::new(TestHost::online(&players));
    let h = Arc::new(with(|c| c.requests_per_second = 0));
    let per_thread = 200u64;
    let threads: Vec<_> = players
        .iter()
        .map(|&p| {
            let (m, h) = (Arc::clone(&m), Arc::clone(&h));
            std::thread::spawn(move || {
                for i in 0..per_thread {
                    let kind = if i % 2 == 0 {
                        FORMAT_REQUEST
                    } else {
                        COMPONENT_REQUEST
                    };
                    let b = frame_id(p, uuid_of(7, i), p, "%x%");
                    assert_eq!(h.handle(&*m, p, kind, &b, i), Some(Outcome::Answered));
                    if i % 50 == 0 {
                        h.set_config(Config {
                            requests_per_second: 0,
                            ..Config::default()
                        });
                    }
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let total = players.len() as u64 * per_thread;
    assert_eq!(h.stats(), stats(total, total, 0, 0));
    let sent = m.sent.lock().unwrap();
    assert_eq!(sent.len() as u64, total);
    for (to, _, d) in sent.iter() {
        let f = codec::parse_frame(d).unwrap();
        assert_eq!((f.header, f.format_for), (*to, *to));
    }
}

#[test]
fn rate_limiter_table_full_fails_closed_then_recovers() {
    let m = TestHost::online(&[]);
    let h = with(|c| c.requests_per_second = 1);
    let mut denied = 0;
    for i in 0..(crate::ratelimit::MAX_KEYS as u64 + 100) {
        let p = uuid_of(200, i);
        match h.prepare(&m, p, FORMAT_REQUEST, &frame(p, p, "x"), 0) {
            Prepared::Job(_) => {}
            Prepared::Skip(Skip::RateLimited) => denied += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(denied, 100);
    // Later, idle buckets are purged and new players get in again.
    let p = uuid_of(300, 1);
    assert!(matches!(
        h.prepare(&m, p, FORMAT_REQUEST, &frame(p, p, "x"), 60_000),
        Prepared::Job(_)
    ));
}

// ---- logging ----

#[test]
fn logs_never_contain_request_text_or_replies() {
    let m = TestHost::online(&[ALICE, BOB]);
    m.answer(Ok("REPLY-SECRET".into()));
    let h = with(|c| {
        c.max_request_chars = 20;
        c.allow_format_for_other_players = false;
        c.log_level = LogLevel::Debug;
        c.requests_per_second = 0;
    });
    h.set_debug(true);
    let secret = "REQUEST-SECRET";
    let go = |data: &[u8]| h.handle(&m, ALICE, FORMAT_REQUEST, data, 0);
    go(&frame(ALICE, ALICE, secret));
    go(&frame(ALICE, BOB, secret));
    go(&frame(BOB, BOB, secret));
    go(&frame(ALICE, ALICE, &secret.repeat(3)));
    go(secret.as_bytes());
    let text = m.log_text();
    assert!(!text.is_empty());
    assert!(!text.contains("SECRET"), "{text}");
}

#[test]
fn log_levels_filter_and_debug_switch_overrides_only_debug() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.log_level = LogLevel::Error);
    h.handle(&m, ALICE, FORMAT_REQUEST, b"junk", 0);
    assert!(m.logs.lock().unwrap().is_empty());
    h.set_debug(true);
    h.handle(&m, ALICE, FORMAT_REQUEST, &frame(ALICE, ALICE, "x"), 0);
    let logs = m.logs.lock().unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].0, LogLevel::Debug);
}

#[test]
fn bad_frame_warnings_are_limited_and_recover() {
    let m = TestHost::online(&[ALICE]);
    let h = with(|c| c.requests_per_second = 0);
    for t in [1, 2, 9_999] {
        h.prepare(&m, ALICE, FORMAT_REQUEST, b"junk", t);
    }
    assert_eq!(m.warns(), 1);
    h.prepare(&m, ALICE, FORMAT_REQUEST, b"junk", 10_001);
    assert_eq!(m.warns(), 2);
    // A clock at 0 must not suppress the first warning.
    let m2 = TestHost::online(&[ALICE]);
    let h2 = with(|c| c.requests_per_second = 0);
    h2.prepare(&m2, ALICE, FORMAT_REQUEST, b"junk", 0);
    assert_eq!(m2.warns(), 1);
}

#[test]
fn status_lines_cover_all_switches() {
    let h = with(|c| {
        c.enabled = false;
        c.component_channel = false;
        c.requests_per_second = 0;
        c.allow_format_for_other_players = false;
    });
    h.set_debug(true);
    let l = h.status_lines("9.9.9", false);
    assert!(l[0].contains("9.9.9") && l[0].contains("disabled"));
    assert!(l[0].contains("component channel off") && l[0].contains("debug on"));
    assert!(l[2].contains("limit no requests/s"));
    assert!(l[2].contains("denied") && l[2].contains("not registered"));
}
