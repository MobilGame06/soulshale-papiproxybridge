# Changelog

## [0.1.0] - unreleased

Initial version.

### Fixed

- A `config.toml` that cannot be read at start logs the real reason and uses the defaults.
- The oversized-frame warning reports the real frame limit.

### Added

- Backend half of PAPIProxyBridge for Soulshale: answers `papiproxybridge:format-request` and
  `papiproxybridge:component-request` plugin messages of the original proxy plugin by resolving
  placeholders through the host and replying on the matching response channel.
- Exact wire codec (Java modified UTF-8, frame limits, version check), checked byte for byte
  against frames produced by the real classes of the original.
- The handshake `%papiproxybridge_handshake%` answers `confirmed`, also as a host placeholder.
- `config.toml`: `enabled`, `component_channel`, `announce_channels`, `max_request_chars`,
  `requests_per_second`, `allow_format_for_other_players`, `log_level`.
- Per-connection rate limit, size caps, no reply for unknown players.
- `/papiproxybridge` (alias `/ppb`): `status`, `reload`, `debug [on|off]`; permission
  `soulshale-papiproxybridge.admin` (op).

### Tests

- About 120 edge-case tests: codec boundaries, truncation and fuzz, JSON escaping over all code points, rate limiter, handler decision paths, config parsing and a documentation audit.
