# Troubleshooting

* The proxy shows placeholders unresolved: run `/ppb status`. If `requests` stays 0 the backend
  receives nothing; check that the proxy plugin is installed and the player is on this server.
* `errors` grows and the log says `Invalid version`: the proxy plugin and the backend differ in
  protocol version; use PAPIProxyBridge 1.x on the proxy.
* `dropped` grows: rate limit, `max_request_chars`, a disabled component channel or an unknown
  requester. `/ppb debug on` logs the reason of each request.
* A placeholder stays as written: no plugin registered it with Soulshale on this backend.
* After editing `config.toml` run `/ppb reload`.
