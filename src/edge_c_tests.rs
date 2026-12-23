//! Edge-case tests of area C: `config.toml`, the lifecycle state, the placeholder and an audit
//! that keeps the README, the docs, `plugin.toml` and the workflows in step with the code.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::codec::{
    self, COMPONENT_REQUEST, COMPONENT_RESPONSE, FORMAT_REQUEST, FORMAT_RESPONSE, Frame, uuid_of,
};
use crate::config::{self, Config, LogLevel, MAX_CONFIG_BYTES, MAX_REQUEST_CHARS_LIMIT, MAX_RPS};
use crate::handler::mock::Mock;
use crate::handler::{Handler, Outcome, Prepared, Skip};
use crate::plugin;

const ALICE: u128 = uuid_of(1, 1);
const BOB: u128 = uuid_of(2, 2);
const REQ: u128 = uuid_of(9, 9);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_text(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ppb-edge-c-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn flat(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn req(header: u128, format_for: u128, msg: &str) -> Vec<u8> {
    codec::build_frame(&Frame {
        header,
        request: REQ,
        format_for,
        message: msg.into(),
    })
    .unwrap()
}

fn cfg(text: &str) -> Config {
    config::parse(text).unwrap().config
}

// ---------------------------------------------------------------------------------------------
// config.toml parsing
// ---------------------------------------------------------------------------------------------

#[test]
fn defaults_are_what_the_docs_say() {
    let d = Config::default();
    assert!(d.enabled && d.component_channel && d.announce_channels);
    assert!(d.allow_format_for_other_players);
    assert_eq!((d.max_request_chars, d.requests_per_second), (4096, 100));
    assert_eq!(d.log_level, LogLevel::Info);
}

#[test]
fn bom_crlf_comments_and_unicode_comments_parse() {
    let text = "\u{feff}# Umlauts \u{e4}\u{f6}\u{fc} and \u{4e2d}\u{6587}\r\nenabled = false # trailing\r\n\r\nmax_request_chars = 7\r\n";
    match config::parse(text) {
        Ok(p) => {
            assert!(!p.config.enabled);
            assert_eq!(p.config.max_request_chars, 7);
        }
        Err(e) => panic!("BOM/CRLF file refused: {e}"),
    }
}

#[test]
fn only_whitespace_and_comments_is_the_default() {
    assert_eq!(cfg("   \n\t\n# nothing\n"), Config::default());
    assert_eq!(cfg("\r\n\r\n"), Config::default());
}

#[test]
fn duplicate_keys_are_an_error() {
    assert!(config::parse("enabled = true\nenabled = false").is_err());
}

#[test]
fn wrong_types_are_errors_not_panics() {
    for text in [
        "enabled = 1",
        "enabled = \"true\"",
        "enabled = [true]",
        "component_channel = 0",
        "announce_channels = {}",
        "allow_format_for_other_players = \"no\"",
        "max_request_chars = 5.5",
        "max_request_chars = 1e3",
        "max_request_chars = nan",
        "max_request_chars = inf",
        "max_request_chars = true",
        "max_request_chars = [1]",
        "requests_per_second = \"10\"",
        "requests_per_second = -nan",
        "log_level = 3",
        "log_level = true",
        "log_level = []",
        "debug = \"yes\"",
        "debug = 1",
        "max_request_chars = 99999999999999999999",
        "requests_per_second = -99999999999999999999",
    ] {
        assert!(config::parse(text).is_err(), "{text}");
        let p = config::parse_or_default(text);
        assert_eq!(p.config, Config::default(), "{text}");
        assert_eq!(p.notes.len(), 1, "{text}");
        assert!(p.notes[0].contains("built-in defaults"), "{text}");
    }
}

#[test]
fn integer_extremes_clamp() {
    let p = config::parse(&format!(
        "max_request_chars = {}\nrequests_per_second = {}",
        i64::MAX,
        i64::MIN
    ))
    .unwrap();
    assert_eq!(p.config.max_request_chars, MAX_REQUEST_CHARS_LIMIT);
    assert_eq!(p.config.requests_per_second, 0);
    assert_eq!(p.notes.len(), 2);
    let p = config::parse(&format!(
        "max_request_chars = {}\nrequests_per_second = {}",
        i64::MIN,
        i64::MAX
    ))
    .unwrap();
    assert_eq!(p.config.max_request_chars, 1);
    assert_eq!(p.config.requests_per_second, MAX_RPS);
}

#[test]
fn range_borders_are_exact_and_silent() {
    for (v, expect_note) in [(0, true), (1, false), (21845, false), (21846, true)] {
        let p = config::parse(&format!("max_request_chars = {v}")).unwrap();
        assert_eq!(p.notes.len(), usize::from(expect_note), "{v}");
    }
    for (v, expect_note) in [(-1, true), (0, false), (10000, false), (10001, true)] {
        let p = config::parse(&format!("requests_per_second = {v}")).unwrap();
        assert_eq!(p.notes.len(), usize::from(expect_note), "{v}");
    }
}

#[test]
fn number_formats_of_toml_integers_work() {
    assert_eq!(cfg("max_request_chars = 1_000").max_request_chars, 1000);
    assert_eq!(cfg("max_request_chars = 0x10").max_request_chars, 16);
    assert_eq!(cfg("requests_per_second = +5").requests_per_second, 5);
}

#[test]
fn log_level_is_case_and_space_insensitive_and_bad_ones_note() {
    assert_eq!(cfg("log_level = \"  DeBuG \"").log_level, LogLevel::Debug);
    assert_eq!(cfg("log_level = \"warning\"").log_level, LogLevel::Warn);
    let p = config::parse("log_level = \"\"").unwrap();
    assert_eq!(p.config.log_level, LogLevel::Info);
    assert_eq!(p.notes.len(), 1);
    let long = "\u{4e2d}".repeat(500);
    let p = config::parse(&format!("log_level = \"{long}\"")).unwrap();
    assert_eq!(p.config.log_level, LogLevel::Info);
    assert!(p.notes[0].chars().count() < 200, "the note is bounded");
    let p = config::parse("log_level = \"\\u0000\\n\\\"\"").unwrap();
    assert_eq!(p.notes.len(), 1);
}

#[test]
fn debug_flag_wins_over_log_level_only_when_true() {
    assert_eq!(
        cfg("log_level = \"error\"\ndebug = true").log_level,
        LogLevel::Debug
    );
    assert_eq!(
        cfg("log_level = \"error\"\ndebug = false").log_level,
        LogLevel::Error
    );
}

#[test]
fn unknown_keys_tables_and_dotted_keys_are_ignored() {
    let p = config::parse(
        "future = 1\n\"quoted key\" = [1, 2]\n[section]\nenabled = false\n[[list]]\nx = 1\n",
    )
    .unwrap();
    assert_eq!(p.config, Config::default(), "keys in a table are not read");
    assert!(p.notes.is_empty());
    let p = config::parse("a.b.c = 1\nenabled = false").unwrap();
    assert!(!p.config.enabled);
}

#[test]
fn key_case_matters() {
    assert_eq!(cfg("ENABLED = false"), Config::default());
}

#[test]
fn large_and_deep_files_do_not_panic() {
    let big = "# x\n".repeat(1_000_000);
    assert_eq!(cfg(&big), Config::default());
    let deep = format!("x = {}{}", "[".repeat(300), "]".repeat(300));
    let _ = config::parse(&deep);
    let wide = format!("x = [{}]", "1,".repeat(100_000));
    assert_eq!(cfg(&wide), Config::default());
}

#[test]
fn every_parse_result_is_always_inside_the_limits() {
    for v in [
        i64::MIN,
        -1,
        0,
        1,
        2,
        4096,
        21845,
        21846,
        10000,
        10001,
        i64::MAX,
    ] {
        let c = cfg(&format!(
            "max_request_chars = {v}\nrequests_per_second = {v}"
        ));
        assert!((1..=MAX_REQUEST_CHARS_LIMIT).contains(&c.max_request_chars));
        assert!(c.requests_per_second <= MAX_RPS);
    }
}

/// The documented keys.
const KEYS: [&str; 7] = [
    "enabled",
    "component_channel",
    "announce_channels",
    "max_request_chars",
    "requests_per_second",
    "allow_format_for_other_players",
    "log_level",
];

#[test]
fn the_default_file_has_every_key_once_and_only_known_keys() {
    let value: toml::Table = toml::from_str(config::DEFAULT_CONFIG).unwrap();
    let keys: BTreeSet<&str> = value.keys().map(String::as_str).collect();
    assert_eq!(keys, KEYS.iter().copied().collect::<BTreeSet<_>>());
}

// ---------------------------------------------------------------------------------------------
// Reading the file (plugin::read_config_text)
// ---------------------------------------------------------------------------------------------

#[test]
fn a_missing_file_reads_as_the_default_text() {
    let dir = scratch("missing");
    assert_eq!(
        plugin::read_config_text(&dir).unwrap(),
        config::DEFAULT_CONFIG
    );
    let gone = dir.join("does-not-exist");
    assert_eq!(
        plugin::read_config_text(&gone).unwrap(),
        config::DEFAULT_CONFIG
    );
}

#[test]
fn an_empty_file_is_the_default_config() {
    let dir = scratch("empty");
    std::fs::write(dir.join("config.toml"), "").unwrap();
    let text = plugin::read_config_text(&dir).unwrap();
    assert_eq!(cfg(&text), Config::default());
}

#[test]
fn a_directory_in_place_of_the_file_is_an_error() {
    let dir = scratch("dirfile");
    std::fs::create_dir(dir.join("config.toml")).unwrap();
    let e = plugin::read_config_text(&dir).unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");
}

#[test]
fn the_size_limit_is_exact() {
    let dir = scratch("size");
    let path = dir.join("config.toml");
    let limit = usize::try_from(MAX_CONFIG_BYTES).unwrap();
    let mut ok = b"enabled = false\n".to_vec();
    ok.resize(limit, b'#');
    std::fs::write(&path, &ok).unwrap();
    let text = plugin::read_config_text(&dir).unwrap();
    assert_eq!(text.len(), limit);
    assert!(!cfg(&text).enabled);
    ok.push(b'#');
    std::fs::write(&path, &ok).unwrap();
    let e = plugin::read_config_text(&dir).unwrap_err();
    assert!(e.contains("larger than 64 KiB"), "{e}");
    std::fs::write(&path, vec![b'#'; 4 * 1024 * 1024]).unwrap();
    assert!(plugin::read_config_text(&dir).is_err());
}

#[test]
fn invalid_utf8_is_an_error() {
    let dir = scratch("utf8");
    std::fs::write(dir.join("config.toml"), [0xff, 0xfe, b'a', 0x80]).unwrap();
    let e = plugin::read_config_text(&dir).unwrap_err();
    assert!(e.contains("UTF-8"), "{e}");
}

#[test]
fn a_file_with_bom_and_crlf_is_read() {
    let dir = scratch("bom");
    std::fs::write(
        dir.join("config.toml"),
        "\u{feff}enabled = false\r\nlog_level = \"debug\"\r\n",
    )
    .unwrap();
    let c = cfg(&plugin::read_config_text(&dir).unwrap());
    assert!(!c.enabled);
    assert_eq!(c.log_level, LogLevel::Debug);
}

#[test]
fn a_folder_that_is_a_file_does_not_panic() {
    let dir = scratch("notadir");
    std::fs::write(dir.join("f"), "x").unwrap();
    let r = plugin::read_config_text(&dir.join("f"));
    assert!(r.is_ok() || r.is_err());
}

#[test]
fn the_load_fallback_for_a_broken_file_is_the_default_with_one_note() {
    // plugin::load turns a read error into `= <error>`; that must stay a parse error.
    let p = config::parse_or_default("= config.toml is larger than 64 KiB");
    assert_eq!(p.config, Config::default());
    assert_eq!(p.notes.len(), 1);
    assert!(p.notes[0].contains("built-in defaults"));
}

// ---------------------------------------------------------------------------------------------
// Reload and lifecycle state
// ---------------------------------------------------------------------------------------------

fn handler() -> Handler {
    Handler::new(Config::default())
}

#[test]
fn a_broken_reload_keeps_the_old_config_and_a_good_one_replaces_it() {
    let h = handler();
    h.reload_from(Ok("max_request_chars = 5".into()));
    assert_eq!(h.config().max_request_chars, 5);
    for bad in [
        Ok("= = =".to_owned()),
        Ok("enabled = 5".to_owned()),
        Ok("enabled = true\nenabled = false".to_owned()),
        Err("config.toml is not a regular file".to_owned()),
        Err("config.toml is larger than 64 KiB".to_owned()),
    ] {
        let lines = h.reload_from(bad);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("keeping the current config"), "{lines:?}");
        assert_eq!(h.config().max_request_chars, 5);
    }
    let lines = h.reload_from(Ok(String::new()));
    assert_eq!(lines, vec!["config.toml reloaded".to_owned()]);
    assert_eq!(h.config(), Config::default(), "empty resets to defaults");
}

#[test]
fn reload_reports_clamps() {
    let h = handler();
    let lines = h.reload_from(Ok("requests_per_second = 99999\nlog_level = \"x\"".into()));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(h.config().requests_per_second, MAX_RPS);
}

#[test]
fn disabled_ignores_everything_and_enabling_again_answers() {
    let m = Mock::with_online(&[ALICE]);
    let h = handler();
    h.reload_from(Ok("enabled = false".into()));
    assert!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 1)
            .is_none()
    );
    assert!(m.sent.lock().unwrap().is_empty());
    assert_eq!(h.stats().dropped, 1);
    assert_eq!(h.stats().requests, 1);
    h.reload_from(Ok("enabled = true".into()));
    assert_eq!(
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 2),
        Some(Outcome::Answered)
    );
}

#[test]
fn the_component_channel_switch_only_affects_that_channel() {
    let m = Mock::with_online(&[ALICE]);
    let h = Handler::new(Config {
        component_channel: false,
        ..Config::default()
    });
    let data = req(ALICE, ALICE, "x");
    assert_eq!(
        h.prepare(&m, ALICE, COMPONENT_REQUEST, &data, 1),
        Prepared::Skip(Skip::ComponentOff)
    );
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &data, 2),
        Prepared::Job(_)
    ));
}

#[test]
fn foreign_channels_are_not_counted() {
    let m = Mock::with_online(&[ALICE]);
    let h = handler();
    for ch in [
        "",
        "minecraft:brand",
        FORMAT_RESPONSE,
        COMPONENT_RESPONSE,
        "PAPIPROXYBRIDGE:FORMAT-REQUEST",
        "papiproxybridge:format-request ",
        "\u{4e2d}:\u{6587}",
    ] {
        assert_eq!(
            h.prepare(&m, ALICE, ch, b"junk", 1),
            Prepared::Skip(Skip::NotOurs),
            "{ch:?}"
        );
    }
    assert_eq!(h.stats(), crate::handler::Stats::default());
}

#[test]
fn leave_resets_the_rate_limit_of_that_player_only() {
    let m = Mock::with_online(&[ALICE, BOB]);
    let h = Handler::new(Config {
        requests_per_second: 1,
        ..Config::default()
    });
    let a = req(ALICE, ALICE, "x");
    let b = req(BOB, BOB, "x");
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &a, 1000),
        Prepared::Job(_)
    ));
    assert!(matches!(
        h.prepare(&m, BOB, FORMAT_REQUEST, &b, 1000),
        Prepared::Job(_)
    ));
    assert_eq!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &a, 1000),
        Prepared::Skip(Skip::RateLimited)
    );
    h.forget_player(ALICE);
    h.forget_player(uuid_of(77, 77)); // never seen: fine
    assert!(matches!(
        h.prepare(&m, ALICE, FORMAT_REQUEST, &a, 1000),
        Prepared::Job(_)
    ));
    assert_eq!(
        h.prepare(&m, BOB, FORMAT_REQUEST, &b, 1000),
        Prepared::Skip(Skip::RateLimited),
        "Bob was not forgotten"
    );
}

#[test]
fn zero_rps_is_unlimited_and_reload_can_switch_it() {
    let m = Mock::with_online(&[ALICE]);
    let h = Handler::new(Config {
        requests_per_second: 0,
        ..Config::default()
    });
    let a = req(ALICE, ALICE, "x");
    for _ in 0..5000 {
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &a, 1),
            Prepared::Job(_)
        ));
    }
    h.reload_from(Ok("requests_per_second = 1".into()));
    let mut jobs = 0;
    for _ in 0..10 {
        if matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &a, 1),
            Prepared::Job(_)
        ) {
            jobs += 1;
        }
    }
    assert_eq!(jobs, 1);
}

#[test]
fn debug_switch_controls_the_per_request_line() {
    let m = Mock::with_online(&[ALICE]);
    let h = Handler::new(Config {
        log_level: LogLevel::Error,
        ..Config::default()
    });
    let a = req(ALICE, ALICE, "x");
    h.handle(&m, ALICE, FORMAT_REQUEST, &a, 1);
    assert!(
        m.logs.lock().unwrap().is_empty(),
        "{:?}",
        m.logs.lock().unwrap()
    );
    h.set_debug(true);
    assert!(h.debug());
    h.handle(&m, ALICE, FORMAT_REQUEST, &a, 2);
    let n = m.logs.lock().unwrap().len();
    assert!(n >= 1, "debug on logs");
    h.set_debug(false);
    h.handle(&m, ALICE, FORMAT_REQUEST, &a, 3);
    assert_eq!(m.logs.lock().unwrap().len(), n, "debug off is silent again");
}

#[test]
fn status_lines_cover_every_state() {
    let h = handler();
    let l = h.status_lines("9.9.9", false);
    assert_eq!(l.len(), 3);
    assert!(l[0].contains("9.9.9") && l[0].contains("enabled") && l[0].contains("debug off"));
    assert!(l[1].contains("requests 0, answered 0, errors 0, dropped 0"));
    assert!(l[2].contains("not registered"));
    h.reload_from(Ok(
        "enabled=false\nrequests_per_second=0\nallow_format_for_other_players=false\ncomponent_channel=false".into(),
    ));
    h.set_debug(true);
    let l = h.status_lines("1", true);
    assert!(l[0].contains("disabled") && l[0].contains("component channel off"));
    assert!(l[0].contains("debug on"));
    assert!(l[2].contains("limit no requests/s") && l[2].contains("denied"));
    assert!(l[2].ends_with("placeholder registered"));
    let l = h.status_lines("\u{4e2d}\n%s{}", true);
    assert!(l[0].contains('\u{4e2d}'));
}

#[test]
fn status_counters_follow_the_cases() {
    let m = Mock::with_online(&[ALICE]);
    let h = handler();
    h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 1);
    h.handle(&m, ALICE, FORMAT_REQUEST, b"garbage", 2);
    h.handle(&m, ALICE, FORMAT_REQUEST, &req(BOB, BOB, "x"), 3);
    h.handle(&m, ALICE, "minecraft:brand", b"x", 4);
    h.note_error();
    let s = h.stats();
    assert_eq!((s.requests, s.answered, s.errors, s.dropped), (3, 1, 2, 1));
    let l = h.status_lines("v", true);
    assert!(l[1].contains("requests 3, answered 1, errors 2, dropped 1"));
}

#[test]
fn reload_while_requests_run_is_consistent() {
    let m = Arc::new(Mock::with_online(&[ALICE]));
    let h = Arc::new(Handler::new(Config {
        requests_per_second: 0,
        ..Config::default()
    }));
    let done = Arc::new(AtomicU64::new(0));
    let mut threads = Vec::new();
    for t in 0..4u64 {
        let (m, h, done) = (Arc::clone(&m), Arc::clone(&h), Arc::clone(&done));
        threads.push(std::thread::spawn(move || {
            let data = req(ALICE, ALICE, "x");
            for i in 0..500u64 {
                h.handle(&*m, ALICE, FORMAT_REQUEST, &data, t * 1000 + i + 1);
                if i % 50 == 0 {
                    h.forget_player(ALICE);
                }
                done.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    let reloader = {
        let h = Arc::clone(&h);
        std::thread::spawn(move || {
            for i in 0..200 {
                let text = match i % 3 {
                    0 => "= = =",
                    1 => "enabled = false",
                    _ => "enabled = true\nrequests_per_second = 0",
                };
                h.reload_from(Ok(text.into()));
                h.set_debug(i % 2 == 0);
                let _ = h.status_lines("v", true);
            }
        })
    };
    for t in threads {
        t.join().unwrap();
    }
    reloader.join().unwrap();
    let s = h.stats();
    assert_eq!(s.requests, 2000);
    assert_eq!(done.load(Ordering::Relaxed), 2000);
    assert_eq!(s.answered + s.dropped + s.errors, 2000, "{s:?}");
    assert_eq!(m.sent.lock().unwrap().len() as u64, s.answered);
}

// ---------------------------------------------------------------------------------------------
// Placeholder
// ---------------------------------------------------------------------------------------------

#[test]
fn the_placeholder_knows_only_the_handshake() {
    use crate::handler::placeholder;
    assert_eq!(placeholder("handshake").as_deref(), Some("confirmed"));
    assert_eq!(placeholder("HandShake").as_deref(), Some("confirmed"));
    for p in [
        "",
        " handshake",
        "handshake ",
        "handshake_",
        "handshak",
        "version",
        "\u{4e2d}",
        "handshake\0",
        "hand\u{200b}shake",
    ] {
        assert_eq!(placeholder(p), None, "{p:?}");
    }
    assert_eq!(placeholder(&"x".repeat(1 << 20)), None);
    assert_eq!(plugin::NAMESPACE, codec::NAMESPACE);
    assert_eq!(
        codec::HANDSHAKE_PLACEHOLDER,
        format!("%{}_handshake%", plugin::NAMESPACE)
    );
    assert_eq!(codec::HANDSHAKE_RESPONSE, "confirmed");
}

// ---------------------------------------------------------------------------------------------
// Constants of the wiring
// ---------------------------------------------------------------------------------------------

#[test]
fn wiring_constants_are_consistent() {
    assert_eq!(plugin::ROOTS, &["papiproxybridge", "ppb"]);
    assert_eq!(plugin::PERM_ADMIN, "soulshale-papiproxybridge.admin");
    assert_eq!(plugin::VERSION, env!("CARGO_PKG_VERSION"));
    assert_eq!(FORMAT_REQUEST, "papiproxybridge:format-request");
    assert_eq!(COMPONENT_REQUEST, "papiproxybridge:component-request");
    assert_eq!(FORMAT_RESPONSE, "papiproxybridge:format-response");
    assert_eq!(COMPONENT_RESPONSE, "papiproxybridge:component-response");
}

#[test]
fn the_plugin_source_registers_the_documented_subcommands() {
    let src = read_text("src/plugin.rs");
    for sub in ["status", "reload", "debug", "on", "off"] {
        assert!(src.contains(&format!("Cmd::literal(\"{sub}\")")), "{sub}");
    }
    assert!(src.contains("PermissionDefault::Op"));
    assert!(src.contains(".requires(PERM_ADMIN)"));
    assert!(src.contains("load.on::<event::PlayerLeave>()"));
    assert!(src.contains("announce_channels"));
    assert!(src.contains("unregister_placeholders(NAMESPACE)"));
}

// ---------------------------------------------------------------------------------------------
// Documentation audit
// ---------------------------------------------------------------------------------------------

const DOCS: [&str; 7] = [
    "README.md",
    "CHANGELOG.md",
    "docs/ARCHITECTURE.md",
    "docs/CONFIG.md",
    "docs/FAQ.md",
    "docs/PROTOCOL.md",
    "docs/TROUBLESHOOTING.md",
];

fn all_text_files() -> Vec<String> {
    let mut v: Vec<String> = DOCS.iter().map(|s| (*s).to_owned()).collect();
    v.extend(
        [
            "plugin.toml",
            "Cargo.toml",
            ".github/workflows/ci.yml",
            ".github/workflows/release.yml",
        ]
        .map(str::to_owned),
    );
    v
}

#[test]
fn docs_have_no_emoji_tabs_trailing_spaces_or_local_paths() {
    for rel in all_text_files() {
        let text = read_text(&rel);
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"), "{rel} end");
        assert!(!text.starts_with('\u{feff}'), "{rel} BOM");
        for (i, line) in text.lines().enumerate() {
            let at = format!("{rel}:{}", i + 1);
            assert!(!line.contains('\t'), "{at}: tab");
            assert!(line.trim_end() == line, "{at}: trailing space");
            for c in line.chars() {
                let cp = c as u32;
                assert!(
                    !((0x1F000..=0x1FAFF).contains(&cp)
                        || (0x2600..=0x27BF).contains(&cp)
                        || (0x2B00..=0x2BFF).contains(&cp)
                        || cp == 0xFE0F
                        || cp == 0x200D),
                    "{at}: emoji {c:?}"
                );
                assert!(c != '\u{2014}' && c != '\u{2013}', "{at}: dash {c:?}");
            }
            let low = line.to_lowercase();
            for bad in [
                "c:\\",
                "l:\\",
                "c:/users",
                "/users/",
                "/home/",
                "appdata",
                "scratchpad",
                "@gmail",
                "@outlook",
                "password",
                "api_key",
                "ghp_",
            ] {
                assert!(!low.contains(bad), "{at}: {bad}");
            }
        }
    }
}

#[test]
fn every_config_key_is_documented_with_its_default() {
    let doc = read_text("docs/CONFIG.md");
    let defaults = [
        ("enabled", "`true`"),
        ("component_channel", "`true`"),
        ("announce_channels", "`true`"),
        ("max_request_chars", "`4096`"),
        ("requests_per_second", "`100`"),
        ("allow_format_for_other_players", "`true`"),
        ("log_level", "`\"info\"`"),
    ];
    assert_eq!(defaults.len(), KEYS.len());
    let rows: Vec<&str> = doc.lines().filter(|l| l.starts_with("| `")).collect();
    assert_eq!(rows.len(), KEYS.len(), "one table row per key");
    for (key, default) in defaults {
        let row = rows
            .iter()
            .find(|r| r.starts_with(&format!("| `{key}` |")))
            .unwrap_or_else(|| panic!("{key} missing in CONFIG.md"));
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        assert_eq!(cells[2], default, "{key}");
    }
    assert!(doc.contains(&format!("1 to {MAX_REQUEST_CHARS_LIMIT}")));
    assert!(doc.contains(&format!("max {MAX_RPS}")));
    assert!(doc.contains("64 KiB"));
    assert_eq!(MAX_CONFIG_BYTES, 64 * 1024);
    for level in ["error", "warn", "info", "debug"] {
        assert!(doc.contains(&format!("`{level}`")), "{level}");
    }
    for key in KEYS {
        assert!(
            config::DEFAULT_CONFIG.contains(&format!("\n{key} = ")),
            "{key}"
        );
    }
}

#[test]
fn documented_clamping_and_fallback_rules_are_stated() {
    let doc = flat(&read_text("docs/CONFIG.md"));
    for needle in [
        "clamped",
        "wrong type",
        "duplicate",
        "unknown keys are ignored",
        "keeps the current config",
        "built-in defaults",
        "utf-8",
    ] {
        assert!(doc.contains(needle), "CONFIG.md should mention {needle:?}");
    }
}

#[test]
fn toml_blocks_in_the_docs_parse_with_the_real_loader() {
    let mut seen = 0;
    for rel in DOCS {
        let text = read_text(rel);
        let mut in_block = false;
        let mut block = String::new();
        for line in text.lines() {
            if let Some(info) = line.strip_prefix("```") {
                if in_block {
                    in_block = false;
                    let p = config::parse(&block)
                        .unwrap_or_else(|e| panic!("{rel}: toml block does not parse: {e}"));
                    assert!(p.notes.is_empty(), "{rel}: {:?}", p.notes);
                    seen += 1;
                    block.clear();
                } else if info.trim() == "toml" {
                    in_block = true;
                }
                continue;
            }
            if in_block {
                block.push_str(line);
                block.push('\n');
            }
        }
        assert!(!in_block, "{rel}: unterminated block");
    }
    assert!(seen >= 1, "at least one toml example exists");
}

#[test]
fn every_fence_has_a_language_and_is_closed() {
    for rel in DOCS {
        let text = read_text(rel);
        let mut open = false;
        for (i, line) in text.lines().enumerate() {
            if let Some(info) = line.strip_prefix("```") {
                if !open {
                    assert!(
                        !info.trim().is_empty(),
                        "{rel}:{} fence without language",
                        i + 1
                    );
                }
                open = !open;
            }
        }
        assert!(!open, "{rel}: unclosed fence");
    }
}

#[test]
fn commands_permission_and_placeholder_are_documented() {
    let readme = read_text("README.md");
    for needle in [
        "/papiproxybridge",
        "/ppb",
        "/ppb status",
        "/ppb reload",
        "/ppb debug [on\\|off]",
        plugin::PERM_ADMIN,
        codec::HANDSHAKE_PLACEHOLDER,
        "confirmed",
    ] {
        assert!(readme.contains(needle), "README.md: {needle}");
    }
    let log = read_text("CHANGELOG.md");
    assert!(log.contains(plugin::PERM_ADMIN));
    for key in KEYS {
        assert!(log.contains(&format!("`{key}`")), "CHANGELOG {key}");
    }
    let proto = read_text("docs/PROTOCOL.md");
    for ch in [
        FORMAT_REQUEST,
        FORMAT_RESPONSE,
        COMPONENT_REQUEST,
        COMPONENT_RESPONSE,
    ] {
        assert!(proto.contains(ch), "PROTOCOL.md: {ch}");
    }
    assert!(proto.contains(&codec::MAX_BODY.to_string()));
}

#[test]
fn plugin_toml_agrees_with_cargo_and_the_workflows() {
    let pt: toml::Table = toml::from_str(&read_text("plugin.toml")).unwrap();
    let cargo: toml::Table = toml::from_str(&read_text("Cargo.toml")).unwrap();
    let pkg = cargo["package"].as_table().unwrap();
    assert_eq!(pt["id"].as_str(), pkg["name"].as_str());
    assert_eq!(pt["version"].as_str(), pkg["version"].as_str());
    assert_eq!(pt["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(pt["description"].as_str(), pkg["description"].as_str());
    assert_eq!(pt["website"].as_str(), pkg["repository"].as_str());
    let lib = pt["library"].as_str().unwrap();
    assert_eq!(lib, pkg["name"].as_str().unwrap().replace('-', "_"));
    let id = pt["id"].as_str().unwrap();
    assert!(
        id.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    );
    assert_eq!(pt["api"].as_str(), Some("1.0"));
    assert_eq!(pt["threading"].as_str(), Some("concurrent"));
    let v = pt["version"].as_str().unwrap();
    let parts: Vec<&str> = v.split('.').collect();
    assert_eq!(parts.len(), 3, "{v}");
    assert!(parts.iter().all(|p| p.parse::<u32>().is_ok()), "{v}");

    let release = read_text(".github/workflows/release.yml");
    assert!(release.contains("soulshale-papiproxybridge-$version.soul"));
    assert!(release.contains(&format!("{lib}.dll")));
    assert!(release.contains(&format!("lib{lib}.so")));
    assert!(release.contains(&format!("lib{lib}.dylib")));
    assert!(release.contains("plugin.toml"));
    assert!(release.contains("soulshale-papiproxybridge $GITHUB_REF_NAME"));
    assert!(release.contains("sed -n 's/^version = \"\\(.*\\)\"/\\1/p' plugin.toml"));
    assert!(release.contains("v$version"));
    let ci = read_text(".github/workflows/ci.yml");
    assert!(ci.contains("cargo fmt --check"));
    assert!(ci.contains("cargo clippy --locked --all-targets -- -D warnings"));
    assert!(ci.contains("cargo test --locked"));
    assert!(
        cargo["dependencies"]["soulshale-plugin"]["tag"]
            .as_str()
            .unwrap()
            .contains("0.1.0-beta.35")
    );
    assert!(release.contains("0.1.0-beta.35"));
}

#[test]
fn changelog_top_entry_matches_the_version() {
    let log = read_text("CHANGELOG.md");
    let v = env!("CARGO_PKG_VERSION");
    let first = log
        .lines()
        .find(|l| l.starts_with("## ["))
        .expect("an entry");
    assert!(first.starts_with(&format!("## [{v}]")), "{first}");
}

/// The text of a heading as GitHub makes an anchor of it.
fn anchor(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn anchors_of(text: &str) -> BTreeSet<String> {
    let mut in_fence = false;
    let mut out = BTreeSet::new();
    for line in text.lines() {
        if line.starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence && line.starts_with('#') {
            out.insert(anchor(line.trim_start_matches('#')));
        }
    }
    out
}

#[test]
fn relative_links_and_anchors_resolve() {
    let mut checked = 0;
    for rel in DOCS {
        let text = read_text(rel);
        let base = Path::new(rel).parent().unwrap().to_path_buf();
        let mut rest = text.as_str();
        while let Some(i) = rest.find("](") {
            rest = &rest[i + 2..];
            let Some(end) = rest.find(')') else { break };
            let target = &rest[..end];
            rest = &rest[end..];
            if target.starts_with("http://") || target.starts_with("https://") {
                assert!(target.starts_with("https://"), "{rel}: {target}");
                continue;
            }
            let (file, frag) = match target.split_once('#') {
                Some((f, a)) => (f, Some(a)),
                None => (target, None),
            };
            let path = if file.is_empty() {
                PathBuf::from(rel)
            } else {
                base.join(file)
            };
            assert!(root().join(&path).exists(), "{rel}: broken link {target}");
            if let Some(frag) = frag {
                let anchors = anchors_of(&read_text(path.to_str().unwrap()));
                assert!(anchors.contains(frag), "{rel}: anchor {target}");
            }
            checked += 1;
        }
    }
    assert!(checked >= 3, "links exist ({checked})");
}

#[test]
fn doc_file_names_mentioned_in_text_exist() {
    for rel in DOCS {
        let text = read_text(rel);
        for word in text.split(|c: char| !(c.is_alphanumeric() || "/._-".contains(c))) {
            if word.starts_with("docs/") && word.ends_with(".md") {
                assert!(root().join(word).exists(), "{rel}: {word}");
            }
        }
    }
}

#[test]
fn the_docs_state_what_was_verified_and_what_was_not() {
    let readme = flat(&read_text("README.md"));
    for needle in [
        "velocity 4.4.1",
        "papiproxybridge 1.8.4",
        "0.1.0-beta.36",
        "paper",
        "placeholderapi 2.12.3",
        "headless",
        "no real minecraft client",
    ] {
        assert!(readme.contains(needle), "README.md should state {needle:?}");
    }
    for bad in ["tested with bungeecord", "tested on a real client"] {
        assert!(!readme.contains(bad), "{bad}");
    }
}

#[test]
fn faq_and_troubleshooting_cover_the_proxy_side() {
    let faq = flat(&read_text("docs/FAQ.md"));
    let tr = flat(&read_text("docs/TROUBLESHOOTING.md"));
    for needle in [
        "how do i test",
        "velocity",
        "player-info-forwarding-mode",
        "papiproxybridge:format-request",
        "placeholderapi",
        "paper",
        "mix",
        "probe",
        "format_for",
        "not listed",
    ] {
        assert!(faq.contains(needle), "FAQ.md should cover {needle:?}");
    }
    for needle in [
        "not listed",
        "timeout",
        "player-info-forwarding-mode",
        "connection",
        "format_for",
        "/ppb status",
        "/ppb debug on",
    ] {
        assert!(
            tr.contains(needle),
            "TROUBLESHOOTING.md should cover {needle:?}"
        );
    }
}

#[test]
fn every_doc_file_is_linked_from_the_readme() {
    let readme = read_text("README.md");
    for rel in DOCS.iter().filter(|r| r.starts_with("docs/")) {
        assert!(readme.contains(rel), "README.md does not mention {rel}");
    }
}
