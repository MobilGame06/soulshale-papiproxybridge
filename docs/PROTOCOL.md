# Protocol

Channels (plugin messages): `papiproxybridge:format-request`, `papiproxybridge:format-response`,
`papiproxybridge:component-request`, `papiproxybridge:component-response`.

Frame, big endian, as Java `DataOutput` writes it:

```text
u64 requester_msb, u64 requester_lsb     the "header" player
u16 body_len
body:
  i16 version (1)
  u64 request_msb, u64 request_lsb       echoed in the response
  u64 format_for_msb, u64 format_for_lsb the player the placeholders are resolved for
  UTF message                            u16 length + Java modified UTF-8
```

Modified UTF-8: NUL is `C0 80`, a supplementary character is a surrogate pair of two three-byte
sequences, four-byte sequences are invalid. A lone surrogate in a request becomes U+FFFD.

## Routing (checked against the original sources)

The proxy sends a request through the connection of the `format_for` player, with the requester
in the header. The backend answers on the connection that carried the request, with the same
header, request id and `format_for`. Usually requester and `format_for` are the same player.

## Answer

1. Every `%papiproxybridge_handshake%` in the text becomes `confirmed`.
2. The host resolves the placeholders for `format_for`.
3. Format channel: the text. Component channel: the JSON of a plain text component, which is a
   bare JSON string (`"Hello"`) with the escapes `\" \\ \n \r \t \b \f`, `\u00xx` for other
   control characters and `\u2028` `\u2029`; `< > & = '` are not escaped.
4. A body over 65535 bytes (text over 65499 bytes, JSON content over 65497) is dropped and
   counted.

## Ignored on purpose

Wrong version (logged, no reply), unreadable frame, a request whose connection player is neither
the requester nor `format_for`, a requester that is not online, over the rate limit or
`max_request_chars`, `format_for` for another player when `allow_format_for_other_players` is
false.
