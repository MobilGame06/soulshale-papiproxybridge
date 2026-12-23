# FAQ

**Does it replace PlaceholderAPI?** No. Soulshale resolves placeholders itself; this plugin only
carries proxy requests to it.

**Do I need this on the proxy?** No. The proxy keeps the original PAPIProxyBridge jar.

**Why is a request for another player answered?** The original does this, so it is the default.
Set `allow_format_for_other_players = false` to answer only requests a player makes for himself.

**Is anything sent to a third party?** No, there is no telemetry and no network access.
