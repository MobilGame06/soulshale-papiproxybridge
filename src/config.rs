//! `config.toml`: parsing, validation and the default file. SDK-free.

use serde::Deserialize;

/// How much the plugin logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Only errors.
    Error,
    /// Errors and warnings.
    Warn,
    /// Plus lifecycle messages.
    Info,
    /// Plus one line per request.
    Debug,
}

impl LogLevel {
    /// Parses `error`, `warn`, `info` or `debug` (any case).
    #[must_use]
    pub fn parse(s: &str) -> Option<LogLevel> {
        match s.trim().to_ascii_lowercase().as_str() {
            "error" => Some(LogLevel::Error),
            "warn" | "warning" => Some(LogLevel::Warn),
            "info" => Some(LogLevel::Info),
            "debug" => Some(LogLevel::Debug),
            _ => None,
        }
    }

    /// The name used in the config file.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }
}

/// Longest `max_request_chars` (65535 bytes hold at most 21845 three-byte characters).
pub const MAX_REQUEST_CHARS_LIMIT: u32 = 21_845;
/// Highest `requests_per_second`.
pub const MAX_RPS: u32 = 10_000;
/// Largest `config.toml` that is read.
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;

/// The validated settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Master switch; when off every request is ignored.
    pub enabled: bool,
    /// Answer on the component channels (JSON) too.
    pub component_channel: bool,
    /// Tell a joining player's connection which channels the plugin receives on.
    pub announce_channels: bool,
    /// Longest request text in characters; longer requests are dropped.
    pub max_request_chars: u32,
    /// Requests per second one player connection may send (0: no limit).
    pub requests_per_second: u32,
    /// Resolve for a player other than the requester, as the original does.
    pub allow_format_for_other_players: bool,
    /// How much is logged.
    pub log_level: LogLevel,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            component_channel: true,
            announce_channels: true,
            max_request_chars: 4096,
            requests_per_second: 100,
            allow_format_for_other_players: true,
            log_level: LogLevel::Info,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Raw {
    enabled: Option<bool>,
    component_channel: Option<bool>,
    announce_channels: Option<bool>,
    max_request_chars: Option<i64>,
    requests_per_second: Option<i64>,
    allow_format_for_other_players: Option<bool>,
    log_level: Option<String>,
    debug: Option<bool>,
}

/// A parsed config and what was corrected.
#[derive(Debug)]
pub struct Parsed {
    /// The config to use.
    pub config: Config,
    /// Notes about clamped or unknown values.
    pub notes: Vec<String>,
}

/// Parses a `config.toml` text. Bad values are clamped or replaced by the default and noted.
///
/// # Errors
/// The TOML is not valid (the caller keeps the config it has).
pub fn parse(text: &str) -> Result<Parsed, String> {
    let raw: Raw = toml::from_str(text).map_err(|e| format!("config.toml: {e}"))?;
    let d = Config::default();
    let mut notes = Vec::new();
    let max_request_chars = match raw.max_request_chars {
        None => d.max_request_chars,
        Some(v) => {
            let c = v.clamp(1, i64::from(MAX_REQUEST_CHARS_LIMIT));
            if c != v {
                notes.push(format!(
                    "max_request_chars {v} is out of range, using {c} (1 to {MAX_REQUEST_CHARS_LIMIT})"
                ));
            }
            u32::try_from(c).unwrap_or(d.max_request_chars)
        }
    };
    let requests_per_second = match raw.requests_per_second {
        None => d.requests_per_second,
        Some(v) => {
            let c = v.clamp(0, i64::from(MAX_RPS));
            if c != v {
                notes.push(format!(
                    "requests_per_second {v} is out of range, using {c} (0 to {MAX_RPS})"
                ));
            }
            u32::try_from(c).unwrap_or(d.requests_per_second)
        }
    };
    let mut log_level = match raw.log_level.as_deref() {
        None => d.log_level,
        Some(s) => LogLevel::parse(s).unwrap_or_else(|| {
            notes.push(format!(
                "log_level \"{}\" is unknown, using \"info\" (error, warn, info, debug)",
                s.chars().take(20).collect::<String>()
            ));
            d.log_level
        }),
    };
    if raw.debug == Some(true) {
        log_level = LogLevel::Debug;
    }
    Ok(Parsed {
        config: Config {
            enabled: raw.enabled.unwrap_or(d.enabled),
            component_channel: raw.component_channel.unwrap_or(d.component_channel),
            announce_channels: raw.announce_channels.unwrap_or(d.announce_channels),
            max_request_chars,
            requests_per_second,
            allow_format_for_other_players: raw
                .allow_format_for_other_players
                .unwrap_or(d.allow_format_for_other_players),
            log_level,
        },
        notes,
    })
}

/// Parses the text, or falls back to the defaults with the reason as a note.
#[must_use]
pub fn parse_or_default(text: &str) -> Parsed {
    parse(text).unwrap_or_else(|e| Parsed {
        config: Config::default(),
        notes: vec![format!("{e}; using the built-in defaults")],
    })
}

/// The file a first start writes.
pub const DEFAULT_CONFIG: &str = r#"# soulshale-papiproxybridge config.
# Invalid values are corrected and reported in the log. /papiproxybridge reload applies changes.

# Master switch. When false every request is ignored.
enabled = true

# Answer on the papiproxybridge:component-request channel (JSON text components) too.
component_channel = true

# Tell the connection of a joining player which channels this plugin listens on
# (a minecraft:register message). Turn it off only if a proxy does not need it.
announce_channels = true

# Longest request text in characters (1 to 21845). Longer requests are dropped.
max_request_chars = 4096

# Requests per second one player connection may send (0 to 10000, 0 = no limit).
# A proxy asks once per placeholder, so keep this generous.
requests_per_second = 100

# The original plugin resolves placeholders for any player the proxy names. Set this to false
# to answer only requests where the player asked for himself.
allow_format_for_other_players = true

# "error", "warn", "info" or "debug" (debug logs one line per request).
log_level = "info"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses_to_the_default_config() {
        let p = parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(p.config, Config::default());
        assert!(p.notes.is_empty(), "{:?}", p.notes);
    }

    #[test]
    fn empty_file_is_the_default() {
        assert_eq!(parse("").unwrap().config, Config::default());
    }

    #[test]
    fn values_are_read() {
        let p = parse(
            "enabled=false\ncomponent_channel=false\nannounce_channels=false\n\
             max_request_chars=10\nrequests_per_second=5\n\
             allow_format_for_other_players=false\nlog_level=\"WARN\"",
        )
        .unwrap();
        assert_eq!(
            p.config,
            Config {
                enabled: false,
                component_channel: false,
                announce_channels: false,
                max_request_chars: 10,
                requests_per_second: 5,
                allow_format_for_other_players: false,
                log_level: LogLevel::Warn,
            }
        );
        assert!(p.notes.is_empty());
    }

    #[test]
    fn out_of_range_values_are_clamped_and_noted() {
        let p = parse("max_request_chars=0\nrequests_per_second=-4").unwrap();
        assert_eq!(p.config.max_request_chars, 1);
        assert_eq!(p.config.requests_per_second, 0);
        assert_eq!(p.notes.len(), 2);
        let p = parse("max_request_chars=99999999\nrequests_per_second=99999999").unwrap();
        assert_eq!(p.config.max_request_chars, MAX_REQUEST_CHARS_LIMIT);
        assert_eq!(p.config.requests_per_second, MAX_RPS);
        assert_eq!(p.notes.len(), 2);
    }

    #[test]
    fn unknown_log_level_falls_back() {
        let p = parse("log_level=\"loud\"").unwrap();
        assert_eq!(p.config.log_level, LogLevel::Info);
        assert_eq!(p.notes.len(), 1);
    }

    #[test]
    fn debug_flag_sets_the_debug_level() {
        assert_eq!(
            parse("debug=true").unwrap().config.log_level,
            LogLevel::Debug
        );
        assert_eq!(
            parse("debug=false").unwrap().config.log_level,
            LogLevel::Info
        );
    }

    #[test]
    fn wrong_types_and_broken_toml_are_errors() {
        assert!(parse("enabled = \"yes\"").is_err());
        assert!(parse("max_request_chars = \"x\"").is_err());
        assert!(parse("= = =").is_err());
        let p = parse_or_default("= = =");
        assert_eq!(p.config, Config::default());
        assert_eq!(p.notes.len(), 1);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        assert_eq!(parse("future = 1").unwrap().config, Config::default());
    }

    #[test]
    fn log_levels_order_and_names() {
        assert!(LogLevel::Debug > LogLevel::Info);
        for l in [
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
            LogLevel::Debug,
        ] {
            assert_eq!(LogLevel::parse(l.name()), Some(l));
        }
        assert_eq!(LogLevel::parse(" Info "), Some(LogLevel::Info));
        assert_eq!(LogLevel::parse(""), None);
    }
}
