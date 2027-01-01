# Live TV settings (`COUCH_TV_GUIDES`)

Set `COUCH_TV_GUIDES=/etc/couch/tv.json` to enable official country channel lists, programme guides, live channel pictures, manual channel numbers, aliases and non-country provider prefixes. Without this setting Couch works normally, without official numbers, official guides or live pictures.

With the unit of `deploy/couch.service` the folder `/etc/couch` belongs to root and Couch itself cannot read it. There systemd hands the file over, as it does with the other two:

```ini
LoadCredential=tv.json:/etc/couch/tv.json
Environment=COUCH_TV_GUIDES=%d/tv.json
```

The file is validated at startup (strict JSON, unknown fields refused, at most 1 MB). All external URLs must use `https`, point to public addresses (checked before and after DNS resolution), belong to a host listed in that country's `hosts`, and never redirect.

## Example

```json
{
  "countries": {
    "NL": {
      "channels": "https://a.example/v2/channels?x=1",
      "events": "https://b.example/events/{start}",
      "event_hours": 6,
      "small_picture": "?w=480&h=270",
      "large_picture": "",
      "hosts": ["a.example", "b.example"],
      "official_numbers": true,
      "aliases": {
        "NL_0001": ["Veronica", "BE:Een"]
      },
      "numbers": {
        "Some name": 12
      }
    },
    "IT": {
      "known": {
        "SV01": "Rai 1"
      },
      "picture": "https://c.example/latest/{id}",
      "events": "https://c.example/events/{start}",
      "hosts": ["c.example"],
      "numbers": {
        "Rai 1": 1
      }
    }
  },
  "prefixes": {
    "8K": "ZZ",
    "CS": "ZZ"
  }
}
```

## Live TV on one TV only

Channels come from AIOStreams, so a household has live TV when its AIOStreams settings give it channels. When a rule there gives them to one kind of TV only, let the household go by the name of that TV and say which devices may show them, in the file of `COUCH_HOUSEHOLDS`:

```json
{ "home": { "uuid": "...", "password": "...", "user_agent": "Mozilla/5.0 (SMART-TV; LINUX; Tizen 4.0) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 TV Safari/537.36", "live_tv_only_on": "tizen 4.0" } }
```

Every other device of the household then has no "Live TV" in its menu, an empty list, and `404` when it asks for a channel.

## Fields

### Top level

- `countries`: map of two-letter uppercase country codes (`NL`, `BE`, `GB`, `IT`, ...) to per-country rules.
- `prefixes`: map of non-country provider prefixes (`8K`, `CS`, ...) to the list code (`ZZ` or a country code) they belong in.

### Per country

- `channels` (optional): HTTPS URL returning a JSON array of official channels (`id`, `name`, `logicalChannelNumber`, `genre`, `isAdult`, `isHidden`, `imageStream.full`, `logo.focused`). Read every 12 hours with `If-None-Match`.
- `known` (optional, instead of `channels`): map of official channel `id` to channel name, for a guide that comes without a list of channels. Ids may only have letters, digits, `-` and `_`. Only these channels are kept from the guide.
- `picture` (optional, with `known`): HTTPS URL template containing `{id}`, where the live picture of a `known` channel stands.
- `pictures` (optional): map of official channel `id` to the `id` of another official channel whose live picture it shows when it has none of its own (the same channel of another region).
- `events` (optional): HTTPS URL template containing `{start}`, replaced with UTC `YYYYMMDDHHMMSS` for each `event_hours` block starting from `00:00` UTC. Returns `{"entries": [{"channelId", "events": [{"title", "seriesName", "startTime", "endTime", "isPlaceHolder", "isAdult"}]}]}` with Unix timestamps in seconds (`title` is the programme name, `seriesName` is the episode name). Read every 15 minutes with `If-None-Match` for the current block and, from 5 hours before it begins, the next block.
- `event_hours` (optional, default `6`): block length in hours; must divide 24 (`1`, `2`, `3`, `4`, `6`, `8`, `12`, `24`).
- `small_picture`, `large_picture` (optional, default `""`): query or path suffix appended to `imageStream.full` (or `picture`) for `/img/{key}/live/{id}-s.jpg` and `-l.jpg`.
- `hosts` (optional): public domain names allowed for `channels`, `events`, `picture`, and any `imageStream.full` picture or `logo.focused` logo URL inside the channel list.
- `official_numbers` (optional, default `true`): set to `false` to match official channels for guides and pictures without adopting their `logicalChannelNumber`.
- `aliases` (optional): map of official channel `id` to extra provider names (optionally prefixed with `<LIST>:`, such as `BE:Een`).
- `numbers` (optional): channel numbers set by hand (starting at `1`), applied before official numbers.

## Logos

A channel wears the logo of its official entry (`logo.focused`, made for a dark ground). A channel whose entry has none, or that has no entry, wears the logo of an official channel with the same name (`HD` and `UHD` do not count, names of one or two letters do not either): its own country first, then the first other country that has one. Radio stations, events and `nonstop` channels only ever wear the logo of their own entry. Without an official logo the provider's stays. Adult channels get none from here.

## Memory

On a household with 22,000 raw channels from AIOStreams (11,000 merged channels), measured peak resident memory (`VmHWM` in a release build) is 51.34 MB on the first refresh (+40.62 MB above baseline) and 68.19 MB on a steady-state refresh while holding the previous index (+25.50 MB). A 15-minute programme round with no channels needing AIOStreams fallback programmes adds 0.00 MB (`VmHWM` stays at 34.56 MB); with fallback programmes active it peaks at 68.25 MB (+0.06 MB). Channel names (300 characters), groups (at most 8 of 200 characters) and the primary logo tag (200 characters) are trimmed while reading.
