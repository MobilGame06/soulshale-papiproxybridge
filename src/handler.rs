//! The request handler: what the Bukkit layer of PAPIProxyBridge does, SDK-free.
//!
//! Work is split in two so the server's event handler stays small:
//!
//! 1. [`Handler::prepare`] runs in the plugin message event. It only looks at bytes: channel,
//!    size, rate limit, frame, version, limits. It returns a [`Job`] or a [`Skip`] and counts.
//! 2. [`Handler::execute`] runs later on the owner of the player (scheduled by the glue). It
//!    checks that the requester is online, resolves the placeholders through the [`Host`] and
//!    sends the reply.
//!
//! Counters: `requests` counts every message on one of our request channels; each ends as
//! `answered`, `errors` (malformed frame, wrong version, host failure) or `dropped` (disabled,
//! rate limited, not allowed, unknown player, too long, reply too large).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};

use crate::codec::{
    self, CodecError, Frame, HANDSHAKE_PLACEHOLDER, HANDSHAKE_RESPONSE, Kind, MAX_FRAME,
};
use crate::config::{Config, LogLevel};
use crate::ratelimit::RateLimiter;

/// What the handler needs from the server.
pub trait Host: Send + Sync {
    /// Whether the player is online on this server.
    fn is_online(&self, player: u128) -> bool;
    /// Resolves the placeholders of `text` for the player (`None`: no player). Not called with
    /// any handler lock held, so it may call back into the handler.
    ///
    /// # Errors
    /// The host's reason.
    fn resolve(&self, player: Option<u128>, text: &str) -> Result<String, String>;
    /// Sends a plugin message to the connection of `player`.
    ///
    /// # Errors
    /// The host's reason.
    fn send(&self, player: u128, channel: &str, data: &[u8]) -> Result<(), String>;
    /// Writes a log line (the level was already filtered).
    fn log(&self, level: LogLevel, message: &str);
}

/// Why a request was not turned into a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Not a request channel of this plugin (not counted).
    NotOurs,
    /// The plugin is disabled in the config.
    Disabled,
    /// The component channel is switched off.
    ComponentOff,
    /// The connection sent too many requests.
    RateLimited,
    /// Unreadable frame (counted as an error).
    Malformed,
    /// Wrong protocol version (counted as an error).
    BadVersion,
    /// Neither the requester nor the formatted player is the connection's player.
    NotAllowed,
    /// The request text is longer than `max_request_chars`.
    TooLong,
    /// Resolving for another player than the requester is switched off.
    OtherPlayerDenied,
}

/// A request that passed the cheap checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// The player whose connection the message arrived on (and the reply goes to).
    pub connection: u128,
    /// The requester named in the frame.
    pub requester: u128,
    /// The request id to echo.
    pub request: u128,
    /// The player to resolve for.
    pub format_for: u128,
    /// The request text.
    pub message: String,
    /// Which channel it came on.
    pub kind: Kind,
}

/// The result of [`Handler::prepare`].
#[derive(Debug, PartialEq, Eq)]
pub enum Prepared {
    /// Run [`Handler::execute`] with it.
    Job(Job),
    /// Nothing more to do.
    Skip(Skip),
}

/// How [`Handler::execute`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A reply was sent.
    Answered,
    /// The requester is not online here, no reply (like the original).
    UnknownPlayer,
    /// The reply did not fit a frame and was dropped.
    ReplyTooLarge,
    /// The host failed to resolve or send.
    Failed,
}

/// A snapshot of the counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Messages on our request channels.
    pub requests: u64,
    /// Replies sent.
    pub answered: u64,
    /// Unreadable frames, wrong versions and host failures.
    pub errors: u64,
    /// Requests ignored on purpose.
    pub dropped: u64,
}

/// The handler. Shared by reference between the event handler, the scheduled jobs and the
/// commands.
#[derive(Debug)]
pub struct Handler {
    config: RwLock<Config>,
    limiter: Mutex<RateLimiter>,
    debug: AtomicBool,
    requests: AtomicU64,
    answered: AtomicU64,
    errors: AtomicU64,
    dropped: AtomicU64,
    /// Time of the last warning, to keep a flood of bad frames out of the log.
    last_warn_ms: AtomicU64,
}

/// Minimum time between two warnings about bad frames.
const WARN_EVERY_MS: u64 = 10_000;

impl Handler {
    /// A handler with the given config.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Handler {
            config: RwLock::new(config),
            limiter: Mutex::new(RateLimiter::new()),
            debug: AtomicBool::new(false),
            requests: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            last_warn_ms: AtomicU64::new(0),
        }
    }

    /// A copy of the config.
    #[must_use]
    pub fn config(&self) -> Config {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the config (`reload`).
    pub fn set_config(&self, config: Config) {
        *self.config.write().unwrap_or_else(PoisonError::into_inner) = config;
    }

    /// The counters.
    #[must_use]
    pub fn stats(&self) -> Stats {
        Stats {
            requests: self.requests.load(Ordering::Relaxed),
            answered: self.answered.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
        }
    }

    /// Sets the runtime debug switch (one log line per request regardless of `log_level`).
    pub fn set_debug(&self, on: bool) {
        self.debug.store(on, Ordering::Relaxed);
    }

    /// The runtime debug switch.
    #[must_use]
    pub fn debug(&self) -> bool {
        self.debug.load(Ordering::Relaxed)
    }

    /// Forgets the rate limit state of a player who left.
    pub fn forget_player(&self, player: u128) {
        self.limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forget(player);
    }

    fn log(&self, host: &dyn Host, level: LogLevel, message: &str) {
        let configured = self.config().log_level;
        let shown = level <= configured || (self.debug() && level == LogLevel::Debug);
        if shown {
            host.log(level, message);
        }
    }

    fn warn_limited(&self, host: &dyn Host, now_ms: u64, message: &str) {
        let last = self.last_warn_ms.load(Ordering::Relaxed);
        if last == 0 || now_ms.saturating_sub(last) >= WARN_EVERY_MS {
            self.last_warn_ms.store(now_ms.max(1), Ordering::Relaxed);
            self.log(host, LogLevel::Warn, message);
        } else {
            self.log(host, LogLevel::Debug, message);
        }
    }

    fn drop_it(&self, skip: Skip) -> Prepared {
        match skip {
            Skip::NotOurs => {}
            Skip::Malformed | Skip::BadVersion => {
                self.errors.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        Prepared::Skip(skip)
    }

    /// The cheap part: everything that needs no host. `connection` is the player whose
    /// connection the message arrived on, `now_ms` a monotonic clock.
    pub fn prepare(
        &self,
        host: &dyn Host,
        connection: u128,
        channel: &str,
        data: &[u8],
        now_ms: u64,
    ) -> Prepared {
        let Some(kind) = Kind::of_request_channel(channel) else {
            return self.drop_it(Skip::NotOurs);
        };
        self.requests.fetch_add(1, Ordering::Relaxed);
        let config = self.config();
        if !config.enabled {
            return self.drop_it(Skip::Disabled);
        }
        if kind == Kind::Component && !config.component_channel {
            return self.drop_it(Skip::ComponentOff);
        }
        // Before any parsing: a flood costs a lock and a map lookup.
        let allowed = self
            .limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(connection, config.requests_per_second, now_ms);
        if !allowed {
            self.warn_limited(
                host,
                now_ms,
                &format!(
                    "rate limit: {} sent more than {} requests per second",
                    codec::format_uuid(connection),
                    config.requests_per_second
                ),
            );
            return self.drop_it(Skip::RateLimited);
        }
        if data.len() > MAX_FRAME {
            self.warn_limited(
                host,
                now_ms,
                &format!("dropped a frame larger than {MAX_FRAME} bytes"),
            );
            return self.drop_it(Skip::Malformed);
        }
        let frame = match codec::parse_frame(data) {
            Ok(f) => f,
            Err(e) => {
                let skip = if matches!(e, CodecError::BadVersion(_)) {
                    Skip::BadVersion
                } else {
                    Skip::Malformed
                };
                let why = if skip == Skip::BadVersion {
                    format!("{e}")
                } else {
                    format!(
                        "Failed to fully read plugin message ({e}). Is PAPIProxyBridge \
                         up-to-date and installed on all servers?"
                    )
                };
                self.warn_limited(host, now_ms, &why);
                return self.drop_it(skip);
            }
        };
        // The proxy sends a request on the connection of the player to format for; the
        // requester is the one that asked. A connection may only act for one of the two.
        if frame.header != connection && frame.format_for != connection {
            self.log(
                host,
                LogLevel::Debug,
                "ignored a request that names neither the connection's player as requester nor \
                 as format target",
            );
            return self.drop_it(Skip::NotAllowed);
        }
        if frame.format_for != frame.header && !config.allow_format_for_other_players {
            self.log(
                host,
                LogLevel::Debug,
                "ignored a request for another player (allow_format_for_other_players = false)",
            );
            return self.drop_it(Skip::OtherPlayerDenied);
        }
        if frame.message.chars().count() > config.max_request_chars as usize {
            self.log(
                host,
                LogLevel::Debug,
                "ignored a request over max_request_chars",
            );
            return self.drop_it(Skip::TooLong);
        }
        let Frame {
            header,
            request,
            format_for,
            message,
        } = frame;
        Prepared::Job(Job {
            connection,
            requester: header,
            request,
            format_for,
            message,
            kind,
        })
    }

    /// The expensive part: resolve and reply. Call it off the event handler (on the owner of
    /// the connection's player).
    pub fn execute(&self, host: &dyn Host, job: Job) -> Outcome {
        if job.requester != job.connection && !host.is_online(job.requester) {
            // The original ignores requests of players it does not know.
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.log(
                host,
                LogLevel::Debug,
                "ignored a request of a player that is not online",
            );
            return Outcome::UnknownPlayer;
        }
        let text = job
            .message
            .replace(HANDSHAKE_PLACEHOLDER, HANDSHAKE_RESPONSE);
        let resolved = match host.resolve(Some(job.format_for), &text) {
            Ok(t) => t,
            Err(e) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                self.log(
                    host,
                    LogLevel::Warn,
                    &format!("could not resolve placeholders: {e}"),
                );
                return Outcome::Failed;
            }
        };
        let answer = match job.kind {
            Kind::Format => resolved,
            Kind::Component => codec::component_json(&resolved),
        };
        let reply = Frame {
            header: job.requester,
            request: job.request,
            format_for: job.format_for,
            message: answer,
        };
        let bytes = match codec::build_frame(&reply) {
            Ok(b) => b,
            Err(e) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                self.log(
                    host,
                    LogLevel::Warn,
                    &format!("dropped a reply that does not fit a frame ({e})"),
                );
                return Outcome::ReplyTooLarge;
            }
        };
        if let Err(e) = host.send(job.connection, job.kind.response_channel(), &bytes) {
            self.errors.fetch_add(1, Ordering::Relaxed);
            self.log(
                host,
                LogLevel::Warn,
                &format!("could not send the reply: {e}"),
            );
            return Outcome::Failed;
        }
        self.answered.fetch_add(1, Ordering::Relaxed);
        self.log(
            host,
            LogLevel::Debug,
            &format!(
                "answered request {} for {} ({} bytes)",
                codec::format_uuid(job.request),
                codec::format_uuid(job.format_for),
                bytes.len()
            ),
        );
        Outcome::Answered
    }

    /// `prepare` and `execute` in one call (used by tests and by hosts without a scheduler).
    pub fn handle(
        &self,
        host: &dyn Host,
        connection: u128,
        channel: &str,
        data: &[u8],
        now_ms: u64,
    ) -> Option<Outcome> {
        match self.prepare(host, connection, channel, data, now_ms) {
            Prepared::Job(job) => Some(self.execute(host, job)),
            Prepared::Skip(_) => None,
        }
    }
}

impl Handler {
    /// Counts an error that happened outside the handler (a task that could not be scheduled).
    pub fn note_error(&self) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }

    /// The lines `/papiproxybridge status` shows.
    #[must_use]
    pub fn status_lines(&self, version: &str, placeholders: bool) -> Vec<String> {
        let c = self.config();
        let s = self.stats();
        let on = |b: bool| if b { "on" } else { "off" };
        vec![
            format!(
                "papiproxybridge {version}: {} (component channel {}, debug {})",
                if c.enabled { "enabled" } else { "disabled" },
                on(c.component_channel),
                on(self.debug()),
            ),
            format!(
                "requests {}, answered {}, errors {}, dropped {}",
                s.requests, s.answered, s.errors, s.dropped
            ),
            format!(
                "limit {} requests/s per player, max {} characters, other players {}, \
                 placeholder {}",
                if c.requests_per_second == 0 {
                    "no".to_owned()
                } else {
                    c.requests_per_second.to_string()
                },
                c.max_request_chars,
                if c.allow_format_for_other_players {
                    "allowed"
                } else {
                    "denied"
                },
                if placeholders {
                    "registered"
                } else {
                    "not registered"
                },
            ),
        ]
    }

    /// Applies a freshly read `config.toml` (`Err`: the file could not be read). A broken file
    /// changes nothing. Returns the lines to show.
    pub fn reload_from(&self, text: Result<String, String>) -> Vec<String> {
        let parsed = text.and_then(|t| crate::config::parse(&t));
        match parsed {
            Ok(p) => {
                self.set_config(p.config);
                let mut lines = vec!["config.toml reloaded".to_owned()];
                lines.extend(p.notes);
                lines
            }
            Err(e) => vec![format!("{e}; keeping the current config")],
        }
    }
}

/// The value of `%papiproxybridge_<params>%`.
#[must_use]
pub fn placeholder(params: &str) -> Option<String> {
    params
        .eq_ignore_ascii_case("handshake")
        .then(|| HANDSHAKE_RESPONSE.to_owned())
}

/// A scriptable [`Host`] for tests.
#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use std::collections::HashSet;

    #[derive(Default)]
    pub struct Mock {
        pub online: Mutex<HashSet<u128>>,
        pub sent: Mutex<Vec<(u128, String, Vec<u8>)>>,
        pub resolved: Mutex<Vec<(Option<u128>, String)>>,
        pub logs: Mutex<Vec<(LogLevel, String)>>,
        pub fail_resolve: AtomicBool,
        pub fail_send: AtomicBool,
        /// Replaces every `%x%` with this.
        pub value: Mutex<String>,
        /// When set, the answer is this text whatever was asked.
        pub fixed: Mutex<Option<String>>,
    }

    impl Mock {
        pub fn with_online(ids: &[u128]) -> Mock {
            let m = Mock::default();
            m.online.lock().unwrap().extend(ids.iter().copied());
            *m.value.lock().unwrap() = "VALUE".into();
            m
        }
    }

    impl Host for Mock {
        fn is_online(&self, p: u128) -> bool {
            self.online.lock().unwrap().contains(&p)
        }
        fn resolve(&self, p: Option<u128>, text: &str) -> Result<String, String> {
            self.resolved.lock().unwrap().push((p, text.to_owned()));
            if self.fail_resolve.load(Ordering::Relaxed) {
                return Err("boom".into());
            }
            if let Some(f) = self.fixed.lock().unwrap().clone() {
                return Ok(f);
            }
            Ok(text.replace("%x%", &self.value.lock().unwrap()))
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
}

#[cfg(test)]
mod tests {
    use super::mock::Mock;
    use super::*;
    use crate::codec::{COMPONENT_REQUEST, FORMAT_REQUEST, FORMAT_RESPONSE, uuid_of};

    const ALICE: u128 = uuid_of(1, 1);
    const BOB: u128 = uuid_of(2, 2);
    const REQ: u128 = uuid_of(9, 9);

    fn req(header: u128, format_for: u128, msg: &str) -> Vec<u8> {
        codec::build_frame(&Frame {
            header,
            request: REQ,
            format_for,
            message: msg.into(),
        })
        .unwrap()
    }

    fn handler() -> Handler {
        Handler::new(Config::default())
    }

    fn reply_of(m: &Mock) -> (u128, String, Frame) {
        let sent = m.sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        let (p, c, d) = sent[0].clone();
        (p, c, codec::parse_frame(&d).unwrap())
    }

    #[test]
    fn answers_a_format_request() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        let r = h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "a %x% b"), 0);
        assert_eq!(r, Some(Outcome::Answered));
        let (to, ch, f) = reply_of(&m);
        assert_eq!(to, ALICE);
        assert_eq!(ch, FORMAT_RESPONSE);
        assert_eq!(f.header, ALICE);
        assert_eq!(f.request, REQ);
        assert_eq!(f.format_for, ALICE);
        assert_eq!(f.message, "a VALUE b");
        assert_eq!(
            h.stats(),
            Stats {
                requests: 1,
                answered: 1,
                errors: 0,
                dropped: 0
            }
        );
        assert_eq!(m.resolved.lock().unwrap()[0].0, Some(ALICE));
    }

    #[test]
    fn answers_a_component_request_with_a_json_string() {
        let m = Mock::with_online(&[ALICE]);
        *m.value.lock().unwrap() = "a<\"b\">".into();
        let h = handler();
        h.handle(&m, ALICE, COMPONENT_REQUEST, &req(ALICE, ALICE, "%x%"), 0);
        let (_, ch, f) = reply_of(&m);
        assert_eq!(ch, codec::COMPONENT_RESPONSE);
        assert_eq!(f.message, "\"a<\\\"b\\\">\"");
    }

    #[test]
    fn handshake_is_replaced_before_resolving() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        h.handle(
            &m,
            ALICE,
            FORMAT_REQUEST,
            &req(ALICE, ALICE, "%papiproxybridge_handshake%"),
            0,
        );
        assert_eq!(reply_of(&m).2.message, "confirmed");
        assert_eq!(m.resolved.lock().unwrap()[0].1, "confirmed");
    }

    #[test]
    fn handshake_is_replaced_everywhere_in_the_text() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        h.handle(
            &m,
            ALICE,
            FORMAT_REQUEST,
            &req(
                ALICE,
                ALICE,
                "%papiproxybridge_handshake%-%papiproxybridge_handshake% %papiproxybridge_other%",
            ),
            0,
        );
        assert_eq!(
            reply_of(&m).2.message,
            "confirmed-confirmed %papiproxybridge_other%"
        );
    }

    #[test]
    fn placeholder_value() {
        assert_eq!(placeholder("handshake").as_deref(), Some("confirmed"));
        assert_eq!(placeholder("HandShake").as_deref(), Some("confirmed"));
        assert_eq!(placeholder(""), None);
        assert_eq!(placeholder("handshake "), None);
        assert_eq!(placeholder("other"), None);
    }

    #[test]
    fn other_channels_are_not_counted() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        for ch in [
            "",
            "papiproxybridge:format-response",
            "minecraft:brand",
            "other:x",
        ] {
            assert_eq!(
                h.prepare(&m, ALICE, ch, &req(ALICE, ALICE, "x"), 0),
                Prepared::Skip(Skip::NotOurs)
            );
        }
        assert_eq!(h.stats(), Stats::default());
        assert!(m.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn disabled_ignores_everything() {
        let m = Mock::with_online(&[ALICE]);
        let h = Handler::new(Config {
            enabled: false,
            ..Config::default()
        });
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Prepared::Skip(Skip::Disabled)
        );
        assert_eq!(h.stats().dropped, 1);
        assert_eq!(h.stats().requests, 1);
    }

    #[test]
    fn component_channel_can_be_switched_off() {
        let m = Mock::with_online(&[ALICE]);
        let h = Handler::new(Config {
            component_channel: false,
            ..Config::default()
        });
        assert_eq!(
            h.prepare(&m, ALICE, COMPONENT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Prepared::Skip(Skip::ComponentOff)
        );
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Prepared::Job(_)
        ));
    }

    #[test]
    fn malformed_frames_are_errors_and_never_answered() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        let good = req(ALICE, ALICE, "hello");
        for cut in [0, 1, 17, 18, 19, 40, good.len() - 1] {
            assert_eq!(
                h.prepare(&m, ALICE, FORMAT_REQUEST, &good[..cut], 0),
                Prepared::Skip(Skip::Malformed),
                "{cut}"
            );
        }
        assert_eq!(h.stats().errors, 7);
        assert_eq!(h.stats().answered, 0);
        assert!(m.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn wrong_version_is_an_error_with_the_original_text() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        let mut b = req(ALICE, ALICE, "x");
        b[18..20].copy_from_slice(&2i16.to_be_bytes());
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 5),
            Prepared::Skip(Skip::BadVersion)
        );
        assert_eq!(h.stats().errors, 1);
        assert!(m.sent.lock().unwrap().is_empty());
        let logs = m.logs.lock().unwrap();
        assert_eq!(logs[0].0, LogLevel::Warn);
        assert!(
            logs[0].1.starts_with("Invalid version: 2."),
            "{}",
            logs[0].1
        );
    }

    #[test]
    fn oversized_data_is_dropped_without_parsing() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        let data = vec![0u8; codec::MAX_FRAME + 1];
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &data, 0),
            Prepared::Skip(Skip::Malformed)
        );
        let data = vec![0xffu8; 5_000_000];
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &data, 0),
            Prepared::Skip(Skip::Malformed)
        );
    }

    #[test]
    fn a_connection_cannot_act_for_two_strangers() {
        let m = Mock::with_online(&[ALICE, BOB]);
        let h = handler();
        // Alice's connection, but the frame names Bob as requester and as target.
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(BOB, BOB, "x"), 0),
            Prepared::Skip(Skip::NotAllowed)
        );
        assert_eq!(h.stats().dropped, 1);
    }

    #[test]
    fn the_proxy_routing_requester_differs_from_connection() {
        // The proxy sends on the connection of format_for; the requester may be someone else.
        let m = Mock::with_online(&[ALICE, BOB]);
        let h = handler();
        let r = h.handle(&m, BOB, FORMAT_REQUEST, &req(ALICE, BOB, "%x%"), 0);
        assert_eq!(r, Some(Outcome::Answered));
        let (to, _, f) = reply_of(&m);
        assert_eq!(to, BOB, "the reply goes through the connection that asked");
        assert_eq!(f.header, ALICE);
        assert_eq!(f.format_for, BOB);
        assert_eq!(m.resolved.lock().unwrap()[0].0, Some(BOB));
    }

    #[test]
    fn unknown_requester_gets_no_reply() {
        let m = Mock::with_online(&[BOB]);
        let h = handler();
        let r = h.handle(&m, BOB, FORMAT_REQUEST, &req(ALICE, BOB, "x"), 0);
        assert_eq!(r, Some(Outcome::UnknownPlayer));
        assert!(m.sent.lock().unwrap().is_empty());
        assert!(m.resolved.lock().unwrap().is_empty());
        assert_eq!(h.stats().dropped, 1);
    }

    #[test]
    fn other_players_can_be_denied() {
        let m = Mock::with_online(&[ALICE, BOB]);
        let h = Handler::new(Config {
            allow_format_for_other_players: false,
            ..Config::default()
        });
        assert_eq!(
            h.prepare(&m, BOB, FORMAT_REQUEST, &req(ALICE, BOB, "x"), 0),
            Prepared::Skip(Skip::OtherPlayerDenied)
        );
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, BOB, "x"), 0),
            Prepared::Skip(Skip::OtherPlayerDenied)
        );
        // Asking for oneself still works.
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Prepared::Job(_)
        ));
    }

    #[test]
    fn too_long_requests_are_dropped() {
        let m = Mock::with_online(&[ALICE]);
        let h = Handler::new(Config {
            max_request_chars: 5,
            ..Config::default()
        });
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "12345"), 0),
            Prepared::Job(_)
        ));
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "123456"), 0),
            Prepared::Skip(Skip::TooLong)
        );
        // Characters, not bytes: five emoji are ten UTF-16 units but five characters.
        assert!(matches!(
            h.prepare(
                &m,
                ALICE,
                FORMAT_REQUEST,
                &req(ALICE, ALICE, &"\u{1F600}".repeat(5)),
                0
            ),
            Prepared::Job(_)
        ));
    }

    #[test]
    fn rate_limit_per_connection() {
        let m = Mock::with_online(&[ALICE, BOB]);
        let h = Handler::new(Config {
            requests_per_second: 3,
            ..Config::default()
        });
        let b = req(ALICE, ALICE, "x");
        for _ in 0..3 {
            assert!(matches!(
                h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0),
                Prepared::Job(_)
            ));
        }
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 0),
            Prepared::Skip(Skip::RateLimited)
        );
        // Bob is not affected.
        assert!(matches!(
            h.prepare(&m, BOB, FORMAT_REQUEST, &req(BOB, BOB, "x"), 0),
            Prepared::Job(_)
        ));
        // One token later.
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 400),
            Prepared::Job(_)
        ));
        h.forget_player(ALICE);
        assert!(matches!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &b, 400),
            Prepared::Job(_)
        ));
    }

    #[test]
    fn the_rate_limit_warning_is_not_a_flood() {
        let m = Mock::with_online(&[ALICE]);
        let h = Handler::new(Config {
            requests_per_second: 1,
            ..Config::default()
        });
        let b = req(ALICE, ALICE, "x");
        for t in 0..50 {
            h.prepare(&m, ALICE, FORMAT_REQUEST, &b, t);
        }
        let warns = m
            .logs
            .lock()
            .unwrap()
            .iter()
            .filter(|(l, _)| *l == LogLevel::Warn)
            .count();
        assert_eq!(warns, 1);
        assert_eq!(h.stats().dropped, 49);
    }

    #[test]
    fn reply_too_large_is_dropped() {
        let m = Mock::with_online(&[ALICE]);
        *m.value.lock().unwrap() = "z".repeat(70_000);
        let h = handler();
        let r = h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "%x%"), 0);
        assert_eq!(r, Some(Outcome::ReplyTooLarge));
        assert!(m.sent.lock().unwrap().is_empty());
        assert_eq!(h.stats().dropped, 1);
        assert_eq!(h.stats().answered, 0);
    }

    #[test]
    fn json_expansion_can_push_a_reply_over_the_limit() {
        // 40000 quotes fit as text but take two bytes each as a JSON string.
        let m = Mock::with_online(&[ALICE]);
        *m.value.lock().unwrap() = "\"".repeat(40_000);
        let h = handler();
        assert_eq!(
            h.handle(&m, ALICE, COMPONENT_REQUEST, &req(ALICE, ALICE, "%x%"), 0),
            Some(Outcome::ReplyTooLarge)
        );
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "%x%"), 0),
            Some(Outcome::Answered)
        );
    }

    #[test]
    fn reply_size_boundaries_match_the_original_limits() {
        let h = handler();
        for (kind, len, ok) in [
            (FORMAT_REQUEST, 65_499, true),
            (FORMAT_REQUEST, 65_500, false),
            (COMPONENT_REQUEST, 65_497, true),
            (COMPONENT_REQUEST, 65_498, false),
        ] {
            let m = Mock::with_online(&[ALICE]);
            *m.fixed.lock().unwrap() = Some("a".repeat(len));
            let r = h.handle(&m, ALICE, kind, &req(ALICE, ALICE, "x"), 0);
            assert_eq!(
                r,
                Some(if ok {
                    Outcome::Answered
                } else {
                    Outcome::ReplyTooLarge
                }),
                "{kind} {len}"
            );
            if ok {
                let (_, _, f) = reply_of(&m);
                let body = f.message.len();
                assert!(body >= len);
            }
        }
    }

    #[test]
    fn host_failures_are_errors() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        m.fail_resolve.store(true, Ordering::Relaxed);
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Some(Outcome::Failed)
        );
        m.fail_resolve.store(false, Ordering::Relaxed);
        m.fail_send.store(true, Ordering::Relaxed);
        assert_eq!(
            h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Some(Outcome::Failed)
        );
        assert_eq!(h.stats().errors, 2);
        assert_eq!(h.stats().answered, 0);
    }

    #[test]
    fn unicode_and_nul_survive_the_round_trip() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        let text = "n\0u \u{1F600} \u{20ac} %x%";
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, text), 0);
        assert_eq!(reply_of(&m).2.message, "n\0u \u{1F600} \u{20ac} VALUE");
    }

    #[test]
    fn debug_logging_is_gated() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0);
        assert!(m.logs.lock().unwrap().is_empty());
        h.set_debug(true);
        assert!(h.debug());
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0);
        let logs = m.logs.lock().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].0, LogLevel::Debug);
    }

    #[test]
    fn config_can_be_replaced() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        h.set_config(Config {
            enabled: false,
            ..Config::default()
        });
        assert!(!h.config().enabled);
        assert_eq!(
            h.prepare(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0),
            Prepared::Skip(Skip::Disabled)
        );
    }

    #[test]
    fn status_lines_show_the_counters() {
        let m = Mock::with_online(&[ALICE]);
        let h = handler();
        h.handle(&m, ALICE, FORMAT_REQUEST, &req(ALICE, ALICE, "x"), 0);
        let lines = h.status_lines("0.1.0", true);
        assert!(lines[0].contains("0.1.0") && lines[0].contains("enabled"));
        assert!(lines[1].contains("requests 1, answered 1, errors 0, dropped 0"));
        assert!(lines[2].contains("100 requests/s") && lines[2].contains("registered"));
        h.note_error();
        assert_eq!(h.stats().errors, 1);
    }

    #[test]
    fn reload_applies_valid_and_keeps_on_error() {
        let h = handler();
        let lines = h.reload_from(Ok("enabled = false\nrequests_per_second = 99999999".into()));
        assert!(!h.config().enabled);
        assert_eq!(lines.len(), 2);
        let lines = h.reload_from(Ok("= = =".into()));
        assert!(!h.config().enabled, "a broken file changes nothing");
        assert!(lines[0].contains("keeping the current config"));
        let lines = h.reload_from(Err("config.toml: gone".into()));
        assert!(lines[0].contains("gone"));
        h.reload_from(Ok(String::new()));
        assert!(h.config().enabled);
    }

    #[test]
    fn hostile_input_never_panics() {
        let m = Mock::with_online(&[ALICE, BOB]);
        let h = Handler::new(Config {
            requests_per_second: 0,
            ..Config::default()
        });
        let mut x: u64 = 0x1234_5678_9abc_def1;
        for round in 0..3000usize {
            let len = (round * 13) % 400;
            let mut data = Vec::with_capacity(len);
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                data.push((x >> 32) as u8);
            }
            let ch = if round % 2 == 0 {
                FORMAT_REQUEST
            } else {
                COMPONENT_REQUEST
            };
            let _ = h.handle(&m, ALICE, ch, &data, round as u64);
        }
        let s = h.stats();
        assert_eq!(s.requests, 3000);
        assert!(s.errors + s.dropped + s.answered <= 3000);
    }
}
