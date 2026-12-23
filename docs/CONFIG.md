# config.toml

Written on first start to `plugins/soulshale-papiproxybridge/config.toml`. `/ppb reload` reads it
again.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | Master switch |
| `component_channel` | `true` | Answer on the component channel too |
| `announce_channels` | `true` | Send `minecraft:register` for the two request channels when a player joins |
| `max_request_chars` | `4096` | Longest request text (1 to 21845 characters) |
| `requests_per_second` | `100` | Per player connection, burst of one second, `0` is no limit (max 10000) |
| `allow_format_for_other_players` | `true` | The original resolves for any player the proxy names |
| `log_level` | `"info"` | `error`, `warn`, `info`, `debug` (case and spaces do not matter, `warning` also works) |

An older `debug = true` key is still read and forces `log_level` to `debug`.

## What happens with a bad file

* Out of range numbers are clamped and the correction is reported in the log (and by
  `/ppb reload`). Example: `requests_per_second = 99999` becomes 10000.
* An unknown `log_level` falls back to `"info"` with a note.
* Unknown keys are ignored, also keys inside a `[table]`. Key names are case sensitive.
* A value of the wrong type (`enabled = "yes"`, `max_request_chars = 5.5` or `= nan`), a number
  that does not fit 64 bits, a duplicate key or text that is not valid TOML makes the whole file
  invalid.
* A file that is invalid, larger than 64 KiB, not valid UTF-8 or a folder: at start the plugin
  uses the built-in defaults and logs why; on `/ppb reload` it keeps the current config and says
  so. A missing file means the defaults.
* A UTF-8 byte order mark, CRLF line ends, comments and unicode in comments are fine.

Example:

```toml
enabled = true
max_request_chars = 2048
requests_per_second = 50
log_level = "warn"
```
