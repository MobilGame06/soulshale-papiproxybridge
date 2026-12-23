//! The server wiring: events, commands, placeholder, config file. Everything else is SDK-free
//! (see the other modules).
//!
//! * The plugin message event only calls [`Handler::prepare`] and schedules the rest with
//!   `scheduler::run_on` on the owner of the player, never a nested call.
//! * Nothing here blocks the tick: the placeholder resolve and the reply run in the scheduled
//!   task, the config file is read only by `reload` and at load.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use soulshale_plugin::prelude::*;
use soulshale_plugin::scheduler;
use soulshale_plugin::services::{self, ServicePriority};
use soulshale_plugin::{Concurrent, ConcurrentPlugin, Invocation, data_dir};

use crate::codec::{COMPONENT_REQUEST, FORMAT_REQUEST, Kind};
use crate::config::{self, Config, LogLevel};
use crate::handler::{Handler, Host, Prepared};

/// The permission of every command.
pub const PERM_ADMIN: &str = "soulshale-papiproxybridge.admin";
/// The command and its alias.
pub const ROOTS: &[&str] = &["papiproxybridge", "ppb"];
/// The placeholder namespace (`%papiproxybridge_handshake%`).
pub const NAMESPACE: &str = "papiproxybridge";
/// Version shown by `status`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Milliseconds on a monotonic clock, never 0.
fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

fn uuid_of(player: u128) -> Uuid {
    Uuid::from_u128(player)
}

/// The live [`Host`].
#[derive(Clone, Copy, Debug)]
pub struct SdkHost;

impl Host for SdkHost {
    fn is_online(&self, player: u128) -> bool {
        Player::new(uuid_of(player)).name().is_ok()
    }

    fn resolve(&self, player: Option<u128>, text: &str) -> Result<String, String> {
        services::resolve_placeholders(player.map(uuid_of), text).map_err(|e| e.to_string())
    }

    fn send(&self, player: u128, channel: &str, data: &[u8]) -> Result<(), String> {
        Player::new(uuid_of(player))
            .plugin_message(channel, data)
            .map_err(|e| e.to_string())
    }

    fn log(&self, level: LogLevel, message: &str) {
        match level {
            LogLevel::Error => soulshale_plugin::error!("{message}"),
            LogLevel::Warn => soulshale_plugin::warn!("{message}"),
            LogLevel::Info => soulshale_plugin::info!("{message}"),
            LogLevel::Debug => soulshale_plugin::debug!("{message}"),
        }
    }
}

/// Reads `config.toml` (bounded). A missing file is the default text.
pub(crate) fn read_config_text(dir: &Path) -> Result<String, String> {
    use std::io::Read;
    let path = dir.join("config.toml");
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(config::DEFAULT_CONFIG.to_owned());
        }
        Err(e) => return Err(format!("config.toml: {e}")),
    };
    if !meta.is_file() {
        return Err("config.toml is not a regular file".to_owned());
    }
    let file = std::fs::File::open(&path).map_err(|e| format!("config.toml: {e}"))?;
    let mut bytes = Vec::new();
    file.take(config::MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("config.toml: {e}"))?;
    if bytes.len() as u64 > config::MAX_CONFIG_BYTES {
        return Err("config.toml is larger than 64 KiB".to_owned());
    }
    String::from_utf8(bytes).map_err(|_| "config.toml is not valid UTF-8".to_owned())
}

/// The plugin.
pub struct Bridge {
    handler: Arc<Handler>,
    dir: Option<PathBuf>,
}

/// Registers the placeholder; returns whether the host took it.
fn register_placeholder() -> bool {
    services::register_placeholders(NAMESPACE, ServicePriority::Normal, |_player, params| {
        crate::handler::placeholder(params)
    })
    .is_ok()
}

/// The channels this plugin listens on.
const CHANNELS: [&str; 2] = [FORMAT_REQUEST, COMPONENT_REQUEST];

impl Bridge {
    fn status(&self) -> Vec<String> {
        // Whether the host still knows the placeholder is asked through the host itself.
        let placeholders = matches!(
            services::placeholder(NAMESPACE, "handshake", None),
            Ok(Some(_))
        );
        self.handler.status_lines(VERSION, placeholders)
    }

    fn reload(&self) -> Vec<String> {
        let text = match &self.dir {
            Some(d) => read_config_text(d),
            None => Err("config.toml: no data folder".to_owned()),
        };
        let mut lines = self.handler.reload_from(text);
        if !register_placeholder() {
            lines.push("the placeholder could not be registered".to_owned());
        }
        lines
    }
}

fn reply_lines(inv: &Invocation<'_>, lines: &[String]) -> Result<i32> {
    for line in lines {
        inv.reply(&Text::plain(line.as_str()))?;
    }
    Ok(1)
}

type Cmd = Command<Bridge, Concurrent>;

fn root(name: &str) -> Cmd {
    let debug = |on: Option<bool>| {
        move |t: &Bridge, _: &Ctx<'_>, inv: &Invocation<'_>| {
            let now = on.unwrap_or_else(|| !t.handler.debug());
            t.handler.set_debug(now);
            reply_lines(
                inv,
                &[format!("debug is {}", if now { "on" } else { "off" })],
            )
        }
    };
    Cmd::literal(name)
        .requires(PERM_ADMIN)
        .executes(|t, _, inv| reply_lines(inv, &t.status()))
        .then(Cmd::literal("status").executes(|t, _, inv| reply_lines(inv, &t.status())))
        .then(Cmd::literal("reload").executes(|t, _, inv| reply_lines(inv, &t.reload())))
        .then(
            Cmd::literal("debug")
                .executes(debug(None))
                .then(Cmd::literal("on").executes(debug(Some(true))))
                .then(Cmd::literal("off").executes(debug(Some(false)))),
        )
}

impl ConcurrentPlugin for Bridge {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        if let Err(error) = load.config(config::DEFAULT_CONFIG) {
            soulshale_plugin::warn!(
                "config.toml was refused by the server ({error}); using the built-in default"
            );
        }
        let dir = data_dir().ok();
        let text = match &dir {
            Some(d) => read_config_text(d),
            None => Err("config.toml: no data folder".to_owned()),
        };
        let parsed = match text {
            Ok(t) => config::parse_or_default(&t),
            Err(e) => config::Parsed {
                config: Config::default(),
                notes: vec![format!("{e}; using the built-in defaults")],
            },
        };
        for note in &parsed.notes {
            soulshale_plugin::warn!("{note}");
        }
        let handler = Arc::new(Handler::new(parsed.config));

        load.permission(PERM_ADMIN, PermissionDefault::Op)?;
        for channel in CHANNELS {
            load.channel(channel)?;
        }

        let for_events = Arc::clone(&handler);
        load.on::<event::PlayerPluginMessage>()
            .handle(move |_this, _ctx, e| {
                let channel = e.channel();
                if Kind::of_request_channel(channel).is_none() {
                    return Ok(());
                }
                let player = e.player();
                let prepared =
                    for_events.prepare(&SdkHost, player.to_u128(), channel, e.data(), now_ms());
                if let Prepared::Job(job) = prepared {
                    let handler = Arc::clone(&for_events);
                    let queued = scheduler::run_on(Owner::of_entity(player), 0, move |_| {
                        handler.execute(&SdkHost, job);
                        Ok(())
                    });
                    if let Err(error) = queued {
                        for_events.note_error();
                        soulshale_plugin::warn!("could not schedule a request: {error}");
                    }
                }
                Ok(())
            })?;

        let for_join = Arc::clone(&handler);
        load.on::<event::PlayerJoin>()
            .handle(move |_this, _ctx, e| {
                if for_join.config().announce_channels
                    && let Err(error) = Player::new(e.player()).announce_channels(&CHANNELS)
                {
                    soulshale_plugin::debug!("could not announce the channels: {error}");
                }
                Ok(())
            })?;

        let for_leave = Arc::clone(&handler);
        load.on::<event::PlayerLeave>()
            .handle(move |_this, _ctx, e| {
                for_leave.forget_player(e.player().to_u128());
                Ok(())
            })?;

        for name in ROOTS {
            load.command(root(name))?;
        }
        Ok(Bridge { handler, dir })
    }

    fn enable(&self, _ctx: &Ctx<'_>) -> Result<()> {
        if !register_placeholder() {
            soulshale_plugin::debug!("the placeholder is not registered yet; retrying");
            let _ = scheduler::run_on(Owner::Global, 100, |_| {
                let _ = register_placeholder();
                Ok(())
            });
        }
        let c: Config = self.handler.config();
        soulshale_plugin::info!(
            "PAPIProxyBridge backend {VERSION} enabled ({})",
            if c.enabled {
                "answering"
            } else {
                "disabled in config.toml"
            }
        );
        Ok(())
    }

    fn disable(&self, _ctx: &Ctx<'_>) -> Result<()> {
        let _ = services::unregister_placeholders(NAMESPACE);
        Ok(())
    }
}
