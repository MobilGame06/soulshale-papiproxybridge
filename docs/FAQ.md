# FAQ

**Does it replace PlaceholderAPI?** No. Soulshale resolves placeholders itself; this plugin only
carries proxy requests to it.

**Do I need this on the proxy?** No. The proxy keeps the original PAPIProxyBridge jar.

**Why is a request for another player answered?** The original does this, so it is the default.
Set `allow_format_for_other_players = false` to answer only requests a player makes for himself.

**Is anything sent to a third party?** No, there is no telemetry and no network access.

**Can I mix Soulshale and Paper backends behind one proxy?** Yes. Paper backends run the original
Bukkit jar of PAPIProxyBridge with PlaceholderAPI, Soulshale backends run this plugin. The proxy
talks the same protocol to both, so one proxy can serve both kinds. The same Velocity proxy was run in front of each kind
separately; both listed the bridge and answered.

## How do I test it with a proxy?

1. Install the Velocity jar of PAPIProxyBridge 1.x (1.8.4 was used) in `plugins/` of the proxy.
2. Install this plugin on the Soulshale backend and join it through the proxy.
3. Use any proxy plugin that calls the PAPIProxyBridge API (for example the HuskHomes or
   HuskSync style integrations that format text through the proxy), or a small probe plugin of
   your own that calls `PAPIProxyBridge.formatPlaceholders` for a player.
4. Run `/ppb status` on the backend: `requests` and `answered` go up with every request. With
   `/ppb debug on` each request is logged.
5. On the wire, requests arrive on `papiproxybridge:format-request` (or `component-request`)
   and are answered on the matching `response` channel.
6. The simplest check is the handshake: a request for `%papiproxybridge_handshake%` must come
   back as `confirmed`.

The proxy needs a player connection to the target server: a request travels through the
connection of the `format_for` player, so nobody online on that backend means nothing can be
asked (see the next question).

**What does `Not listed` or a timeout mean?** The proxy lists a server as having the bridge only
after the handshake answered `confirmed`. `Not listed` means no answer came: nobody is connected
to that backend, the plugin is missing or disabled, the request was dropped (see
`/ppb status`) or the backend did not get the plugin message. A timeout on a request means the
same for one single request. Check [troubleshooting](TROUBLESHOOTING.md).

**Which Velocity setting matters?** `player-info-forwarding-mode` in `velocity.toml`. Use the
mode your backend expects (`modern` with the secret in the backend's forwarding config, or
`legacy`/`bungeeguard`). If forwarding is wrong the player cannot join the backend at all, and
without a joined player no request can be answered.
