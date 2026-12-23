# Troubleshooting

* The proxy shows placeholders unresolved: run `/ppb status`. If `requests` stays 0 the backend
  receives nothing; check that the proxy plugin is installed and the player is on this server.
* `Not listed` or a timeout on the proxy: the proxy sends a request through the connection of the
  `format_for` player, so that player must be connected to this backend. With nobody online there
  nothing can be asked and the server is not listed. Join the backend through the proxy and try
  again. Also check `player-info-forwarding-mode` in `velocity.toml`: if the backend refuses the
  forwarded player the player never arrives. See the [FAQ](FAQ.md#how-do-i-test-it-with-a-proxy).
* `errors` grows and the log says `Invalid version`: the proxy plugin and the backend differ in
  protocol version; use PAPIProxyBridge 1.x on the proxy.
* `dropped` grows: rate limit, `max_request_chars`, a disabled component channel or an unknown
  requester. `/ppb debug on` logs the reason of each request.
* A placeholder stays as written: no plugin registered it with Soulshale on this backend.
* After editing `config.toml` run `/ppb reload`. If it says `keeping the current config` the file
  is invalid (wrong type, duplicate key, broken TOML, larger than 64 KiB); the message names the
  reason. At start an invalid file means the built-in defaults.
* Mixed networks: a Paper backend needs the Bukkit jar of PAPIProxyBridge and PlaceholderAPI; a
  Soulshale backend needs this plugin. Do not put both on one server.
