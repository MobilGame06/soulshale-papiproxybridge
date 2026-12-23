//! Soulshale PAPIProxyBridge: the backend half of PAPIProxyBridge for Soulshale servers.
//!
//! The original proxy plugin (Velocity or BungeeCord) asks the backend over plugin messages
//! to resolve PlaceholderAPI placeholders for a player. This plugin answers exactly like the
//! original Bukkit plugin does, so the unmodified proxy plugin works with a Soulshale backend.
//!
//! Pure logic (unit tested, no server): [`codec`], [`config`], [`ratelimit`], [`handler`].
//! Server wiring: [`plugin`].

#![forbid(unsafe_code)]

pub mod codec;
pub mod config;
pub mod handler;
pub mod plugin;
pub mod ratelimit;

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod edge_a_tests;

#[cfg(test)]
mod edge_b_tests;

#[cfg(test)]
mod edge_c_tests;

soulshale_plugin::export_plugin!(concurrent plugin::Bridge);
