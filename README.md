# soulshale-papiproxybridge

The backend half of [PAPIProxyBridge](https://github.com/WiIIiam278/PAPIProxyBridge) for
[Soulshale](https://github.com/hthoene/soulshale) servers.

The original plugin lets a proxy (Velocity or BungeeCord) use PlaceholderAPI placeholders: the
proxy plugin sends a request over plugin messages, the plugin on the backend server resolves the
placeholders and answers. This plugin is that backend plugin for Soulshale. It speaks the same
protocol, so the unmodified proxy plugin works with a Soulshale backend.

Version `1.0.1` (see the [changelog](CHANGELOG.md)), built against the Soulshale plugin SDK
`0.1.0-beta.38` for Minecraft `26.4.1`, plugin API `1.0`. It needs Soulshale beta.38 or newer:
plugins built on the beta.38 SDK do not load on older servers (an older server may refuse them with
`load failed (status 2)`). Download the `.soul` package from the
[releases](https://github.com/MobilGame06/soulshale-papiproxybridge/releases); `SHA256SUMS` lets
you verify it.

The plugin-list entry and icon are in `soulshale-plugin.toml` and `assets/icon.png`.

## Install

1. Put the `.soul` file in `plugins/` of the Soulshale backend server and start it once.
2. Install the original PAPIProxyBridge plugin on the proxy (the Velocity or BungeeCord jar).
3. Make sure the proxy forwards plugin messages to the backend (it does by default).
4. Run `/papiproxybridge status` on the backend after a request to see the counters.

Placeholders are resolved by the host: any plugin that registers placeholders with Soulshale
(for example `soulshale-veinminer`) is available to the proxy.

## Tested

End to end with Velocity 4.4.1, the original PAPIProxyBridge 1.8.4 Velocity jar and a Soulshale
`0.1.0-beta.36` backend behind modern forwarding: format and component requests were answered
(`Hello %player_name%` gave the player name, the handshake gave `confirmed`, `servers` detected the
backend, quotes, backslashes and umlauts survived) in about 90 to 190 ms. The frames also match
the output of the real Java classes byte for byte.

Version 1.0.1 was run again on Soulshale `0.1.0-beta.37` with the headless bot only (no proxy):
six format and component requests were answered, none failed or were dropped. The Velocity run
above was done on beta.36 with version 1.0.0.

For comparison the same proxy was also run in front of a Paper backend with the original Bukkit
jar of PAPIProxyBridge and PlaceholderAPI 2.12.3. Both kinds of backend can sit behind one proxy.

The automated runs used a headless bot that speaks the Minecraft protocol. The author also
checked the plugin on their own network (Velocity, a Soulshale lobby and a Paper server) with a
real Minecraft client. BungeeCord was not run, only the protocol it shares with Velocity is
covered. See [the FAQ](docs/FAQ.md#how-do-i-test-it-with-a-proxy)
for how to repeat the test.

## Commands and permission

| Command | What it does |
| --- | --- |
| `/papiproxybridge`, `/ppb` | Same as `status` |
| `/ppb status` | State, counters (requests, answered, errors, dropped), limits |
| `/ppb reload` | Reads `config.toml` again; a broken file changes nothing |
| `/ppb debug [on\|off]` | One log line per request |

Permission `soulshale-papiproxybridge.admin` (operators by default).

## Placeholder

`%papiproxybridge_handshake%` resolves to `confirmed`. The proxy uses it to find out which
backends have the bridge.

## Security

Only the two request channels are handled. A connection may only act for the player who owns
it, size and rate are limited, a request that names an unknown player is ignored and hostile
input never panics. See [docs/PROTOCOL.md](docs/PROTOCOL.md) and [docs/CONFIG.md](docs/CONFIG.md).

## Docs

[Protocol](docs/PROTOCOL.md), [configuration](docs/CONFIG.md),
[troubleshooting](docs/TROUBLESHOOTING.md), [FAQ](docs/FAQ.md),
[architecture](docs/ARCHITECTURE.md).

## License

Apache-2.0. The wire protocol follows PAPIProxyBridge by William278 (Apache-2.0).
