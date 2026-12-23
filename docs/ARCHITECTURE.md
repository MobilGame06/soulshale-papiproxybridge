# Architecture

* `codec`: frames, Java modified UTF-8, JSON string escaping. Pure.
* `config`: `config.toml` parsing and clamping. Pure.
* `ratelimit`: token bucket per player on an injected clock. Pure.
* `handler`: `prepare` (cheap checks in the event) and `execute` (resolve and reply), behind a
  small `Host` trait. Pure and tested with a mock host.
* `plugin`: the SDK glue: plugin message event, join and leave events, commands, the
  `papiproxybridge` placeholder, the config file. The event handler only schedules `execute`
  with `scheduler::run_on` on the owner of the player, so no plugin call is nested.

Tests compare frames byte for byte with `tests/golden/golden.json`, produced by the real Java
classes of the original (the largest vectors are covered by boundary tests instead).
