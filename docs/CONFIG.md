# config.toml

Written on first start to `plugins/soulshale-papiproxybridge/config.toml`. Out of range values
are clamped and reported in the log; a file that is not valid TOML falls back to the defaults at
start and is ignored by `/ppb reload`.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | Master switch |
| `component_channel` | `true` | Answer on the component channel too |
| `announce_channels` | `true` | Send `minecraft:register` for the two request channels when a player joins |
| `max_request_chars` | `4096` | Longest request text (1 to 21845 characters) |
| `requests_per_second` | `100` | Per player connection, burst of one second, `0` is no limit (max 10000) |
| `allow_format_for_other_players` | `true` | The original resolves for any player the proxy names |
| `log_level` | `"info"` | `error`, `warn`, `info`, `debug` |
