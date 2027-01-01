# The Couch API

For whoever builds an app on it. The answers below are real ones, with titles, people and pictures replaced and lists
cut short. `titles` in an answer always holds every title that the answer names.

- Every call goes to `/api/...` and answers JSON. Ids, keys and fields are stable. New fields may appear: ignore what you do not know.
- The app does the talking: rows, lengths and genres come as a **key with values**, for the app to say in the language of the profile. Names, synopses and artwork come in that language already, else in English, else in the original; when a title's original language is the profile's language and TMDB has no translated name in it, its original name (`original_title` / `original_name`) is used everywhere names appear (rows, title page, search, history, saved, why, logbook), and a description falls back only when the translated one is empty.
- Times ending in `_at` are milliseconds since 1970. Every `at` runs from 0 to 1.

## Connecting

`POST /api/connect` with `{"code": "K7RM 4WQ9", "name": "TV in the living room"}` (JSON, `content-type: application/json`)

A code has 8 letters and digits, never `0 O 1 I L`. Case, spaces and dashes do not matter. `name` is optional.
`POST /api/connect` checks `Content-Type: application/json` first (else 415 `unsupported_media_type`), then valid JSON with an 8-character code from that alphabet after removing spaces and dashes (else 400 `bad_request`), before touching the code gate.

```json
{
  "token": "64 hex characters, shown only now",
  "household": "home",
  "images": "/img/1a2b3c4d0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/"
}
```

Keep `token` on the device and send it with every other call: `Authorization: Bearer <token>`. Without a good one every call
answers 401 `unknown_device`: forget the token and show the code form again. That also happens after someone removes the device
or when a device has not been used for 180 days (or for a week, when the household is full and a new one comes).

A wrong code is 403 `wrong_code`, always the same. After 5 wrong ones the answer is 429 with `Retry-After` in seconds: 2, then
4, 8, up to 300. Show how long to wait. The right code also has to wait. An address with one or two wrong tries still counts as
clean against the global budget (5/second, burst 60). Connecting is also capped at 10 attempts a minute per address (an IPv6
`/48` counts as one person) and per household, even with the right code.

### `POST /api/disconnect`

Removes the calling device from this household. Requires `Authorization: Bearer <token>`.

```json
{"ok": true}
```

Its token and picture key stop working at once (`401 unknown_device` / `404 unknown_image`) without affecting any other device
in the household. What the device wrote in the diary stays, because signing out is often the last thing somebody does
after something went wrong. The owner's `couch admin remove-device` does erase it.

## Errors

`{"error": "<key>"}` with a status:

| Status | Key | What to do |
|---|---|---|
| 400 | `bad_request` | A mistake in the app |
| 401 | `unknown_device` | Connect again |
| 403 | `locked_profile` | This profile has a PIN at AIOStreams. Not supported yet |
| 403 | `wrong_code` | Only from `connect` |
| 404 | `unknown_profile`, `unknown_title`, `unknown_word`, `unknown_channel`, `unknown_play`, `unknown_image`, `unknown_call` | `unknown_title` / `unknown_word` only when the source, built-in word list, or TMDB confirmed it does not exist |
| 408, 413 | `too_slow`, `too_large` | A request may have 4096 bytes (16 KiB on `/api/shown` and `/api/places`, 64 KiB on `/api/watched/{id}`) and take 5 seconds to send |
| 409 | `too_many_devices`, `search_busy` | 40 devices of this household that were all used in the last week, or too many concurrent searches for this household (1 early search, or 5 live searches; cancelled searches count until finished) |
| 415 | `unsupported_media_type` | `POST /api/connect` requires `Content-Type: application/json` |
| 422 | `wrong_subtitle` | Outside subtitle failed the language/length check or does not fit the file's timing index (remembered for that file); try the next candidate |
| 429 | `too_many_requests` | Wait for `Retry-After` seconds (also returned when AIOStreams rate-limits outside subtitles) |
| 500 | `internal` | |
| 503 | `not_ready` | Nothing to show **yet** (or task slots full / timed out / upstream temporarily refused; carries `Retry-After: 2` when details could not be loaded right away, or upstream's `Retry-After` on `/api/subtitles/{id}`). Try again after `Retry-After` or every 10 seconds |

Limits: 200 API calls, 1500 search calls (`GET /api/search`), 60 watched and dislike changes combined (`PUT /api/watched/{id}` and `PUT /api/dislike/{id}`), 6 offline watch syncs (`POST /api/places`) and 1500 pictures a minute per device (checked before address limits so strangers cannot lock out connected
devices); `POST /api/diary` uses its own per-device budget of 30 calls a minute, 5 MB a day, 60 KB per body and 100 entries per call
(anything over the limit is dropped and counted without returning an error); 300 API calls and 1500 files a minute per address for unauthenticated callers (an IPv6 `/48` counts as one address in
every per-address limit); 10 connects a minute per address and per household; per household: 6 `refresh: true` play searches, 60
`/choose` + `/reject` + `/check` switches combined, and 30 new (uncached) text search queries a minute; `POST /api/play/{id}/next` uses its own per-play limit (at most once in 2 seconds and not while an earlier call for that play is still running). Every response carries
`Referrer-Policy: no-referrer`. Static folders serve `index.html` on paths ending in `/` (e.g. `/t56/`) and redirect a folder
without a trailing slash (`301`) to the one with it, with no directory listings.

## `GET /api/profiles`

Who lives here. Also gives the settings, so the app can speak the right language at once.

`is_hidden` is true for people the household hid in AIOStreams (`profiles[].hidden` in its own configuration), such as an
account that only holds the others together. Leave them off "Who's watching?"; everything else still works for them. The
service reads it every ten minutes and keeps the last answer when AIOStreams does not say. Never true for everybody: when no
one else is left to choose (a household of one), it is false.

```json
{
  "household": "home",
  "images": "/img/1a2b3c4d0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/",
  "has_live_tv": true,
  "profiles": [
    {
      "id": "home",
      "name": "Ann",
      "is_locked": false,
      "is_hidden": false,
      "settings": {
        "language": "nl",
        "trailers": true,
        "ask_after": 3,
        "audio": ["original"],
        "subtitles": ["nl", "en"],
        "subtitles_on": true,
        "subtitle_size": "medium",
        "face": {"animal": "fox", "colour": "amber"}
      }
    },
    {
      "id": "home-kids",
      "name": "Kids",
      "is_locked": false,
      "is_hidden": false,
      "settings": {
        "language": "en",
        "trailers": true,
        "ask_after": 3,
        "audio": ["original"],
        "subtitles": ["en"],
        "subtitles_on": true,
        "subtitle_size": "medium"
      }
    }
  ]
}
```

## `GET /api/home?profile=home`

Titles whose latest stream look-up returned no versions at all twice are omitted from `hero` and from every home row except Continue watching (and from `GET /api/row/{key}` for those rows) for that household for 7 days, or until a later search finds something; shortened rows refill from their extended list so they keep their length. Continue watching, Search, Saved, the title page and History keep showing them.

```json
{
  "profile": "home",
  "language": "nl",
  "has_live_tv": true,
  "has_all_rows": true,
  "read_at": 1798514920012,
  "is_old": false,
  "hero": {"id": "series-1002", "from": "continue"},
  "featured": [],
  "rows": [
    {"id": "continue", "name": {"key": "continue_watching"}, "titles": ["series-1002"]},
    {"id": "for_you", "name": {"key": "for_you"}, "titles": ["movie-1001"]},
    {
      "id": "because-movie-1004",
      "name": {"key": "because_you_watched", "values": {"id": "movie-1004", "title": "Harbor Signal"}},
      "titles": ["movie-1003"]
    },
    {"id": "top10", "name": {"key": "top_in_country", "values": {"list": "netflix", "country": "NL"}}, "titles": ["movie-1008", "series-1009"]},
    {"id": "film_tonight", "name": {"key": "movie_tonight"}, "titles": ["movie-1005"]},
    {"id": "series_to_start", "name": {"key": "series_to_start"}, "titles": ["series-1006"]},
    {"id": "popular", "name": {"key": "streaming_in_country", "values": {"country": "NL"}}, "titles": ["movie-1007"]},
    {"id": "genre-drama", "name": {"key": "genre", "values": {"genre": "drama"}}, "titles": ["movie-1010"]},
    {"id": "new", "name": {"key": "new_at_home"}, "titles": ["movie-1011"]},
    {"id": "which_liked", "name": {"key": "which_liked"}, "titles": ["movie-1012", "series-1013"]},
    {"id": "from_country", "name": {"key": "from_country", "values": {"country": "NL"}}, "titles": ["movie-1014"]},
    {"id": "short_films", "name": {"key": "short_films"}, "titles": ["movie-1015"]},
    {"id": "true_story", "name": {"key": "true_story"}, "titles": ["movie-1016"]},
    {"id": "short_series", "name": {"key": "short_series"}, "titles": ["series-1017"]},
    {"id": "classics", "name": {"key": "classics"}, "titles": ["movie-1018"]}
  ],
  "titles": {
    "movie-1001": {
      "kind": "movie",
      "name": "Silver Lantern",
      "year": "2020",
      "last_year": null,
      "genres": ["adventure", "fantasy"],
      "length": [{"key": "duration", "minutes": 201}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 4.719},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true,
      "chart": {"list": "week"}
    },
    "movie-1008": {
      "kind": "movie",
      "name": "Glass Bridge",
      "year": "2025",
      "last_year": null,
      "genres": ["thriller", "drama"],
      "length": [{"key": "duration", "minutes": 112}],
      "rating": 3.9,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard2.jpg",
        "logo": {"file": "exampleLogo2.png", "ratio": 4.1},
        "hero": "exampleHero2.jpg",
        "is_tall": false
      },
      "is_out": true,
      "chart": {"list": "netflix", "country": "NL", "rank": 4}
    },
    "series-1002": {
      "kind": "series",
      "name": "Example title",
      "year": "2020",
      "last_year": null,
      "genres": ["drama", "crime"],
      "length": [{"key": "duration", "minutes": 43}, {"key": "episodes_left", "count": 13}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 5.992},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true,
      "place": {
        "season": 1,
        "episode": 1,
        "episode_name": "Example episode",
        "still": "exampleStill1.jpg",
        "at": 0.152,
        "minutes_left": 36,
        "is_new": false
      }
    },
    "movie-1003": {
      "kind": "movie",
      "name": "Example title",
      "year": "2020",
      "last_year": null,
      "genres": ["adventure", "fantasy"],
      "length": [{"key": "duration", "minutes": 110}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 3.929},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true
    }
  }
}
```

- Rows come in this order (at most 18 rows after `continue`), leaving out any without enough titles: `continue` (`continue_watching`), `for_you` (`for_you`), `which_liked` (while the profile has fewer than 5 counting titles), first `because-<id>` (`because_you_watched`), `top10` (`top_in_country`), `film_tonight` (`movie_tonight`), `series_to_start` (`series_to_start`), second `because-<id>` (from 4 counting titles), `popular` (`streaming_in_country`), first liked genre (`genre-<g>`), `new` (`new_at_home`), `which_liked` (when 5 or more counting titles and fewer than 20 known titles), first untried genre (`genre-<g>`), `from_country` (`from_country`), `short_films` (`short_films`), third `because-<id>` (from 8 counting titles), second liked genre, `true_story` (`true_story`), second untried genre, `short_series` (`short_series`), `classics` (`classics`).
- `hero`: `{"id": "...", "from": "continue" | "pick"}` or `null`. `from: "continue"` picks the top Continue watching title touched within 2 days (at least 15% watched or next episode); otherwise `from: "pick"` picks the top qualifying title from `for_you` (or `popular` on cold start) with a backdrop and not shown as hero in the last 7 days. `featured` stays for older apps: `[hero.id]` when `hero.from == "pick"`, else `[]`.
- Every recommended row and shelf holds only titles that can be watched at home today (with cinema-only titles hidden by default; configurable via `COUCH_RECOMMENDER`), no title twice across recommended rows on a page, and at most 1 title from the same TMDB collection per row and 2 across the page. `top10` is a weekly list rather than a suggestion: watched titles stay in it, it does not take titles away from other rows, and titles in other rows are not taken out of it (disliked and not-out-at-home titles are left out). Barely-started titles affect nothing on `home`, `saved` or `history` (only their own title page still knows the place).
- `has_all_rows`: `false` on the first quick home page for a new profile (which may leave shelves out while they load in the background), and right after an update whose row rules changed while older stored rows are shown at once and renewed in the background. Ask `/api/home` again after a few seconds until `has_all_rows` is `true`.
- `is_old`: AIOStreams did not answer for 45 minutes or more. Show the page all the same.

### Rows: `name.key` and its `values`

| Key | Values | In English |
|---|---|---|
| `continue_watching` | | Continue watching |
| `for_you` | | For you |
| `which_liked` | | Which of these did you like? |
| `because_you_watched` | `id`, `title` | Because you watched {title} |
| `top_in_country` | `list` (e.g. `netflix`), `country` (e.g. `NL`) | Top 10 in {country} |
| `movie_tonight` | | A movie for tonight |
| `series_to_start` | | Series to start |
| `streaming_in_country` | `country`, such as `NL` | Popular on streaming in {country} |
| `genre` | `genre` | Genre shelf (liked or untried broad genre) |
| `new_at_home` | | New to watch at home |
| `from_country` | `country`, such as `NL` | From {country} |
| `short_films` | | Short films (60 to 95 min) |
| `true_story` | | Based on a true story |
| `short_series` | | Mini series |
| `classics` | | Classics |
| `list_started`, `list_movies`, `list_series`, `list_soon` | | On `/api/saved`: Started, Movies, Series, Coming soon |
| `highly_rated_genre` | `genre` | On `/api/search?genre=...` |
| `popular_now`, `search_results` | | On `/api/search` |
| `search_word` | `words` (direct field on `name`) | On `/api/search`: titles for a maker, genre, theme, country/language, film series, person, or understood sentence |

### Titles

- `kind`: `movie` or `series`. Ids look like `movie-603`, `series-1396`, or `aio-...` for something TMDB does not know.
- `rating`: half of IMDb's score, so out of 5, with one decimal. Null when fewer than 1000 people voted.
- `last_year`: only for a series that has ended, in another year than it began.
- `trailer`: a YouTube key, or null. Whether to play it is in the settings.
- `is_out`: `true` when this title can be watched at home today (a movie has a TMDB digital, physical or TV release up to today, or came out more than a year ago; a series has aired its first episode). Unreleased or cinema-only titles stay findable in search results, saved, Continue watching and on their own title page with `"is_out": false`, so the app can say so and omit Play.
- `out_on`: optional `YYYY-MM-DD` future release date when `is_out` is `false` and TMDB knows it; absent when already out or when no future date is known.
- `place`: only for what is in progress. `season`, `episode`, `episode_name` and `still` are missing for a movie (and `still` is absent when the episode has no still picture). `still` uses the image size `still`. `is_new` is `true` (omitted when `false`) when a series came back to Continue watching because new episodes aired.
- `is_disliked`: `true` (omitted when `false`) when this profile marked the title "not for me" (appears on Continue watching, `/api/saved`, search, history, and title cards).
- `chart`: optional popularity fact attached to any title card (in home, row, search, title, saved, pick, history) when present; omitted otherwise. Either `{"list": "netflix", "country": "NL", "rank": 4}` when the title is in this week's country chart, or `{"list": "week"}` when it is in TMDB's top 20 trending titles of the week.
- `length`: parts to put next to each other, in order:

| Key | Field | In English |
|---|---|---|
| `duration` | `minutes` | 2h 46m |
| `time_left` | `minutes` | 42 min left |
| `per_episode` | `minutes` | 55m an episode |
| `seasons`, `episodes` | `count` | 3 seasons, 8 episodes |
| `episodes_left` | `count` | 5 episodes left, of this season |
| `last_episode` | | Last episode of the season |

Genres: `action adventure animation comedy crime documentary drama family fantasy history horror kids music mystery news
reality romance sci-fi soap talk thriller tv-movie war western`.

## `GET /api/row/{key}?profile=home&after=20`

Returns the next page (at most 24 titles) of one row without making `/api/home` heavier. `{key}` is the row `id` returned by `/api/home` (`continue`, `for_you`, `which_liked`, `because-<id>`, `top10`, `film_tonight`, `series_to_start`, `popular`, `genre-<genre>`, `new`, `from_country`, `short_films`, `true_story`, `short_series`, `classics`), `/api/search?genre=...` (`genre-<genre>`), or `/api/saved` (`list_started`, `list_movies`, `list_series`, `list_soon`). Unknown or malformed keys answer `400 bad_request`.

- `after`: optional non-negative offset (default `0`). No row exceeds 120 titles; asking with `after >= 120` answers `{"titles": [], "is_end": true}`.
- `seen`: optional comma-separated list of up to 120 title ids the caller already holds for this row. While the build that `/api/home` served is still kept (pinned next to the home cache across background rebuilds), the first `N` items match `/api/home` in exact order; if that build is no longer present, Couch answers from the latest build skipping any id in `seen` so titles are never repeated.
- No TMDB calls are made while answering when the cached pool already holds the row. Rows shorter than 120 end naturally with `"is_end": true`.

```json
{
  "titles": [
    {
      "id": "movie-1021",
      "kind": "movie",
      "name": "Example title",
      "year": "2020",
      "last_year": null,
      "genres": ["adventure", "fantasy"],
      "length": [{"key": "duration", "minutes": 110}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 3.929},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true
    }
  ],
  "is_end": false
}
```

## Pictures

`art.kind` says what the card is:

| Kind | Card |
|---|---|
| `titled` | `card` is a wide picture with the title in it. Lay nothing over it |
| `logo` | `card` is a clean wide picture. Lay `logo` over it |
| `text` | The same with the name as text. `card` is null when there is no picture at all |
| `poster` | `card` is an upright poster: use the size `poster` |

`hero` is for the large picture. `is_tall` says that it is an upright poster, already cut to its upper part.
`logo.ratio` is its width divided by its height.

The address is `images` + size + `/` + file: `/img/<key>/card/exampleCard1.jpg`. `images` comes from `connect` and from
`profiles`, so an `<img>` needs no token. It belongs to one device, so do not share it. Pictures can be cached for good.
Pictures larger than 4500 pixels on a side or 64 MB unpacked (2048 pixels or 16 MB for Live TV channel logos) are refused.

| Size | Pixels | |
|---|---|---|
| `card`, `card-large` | 480x270, 780x439 | |
| `poster`, `poster-large` | 240x360, 480x720 | |
| `still` | 400x225 | Of episodes |
| `logo` | fits in 500x250 | PNG, only for title logos |
| `channel` | fits in 240x160 | PNG, only for Live TV channel logos (the provider's own are bound to the device's household) |
| `live` | 480x270 (`-s.jpg`) / 1024x576 (`-l.jpg`) | JPEG, live channel screenshot (`{channel id}-s.jpg` or `-l.jpg`), `Cache-Control: private, max-age=10` (`max-age=60` when asked with `?t=`), in memory only, bound to the household |
| `scene` | fits in 480x270 | JPEG, a small picture of a film for skipping: `/img/{key}/scene/{play id}/{file id}/{second}.jpg`, see `scenes` in the answer of a play |
| `wide` | 1280x720 | No fade |
| `hero-tv` | 1536x864 | With the black fade painted in, for the top right of a 1920x1080 screen |
| `hero-pick` | 1920x1080 | The same, for Pick for me |
| `hero-desktop` | 1920x1080 | The same, with the fade ending at 98% of the height |
| `hero-phone` | 1080x608 | Fades only at the bottom |

## `GET /api/title/series-1002?profile=home&season=1`

`season` is optional. Without it `episodes` are those of the season that Play is in.

```json
{
  "id": "series-1002",
  "title": {
    "kind": "series",
    "name": "Example title",
    "year": "2020",
    "last_year": null,
    "genres": ["drama", "crime"],
    "length": [{"key": "duration", "minutes": 43}, {"key": "episodes_left", "count": 13}],
    "rating": 4.1,
    "synopsis": "The synopsis in the language of the profile.",
    "trailer": "AAAAAAAAAAA",
    "art": {
      "kind": "titled",
      "card": "exampleCard1.jpg",
      "logo": {"file": "exampleLogo1.png", "ratio": 5.992},
      "hero": "exampleHero1.jpg",
      "is_tall": false
    },
    "is_out": true,
    "place": {
      "season": 1,
      "episode": 1,
      "episode_name": "Example episode",
      "still": "exampleStill1.jpg",
      "at": 0.152,
      "minutes_left": 36
    }
  },
  "cast": ["Example person"],
  "is_saved": false,
  "is_watched": false,
  "is_disliked": false,
  "play": {"season": 1, "episode": 1, "at": 0.152},
  "seasons": [{"season": 1, "episodes": 13, "watched": 0}, {"season": 2, "episodes": 9, "watched": 0}],
  "episodes": [
    {
      "season": 1,
      "episode": 1,
      "name": "Example episode",
      "synopsis": "What happens.",
      "minutes": 43,
      "still": "exampleStill1.jpg",
      "is_watched": false,
      "at": 0.152
    }
  ],
  "is_similar_ready": false,
  "similar": ["series-1006"],
  "titles": {
    "series-1006": {
      "kind": "series",
      "name": "Example title",
      "year": "2020",
      "last_year": "2023",
      "genres": ["drama", "action"],
      "length": [{"key": "per_episode", "minutes": 66}, {"key": "seasons", "count": 5}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": null,
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 7.46},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true
    }
  }
}
```

Example card inside `search_results`, `saved`, or `GET /api/title/{id}` for a title not yet out at home:

```json
{
  "kind": "movie",
  "name": "Upcoming Example",
  "year": "2026",
  "last_year": null,
  "genres": ["action"],
  "length": [{"key": "duration", "minutes": 124}],
  "rating": null,
  "synopsis": "The synopsis in the language of the profile.",
  "trailer": "AAAAAAAAAAA",
  "art": {
    "kind": "poster",
    "card": "examplePoster1.jpg",
    "logo": null,
    "hero": "examplePoster1.jpg",
    "is_tall": true
  },
  "is_out": false,
  "out_on": "2027-03-12"
}
```

- `play` is what the Play button starts: where they were, the next episode, or the beginning. No `season` and `episode` for a movie.
- Only episodes that are out are here. `still` is a file for the size `still`, or null.
- `is_similar_ready: false`: similar titles are still being looked for. Show the page, and ask it again after 3 seconds. `similar` leaves out titles this profile disliked unless nothing non-disliked is left.
- `is_disliked`: whether this profile marked the title "not for me". Its `place` stays known here even when disliked.

## `GET /api/next/series-1396?profile=home&season=1&episode=9`

The episode after this one, also in the next season. `next` is null after the last one that is out.

```json
{
  "next": {
    "season": 2,
    "episode": 1,
    "name": "Example episode",
    "synopsis": "What happens.",
    "minutes": 54,
    "still": "exampleStill1.jpg",
    "is_watched": false,
    "at": 0.0
  },
  "countdown_seconds": 10,
  "ask_after": 3
}
```

The app counts down `countdown_seconds`, and counts how many episodes started by themselves. After `ask_after` of them it asks
"still watching?" instead. 0 never asks. Any press of a button starts that count again.

## `GET /api/search?profile=home&q=text&quick=1` and `GET /api/search?profile=home&word=id&quick=1`

- `q`: up to 100 characters. Fuzzy-matches known films, series, people, studios/channels (`maker-*`), genres (`genre-*`), themes (`theme-*`), countries/languages (`from-*`), film series (`films-*`), and short Dutch/English sentences (e.g. `"marvel series"`, `"komedie met jonas velt"`, `"de nieuwste film van ..."`).
- `word`: one word id (or `+`-joined ids, e.g. `maker-marvel`, `person-1234`, `genre-comedy`, `theme-christmas`, `films-645`, `from-nl`). Sending `word` together with `q` or `genre` answers `400 bad_request`; malformed ids answer `400 bad_request`; non-existent ids answer `404 unknown_word`.
- `quick=1`: answers immediately from memory and `couch.db` without waiting for TMDB. `is_complete` is `false` while TMDB search, a word list, or missing title details are still being fetched in the background; poll the same URL again until `is_complete` is `true`. Titles already shown in an earlier answer to the same question keep their order, with newly arrived titles placed behind them within their row. Without `quick`, waits up to 8 seconds for a complete answer.
- `words`: up to 6 matching chips, best first. Genre chips carry `genre` (for the app to translate); all others carry `name` in Dutch (`nl`) or English.
- `rows`: no empty rows, no title twice across the whole answer, at most 36 titles per row, and `[]` when nothing is found. Word rows keep only titles watchable at home (disliked titles stay findable).
- `genre=crime` (without `q` or `word`): one row, `highly_rated_genre`, unchanged. Neither `q`, `word` nor `genre`: `popular_now` plus browse `genres` tiles (`face` is the title whose picture a tile borrows).

```json
{
  "is_complete": true,
  "words": [
    {"id": "maker-marvel", "name": "Marvel"},
    {"id": "person-1234", "name": "Example Person"},
    {"id": "genre-comedy", "genre": "comedy"},
    {"id": "theme-christmas", "name": "Kerst"},
    {"id": "films-645", "name": "Example Film Series"},
    {"id": "from-nl", "name": "Nederlands"}
  ],
  "rows": [
    {"id": "word-maker-marvel", "name": {"key": "search_word", "words": [{"id": "maker-marvel", "name": "Marvel"}]}, "titles": ["movie-1001", "series-1002"]},
    {"id": "results", "name": {"key": "search_results"}, "titles": ["movie-1003"]}
  ],
  "genres": [],
  "titles": {
    "movie-1001": {
      "kind": "movie",
      "name": "Example title",
      "year": "2020",
      "last_year": null,
      "genres": ["sci-fi", "action"],
      "length": [{"key": "duration", "minutes": 152}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 2.597},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true
    }
  }
}
```

## `GET /api/saved?profile=home`

Up to four sections as rows, empty ones left out (`titles` left out below):

- `list_started`: saved titles with a real start that are not finished, plus titles that left Continue watching by the idle rule (saved or not), latest first.
- `list_movies`: saved unwatched movies that are out, ordered by personal score.
- `list_series`: saved unwatched series that are out, ordered by personal score.
- `list_soon`: saved titles not out at home yet, ordered by release date (unknown date last).

Finished titles leave the screen here while remaining saved at AIOStreams (so a series returns when new episodes air). Disliked titles stay in their normal section with `"is_disliked": true` on their card in `titles`.

```json
{
  "rows": [
    {"id": "list_started", "name": {"key": "list_started"}, "titles": ["movie-1004"]},
    {"id": "list_movies", "name": {"key": "list_movies"}, "titles": ["movie-1005"]},
    {"id": "list_series", "name": {"key": "list_series"}, "titles": ["series-1006"]},
    {"id": "list_soon", "name": {"key": "list_soon"}, "titles": ["movie-1007"]}
  ]
}
```

## `PUT /api/watched/{id}?profile=home`

Marks or unmarks a movie, a whole series, one episode, everything up to an episode, or an exact set of episodes at AIOStreams, updates Couch's own copy right away, and rebuilds the profile's rows in the background within seconds. Shares a limit of 60 changes a minute per device with `PUT /api/dislike/{id}`; concurrent changes for one profile run one after another. Marking a title watched does not clear a dislike.

Send **exactly one** of:

- `{"watched": true}` or `{"watched": false}`: a movie, or a whole series (`true` marks every aired episode without specials; `false` unmarks everything including specials, and also clears a `seen_elsewhere` mark if set).
- `{"watched": true, "elsewhere": true}` or `{"watched": false, "elsewhere": true}`: marks or unmarks a title as "I saw this somewhere else and liked it" (for example from the `which_liked` row). Stored only in `keep.db`, never sent to AIOStreams, and answers at once. It counts as a watched seed with full weight (a series with null episodes counts as watched far), keeps the ticked card in `which_liked` until the next day or a full rebuild while other rows update (every card of that row on `/api/home` has `is_watched`, `true` when ticked), shows `is_watched: true` on `/api/title/{id}`, and stays out of `/api/history`, Continue watching, `/api/next`, and Play episode selection.
- `{"watched": true|false, "season": 2, "episode": 5}`: one episode.
- `{"up_to": {"season": 2, "episode": 5}}`: every aired regular episode up to and including this one is watched, every later one is not; specials (`season: 0`) stay as they are.
- `{"episodes": [[1, 1], [1, 2]]}`: exactly these episodes and no others (for undo). `[]` is allowed; at most 3000 pairs.
- Optional `"at": 0.434` (strictly above `0`, below `0.95`) may be included only with `"watched": false` on a movie or a single episode to put the playback place back.

```json
{
  "id": "series-1002",
  "is_watched": true,
  "before": {"episodes": [[1, 1], [1, 2]]}
}
```

- `is_watched`: for a series, `true` when every episode that is out (without specials) is watched.
- `before`: a body for this same `PUT /api/watched/{id}` call that restores the previous watched state (and place, if any).
- If an upstream call fails halfway, Couch re-reads the profile's watch state from AIOStreams and answers `503 {"error": "not_ready"}`.

## `PUT /api/dislike/{id}?profile=home`

Marks (`{"on": true}`) or unmarks (`{"on": false}`) a title as "not for me" for this profile. Accepts any movie, series or add-on title id accepted by the other title calls (`movie-...`, `series-...`, `aio-...`). Stored only in `keep.db` (nothing is sent to AIOStreams), capped at 5000 per profile (oldest evicted first), and shares the 60 changes/minute per-device limit with `PUT /api/watched/{id}`.

Request:

```json
{"on": true}
```

Answer:

```json
{"id": "movie-1005", "is_disliked": true}
```

- From the very next answer, a disliked title leaves all suggestions of that profile: `for_you`, `because-*`, `film_tonight`, `series_to_start`, `popular`, fillers, `/api/pick`, `featured`, suggestion hero (`hero.from == "pick"`), older stored rows, `similar` (unless no non-disliked title is left), and browse rows on `/api/search` without `q`.
- It stays in Continue watching (in its normal place and order, with `"is_disliked": true` on its card, and may still supply `hero` when `hero.from == "continue"`), in `/api/saved` (in its normal section with `"is_disliked": true` on its card), in typed `/api/search?q=...`, on its own `/api/title/{id}` page (with its playback `place` preserved), and in `/api/history` (so it can be found and undone).
- For the recommender it never counts as a seed, never feeds filler genres, never creates a `because-*` row, and does not penalize similar titles.
- Really starting playback again (crossing 10 minutes or 40% of runtime, whichever comes first, on a `progress`/`pause`/`stop` report; notice videos ignored) clears the dislike automatically. Marking watched does not clear it. Removing a profile or household removes its dislikes.

## `GET /api/history?profile=home&from=<text>`

What counts as watched or really started for this profile (never barely-started titles), plus titles marked disliked even if never watched (`watched_at` is the dislike timestamp, `is_watched: false`, `at: null`), latest first, 60 items per page. Pass `next` as `from` to read the next page.

```json
{
  "items": [
    {"id": "movie-1001", "watched_at": 1796000000000, "is_watched": true, "is_disliked": false, "at": null, "episodes": null, "last": null},
    {"id": "movie-1004", "watched_at": 1795900000000, "is_watched": false, "is_disliked": false, "at": 0.4, "episodes": null, "last": null},
    {"id": "series-1002", "watched_at": 1795800000000, "is_watched": false, "is_disliked": false, "at": null, "episodes": 4, "last": {"season": 1, "episode": 4}},
    {"id": "movie-1008", "watched_at": 1795700000000, "is_watched": false, "is_disliked": true, "at": null, "episodes": null, "last": null}
  ],
  "next": null,
  "titles": {}
}
```

## `POST /api/shown?profile=home`

Records which titles were shown to the profile on screen (kept once per title and day in `keep.db` for 90 days). `visit` is 16 to 32 hex characters; `shown` holds at most 100 items per call.

```json
{
  "visit": "0123456789abcdef0123",
  "shown": [{"row": "for_you", "at": 3, "id": "movie-1001"}]
}
```

Answer: `{"ok": true}`.

## `GET /api/why?profile=home`

Full explanation of how the profile's current page was built, with title names in the profile's language: active seeds (table weight, modifiers, recency factor and final weight), ignored history items and reasons (including `"disliked"`), every row's placed titles (`s`, `q`, `wr`, `f`, `p`, multipliers, jitter, source seeds with ranks, `is_filler`; a disliked title standing in `continue` is explained normally here, not as `"disliked"`) and best rejected candidates with reasons (including `"disliked"`), skipped rows with reasons, hero choice and rule, and the active recommender config (`recommender.toml`, optionally overridden by `COUCH_RECOMMENDER=/path`).

## `PUT` and `DELETE /api/saved/{id}?profile=home`

Saves (`PUT`) or unsaves (`DELETE`) a movie or series for this profile at AIOStreams, and updates the profile's saved list at once.

```json
{"id": "movie-1005", "is_saved": true}
```

## `DELETE /api/continue/{id}?profile=home`

Removes a movie or series from Continue watching for this profile. Clears any in-progress position at AIOStreams, drops a series there, and keeps the series hidden until another episode is watched.

```json
{"id": "series-1002", "removed": true}
```

## `GET /api/pick?profile=home`

Up to 40 titles, in the order to offer them. Nothing that was started or watched.

```json
{
  "picks": ["movie-1005"],
  "titles": {
    "movie-1005": {
      "kind": "movie",
      "name": "Example title",
      "year": "2020",
      "last_year": null,
      "genres": ["sci-fi", "action"],
      "length": [{"key": "duration", "minutes": 152}],
      "rating": 4.1,
      "synopsis": "The synopsis in the language of the profile.",
      "trailer": "AAAAAAAAAAA",
      "art": {
        "kind": "titled",
        "card": "exampleCard1.jpg",
        "logo": {"file": "exampleLogo1.png", "ratio": 2.597},
        "hero": "exampleHero1.jpg",
        "is_tall": false
      },
      "is_out": true
    }
  }
}
```

## `GET` and `PUT /api/settings?profile=home`

```json
{
  "language": "nl",
  "trailers": true,
  "ask_after": 3,
  "audio": ["original"],
  "subtitles": ["nl", "en"],
  "subtitles_on": true,
  "subtitle_size": "medium",
  "face": {"animal": "fox", "colour": "amber"}
}
```

`PUT` takes all of it (except `face`, which is optional), and answers what it kept.

- `language`: any code from `/api/languages`.
- `ask_after`: 0 to 10.
- `audio`: ordered list of 1 to 10 unique languages, each a code from `/api/languages` or `original`. Starts as `["original"]`.
- `subtitles`: ordered list of 0 to 10 unique codes from `/api/languages`. Starts as the profile's language and then `en`.
- `subtitles_on`: whether subtitles are shown at all.
- `subtitle_size`: `small`, `medium` or `large`.
- `face`: optional `{animal, colour}` for the profile picture; absent when nobody chose. Both are short lower-case names (up to 24 characters: `a-z`, `0-9`, single `-` inside, starting with a letter).

## `GET` and `PUT /api/choice/{id}?profile=home`

What a profile chose while watching one movie or series. Overrides the profile's defaults when playing that title.

```json
{"audio": "en", "subtitles_on": true, "subtitle": "nl"}
```

Every field is optional and absent when it follows the profile's own settings. `PUT` with `{}` clears the choice. `audio` is a code from `/api/languages` or `original`; `subtitle` is a code from `/api/languages`. `PUT` keeps choices only for titles known to this household (unknown titles answer `404 unknown_title`), at most 500 per profile (oldest goes first).

## `GET /api/languages`

Dutch and English first, then all others TMDB knows. `name` can be empty: show `english_name` then.

```json
[
  {"code": "nl", "english_name": "Dutch; Flemish", "name": "Nederlands"},
  {"code": "en", "english_name": "English", "name": "English"}
]
```

## `GET /api/health`

Says how things are for this household. Also a 200 when something is wrong: look at `is_ok`.

```json
{
  "is_ok": true,
  "is_old": false,
  "aiostreams": {"is_ok": true, "condition": "fine", "last_error": null},
  "tmdb": {"is_ok": true, "condition": "fine", "last_error": null},
  "ratings_hours_old": 0,
  "titles": 470,
  "profiles": [{"id": "home", "read_minutes_ago": 0, "has_all_rows": true}],
  "can": ["watched", "history", "shown", "why", "dislike", "row", "fetching", "play_check", "reject_once", "chart", "elsewhere", "place", "find", "keep", "lists", "diary", "next", "tracks"]
}
```

`condition` is `fine`, `failing`, or `paused` when a server is left alone for a while after errors. `last_error` stays after things
are well again. Without a key for TMDB, or with one that TMDB refuses, `tmdb` is `failing` and `last_error` says what to do about it. `can` lists the newer capabilities supported by this service (`"diary"` is omitted when `COUCH_DIARY=off`) so apps can hide controls absent on older servers. Without `COUCH_TRAILERS=on` there is also `"trailers": false`, and every `trailer` is `null`.

## Playing

### `POST /api/play/{id}?profile=home`

Starts (or reuses) a search for playable files of a movie or episode. Browsing never asks AIOStreams for streams. Couch only does that here, and in the background for what somebody is likely to watch next (`COUCH_LOOK_AHEAD`).

Body (optional for movies; `season` and `episode` are required for series):

```json
{
  "season": 1,
  "episode": 5,
  "early": false,
  "refresh": false,
  "from": {"row": "for_you", "at": 3},
  "can_play": {
    "containers": ["mkv", "mp4"],
    "video": ["h264", "hevc"],
    "audio": ["aac", "mp3", "opus", "flac"],
    "inside_subtitles": [],
    "hdr": false,
    "height": 1080
  }
}
```

- `from`: optional `{"row": "<row id>", "at": <position>}` noting which row and slot started this play; recorded in `keep.db` with the play start.
- `can_play`: optional declaration of what this device can play directly. Omitting `can_play` (or any field inside it) means no restriction on that dimension.
  - `containers`, `video`, `audio`, `inside_subtitles`: up to 24 short lower-case names (`a-z`, `0-9`, `-`, `_`, starting with a letter, up to 20 chars).
  - `inside_subtitles`: embedded subtitle kinds the player can show itself (`srt`, `ass`, `vtt`, `pgs`, `vobsub` for the pictures of a DVD, `dvbsub` for those of a broadcast). Empty `[]` (as in a browser) hides all embedded subtitles; outside WebVTT subtitles are still offered.
  - `hdr`: `false` drops HDR files.
  - `height`: maximum vertical resolution in pixels (`1..=8640`).
  - `tracks` (`"tracks"` in `/api/health` `can`; an older service refuses it): the most tracks a file may have, with picture, sound and subtitles counted together (`1..=1000`). A Samsung TV from before 2022 does not open a file with more than 32.
  - Files the device cannot play are dropped and never chosen; qualities with no playable file disappear. Files with an unknown picture or sound codec (`Codec: null`) are kept, ordered after files that surely play within the same readiness tier (ready at once still beats having to fetch). If looking inside a probed file reveals this device cannot play it, Couch moves on to the next file instead of handing out an unprobed one. When only some audio tracks in a file play, the file stays and only playable tracks are offered, starting with the first playable track in the profile's language order.
- `early: true` starts a background search early (for example before pressing Play or near the end of an episode). Only one early search runs at a time per household (`409 search_busy`), and a newer one from the same profile takes the place of the older. Early searches never probe the play address, so nothing is ever triggered to download for a title nobody pressed. A real play (`early: false`, `keep: false`) cancels any running early search for another title, or joins one for the same title. A download (`keep: true`) never cancels a person's early search — only quiet background look-ahead — and joins a running early search for the same title with matching `can_play` wishes when `file` is absent. At most five live searches may run at once per household (`409 search_busy`, checked before cancelling anything); cancelled searches keep counting until their upstream thread finishes.
- `refresh: true` asks AIOStreams again instead of reusing a search from the last three minutes (up to 6 a minute per household).
- `keep: true` (`"keep"` in `/api/health` `can`) picks a file to download and keep on the phone. Uses the same search, profile/title languages, `can_play` check, probing and limits as an ordinary play, but orders only ready (`is_instant`) playable versions: best audio and (when `subtitles_on` is true) embedded-subtitle fit first, surely playable before unknown codecs, then the smallest file of 720p quality or higher (by quality tier, so cropped widescreen 720p movies count as 720p; SD and unknown resolutions stay below) and at least 1.5 Mbit/s average (`bytes` over `expected_ms`), else the smallest of all, with unknown-size files last. Never starts a download and never answers `status: "fetching"`: if a candidate probes as downloading or broken it tries the next ready candidate, and if nothing ready remains it answers `status: "failed"` with `reason: "no_streams"`. A keep play changes nothing about what somebody watches (no place, watched mark, failed play, refusal, `play_log` or diary play record; `/report`, `/choose`, `/reject`, `/check` and `/next` answer `400 bad_request`), and an ordinary play of the same title right afterwards picks its own best version (reusing the cached search when fresh). Combining `keep: true` with `early`, `refresh`, or `kept` answers `400 bad_request`.
  - `file` (optional, only valid with `keep: true`): asks AIOStreams fresh for that exact file again (for example to obtain a fresh address when a download broke off), never reusing the 3-minute search cache and sharing the household's 6/minute refresh limit (`429 too_many_requests` with `Retry-After` when exceeded, never the old address). Checked as always; when AIOStreams itself still returns the same address, Couch answers with it once so the page can try another file if it still fails; if the file is gone or not ready it answers `status: "failed"` with `reason: "no_streams"` rather than falling back to another file. On a `keep: true` play, `chosen` (and each `groups[].files[].id`) is derived from the file's stable per-household release key (`aiostreams.release`, falling back to the upstream source id when absent) keyed with this server's secret — unlike ordinary plays whose per-search file ids depend on AIOStreams' transient source id — so passing that `chosen` id back as `file` finds the same file again even after the 3-minute search cache expires or after a service restart when AIOStreams assigns new source ids.
- `kept: true` (`"keep"` in `/api/health` `can`) opens a play session for a file already kept on the phone while online. Makes no search call to AIOStreams and answers `200` immediately with `status: "ready"`, `id`, `title`, `season`/`episode`, `parts` (from the local intro list), `place_at`, `expected_ms`, `watched_before`, `chosen: null`, `stream: null`, `audio: []`, `default_audio: null`, `subtitles: []`, `default_subtitle: null`, `groups: []`. `/report` works on it like on any play (sending `ItemId`, `PositionTicks`, `IsPaused`, and `RunTimeTicks` when known to AIOStreams without `MediaSourceId` or `PlaySessionId`). Combining `kept: true` with `keep`, `early`, `refresh`, or `file` answers `400 bad_request`; `/choose`, `/reject`, `/check`, and `/next` answer `400 bad_request`.
- `from`: optional `{"row": "<row id>", "at": <position>}` noting which row and slot started this play (`row` up to 40 ASCII letters, digits, `-`, `_`, `.`). The row is kept in the logbook.
- Versions, subtitles and parts are asked for by the title's IMDb number when it has one, because most add-ons know titles by that number only. The place, watched marks and lists stay under the title's own number at AIOStreams.
- Before returning `status: "ready"`, Couch checks play addresses on AIOStreams' own public host (path `/api/v1/...`) with a header-only `GET` (without following redirects; a timeout counts as the film). A `307` to `/static/<other>.mp4` skips that file for this play only (not remembered as rejected), trying up to 4 files; `307` to `/static/downloading.mp4` on an instant file first tries the next instant file (up to 3). One press starts one download at most.
- Answers `202` with `{"status": "searching", "id": "..."}` while AIOStreams is still searching, `200` with `status: "fetching"` when the file is still being fetched, `200` with `status: "failed"` when nothing is usable, or `200` with `status: "ready"` when ready right away.

Example `202` answer (still searching):

```json
{"status": "searching", "id": "32 hex characters"}
```

Example `200` answer when the file is still being fetched:

```json
{"status": "fetching", "id": "32 hex characters", "since": 1798514920012}
```

Example `200` answer when files were found upstream, but none can play on this device:

```json
{"status": "failed", "id": "32 hex characters", "reason": "not_playable"}
```

Example `200` answer when ready:

```json
{
  "status": "ready",
  "id": "32 hex characters",
  "title": "series-1000",
  "season": 1,
  "episode": 5,
  "watched_before": true,
  "place_at": 0.03054,
  "parts": [
    {"kind": "recap", "start_ms": 0, "end_ms": 10000},
    {"kind": "intro", "start_ms": 10000, "end_ms": 95000},
    {"kind": "ads", "start_ms": 1200000, "end_ms": 1230000},
    {"kind": "credits", "start_ms": 2700000, "end_ms": 2880000},
    {"kind": "preview", "start_ms": 2880000, "end_ms": 2910000}
  ],
  "chosen": "32 hex characters, opaque per household",
  "stream": "https://cdn.example/...",
  "scenes": "/img/1a2b3c4d.../scene/32 hex play/32 hex file/",
  "audio": [{"index": 2, "track": 1, "language": "en", "is_default": false, "channels": 2}],
  "default_audio": 2,
  "subtitles": [
    {
      "language": "nl",
      "tracks": [
        {"id": "32 hex", "origin": "embedded", "index": 3, "track": 0, "is_forced": false, "is_sdh": false, "is_synced": true},
        {"id": "32 hex", "origin": "matched", "url": "/api/subtitles/...", "is_forced": false, "is_sdh": false, "is_synced": false},
        {"id": "32 hex", "origin": "other", "url": "/api/subtitles/...", "is_forced": false, "is_sdh": false, "is_synced": false}
      ]
    }
  ],
  "hidden_inside": [1],
  "default_subtitle": "32 hex",
  "groups": [
    {
      "quality": "full_hd",
      "files": [
        {
          "id": "32 hex characters, opaque per household",
          "is_hdr": false,
          "is_instant": true,
          "audio": ["en"],
          "subtitles": ["nl"],
          "addon": "ExampleAddon",
          "release": "web",
          "is_rejected": false
        },
        {
          "id": "32 hex characters, opaque per household",
          "is_hdr": false,
          "is_instant": true,
          "audio": ["en"],
          "addon": "OtherAddon",
          "release": "bluray",
          "is_rejected": false
        }
      ]
    }
  ]
}
```

- `expected_ms`: how long the title or episode should be, or `null` when unknown. A video of under ten minutes that is also shorter than a quarter of this is a notice from AIOStreams, not the title: the app calls `/check`, and `/report` keeps no place for it.
- `place_at` (`"place"` in `/api/health` `can`): where this profile was in exactly this film or episode, as a part (0 to 1) of its real length, however little they saw of it. Absent: begin at the beginning (never begun, or watched to the end). It is fresher than the `place` of a card. A card only gets a `place` after a real start, or when it is the next episode of a series they follow; `place.at` of such a next episode is also true when they saw no more than a minute of it.
- `parts`: `intro`, `recap`, `credits`, `preview` and `ads`, with `start_ms` and `end_ms` in milliseconds. They come from IntroDB's list, which is fetched once a day; what that list does not know comes from AIOStreams (mostly anime). The times were written down from somebody else's copy: when the last known part ends more than 20 seconds from the end of this file, it is another cut (or a scene follows the credits), and nothing may be skipped by itself. `credits` are absent when a scene follows them. `watched_before` is `true` only when this profile watched an episode of this series before: only then should the app skip `intro` by itself. `ads` are always skipped.
- `audio`: playable audio tracks of the chosen file. `index` is the container stream index; `track` is the 0-based position among audio tracks inside the file (first audio track = `0`), so the app can match tracks discovered by a TV player after opening the stream. `default_audio` is the `index` of the track to start with.
- `groups`: non-empty groups in quality order (`4k`, `full_hd`, `hd`, `sd`). Inside each group, files are ordered best first: not refused in this play (`is_rejected`), instant (`is_instant`), never refused before refused in an earlier play (the one refused longest ago first), surely playable on this device before unknown-codec files, matching the profile's (and show's) audio and inside-subtitle languages, then better picture. `release` is `bluray`, `web`, `dvd`, `tv`, or absent. File ids are keyed per household and carry no file name, hash or address. `is_rejected` is `true` only for what somebody refused in this play; a refusal from an earlier play shows in the order alone.
- `groups[].files[].subtitles`: **only** subtitles inside that file (filtered by `inside_subtitles`). Absent when the file's inside has never been read (so the app does not show an empty or misleading list). Outside subtitles belong to the title and appear only in top-level `subtitles`.
- `chosen` and `stream`: the file picked for playback and the address to play it from (`null` when every playable file was refused or given up on in this play). A version that is ready always goes before one that has to be downloaded, also when somebody refused it in an earlier play.
- `chosen_bytes`: how big the chosen file is (absent when unknown), so an app can work out how much of it fits in its memory.
- `scenes`: where the small pictures for skipping are, `"/img/{image key}/scene/{play id}/{file id}/"` with the file id of `chosen`. Put `{second}.jpg` behind it, with `second` a multiple of 10 from `0` to `86400` and no leading zeros. The answer is `200 image/jpeg` (at most 480x270) with `Cache-Control: private, max-age=86400, immutable`, or `404` with `Cache-Control: no-store`: there is no picture of that moment, or it is not ready after 3 seconds. In that last case the work goes on, so asking again later helps. The field is absent when `COUCH_SCENES_SOCKET` is not set, when there is no `stream`, for a play with `keep: true`, and for a container that has no index (anything known but `mkv`, `webm`, `mp4`, `mov` and `m4v`). A play from before a restart of the service gives `404` for all of them until the film is opened again.
- `subtitles`: one entry per language, preferred languages first. Within each language, tracks are ordered: `embedded` (inside the file, carrying both `index` and 0-based `track` among subtitle tracks inside the file), outside tracks known to fit or already aligned, `matched` (external subtitle made for this exact file), `other` (other external subtitles from add-ons), then outside tracks known not to fit (within each tier: full before forced, non-SDH before SDH). `is_synced` is `true` for embedded tracks and for outside tracks known to fit or moved, and `false` otherwise. `default_subtitle` follows that order (picking the first non-forced track of the first available preferred language, falling back to a forced track only if none are full). Outside subtitles that failed the language or length check for this file are left out. Among equals the one whose release name is most like the file's name comes first; the very same release name counts as `matched`. Of every language at most the 8 most alike are in the answer, and 200 outside ones in all.
- `hidden_inside`: the subtitles inside the chosen file that this device cannot show (by `inside_subtitles`), as the same 0-based positions as `track`. A player finds these in the file by itself, so the app leaves them out of its menu: showing one can stop the film. Absent when there are none.

#### Why video plays directly while subtitles go through Couch

- **Video (`stream`)**: AIOStreams' `MediaSource.Path` is a direct public URL (a signed address, or an encrypted `/api/v1/...` address of AIOStreams itself). It does not expose the household's AIOStreams sign-in or session token, and apps can reach it directly (assuming AIOStreams' `BASE_URL` is its public HTTPS address). Couch checks that the URL is a public `http://` or `https://` address without embedded credentials, required headers, `apikey=` (any case), the household's account name or upstream user id, or raw/URL-encoded session tokens, and hands it straight to the player so 4K video bandwidth and HTTP Range seeking never pass through Couch.
- **External subtitles (`url`)**: AIOStreams' `DeliveryUrl` is a relative path on `COUCH_AIO_URL` (which sits on loopback and cannot be reached by the app) and carries `ApiKey=<session token>` in the query string (which would expose the login). Therefore external subtitles are always served through Couch at `GET /api/subtitles/{id}` with the device's `Authorization: Bearer` header.

### `GET /api/play/{play_id}?profile=home`

Checks the state of a play search or fetch belonging to this profile. Answers:

- `{"status": "searching", "id": "..."}` (can last up to 135 seconds: the first look for a title takes the source 10 to 50
  seconds while AIOStreams stops waiting after a few and answers with an empty list, so Couch asks again until the list is
  there. A quick empty list is looked at once more and then answers `no_streams`; a list that never came answers `not_ready`,
  which never counts against the title)
- `{"status": "fetching", "id": "...", "since": 1798514920012, "instead": "32 hex characters"}` (`instead` is a version that is ready after all, for somebody who does not want to wait: hand it to `/choose`. It never starts by itself, because somebody refused it or the player gave up on it in this play. Absent when there is none, so an app only offers it when it is there. Poll every ~3 seconds while waiting: Couch asks AIOStreams' play address at most once a minute whether the file is there. It starts no other download by itself. Once the film is ready, answers the full `status: "ready"` payload; if it turns into a non-working `/static/` file, switches to the next best file)
- `{"status": "cancelled", "id": "..."}`
- `{"status": "failed", "id": "...", "reason": "no_streams" | "not_playable" | "not_ready"}`
- or the full `status: "ready"` answer above.

### `DELETE /api/play/{play_id}?profile=home`

Cancels a play search or closes an active play session for this profile.

```json
{"status": "cancelled", "id": "32 hex characters"}
```

### `POST /api/play/{play_id}/choose?profile=home`

Switches to another playable file from the same search: `{"file": "<id>"}` (shares a 60/minute per-household limit with `/reject` and `/check`). Who chooses a file by hand takes back an earlier refusal of it. A file confirmed ready by `/next` within the last 10 minutes is taken over immediately without checking it again. Answers the updated `status: "ready"`, `status: "fetching"`, or `status: "failed"` payload.

### `POST /api/play/{play_id}/reject?profile=home`

Refuses a playable file for this profile and title (`{"file": "<id>"}` or `{}` for the currently chosen or fetching file; shares the 60/minute per-household limit with `/choose` and `/check` before asking anything of the source). The file stays away for the rest of this play and for the 3 minutes in which its search is used again. It is kept in `keep.db`, for the whole series when it is one: in a later play it stands behind every other version that is ready, and still before anything that has to be downloaded. `/choose` takes it back. With `"once": true` (when `can` names `reject_once`) nothing is kept: that is for an app that gave up on a slow start, lost its connection, or saw a film stop halfway. Such a file was fine a moment ago, so it gets one more turn in this play before anything is downloaded. When the next best file was confirmed ready by `/next` within the last 10 minutes, `/reject` takes it over immediately without checking it again. Answers the updated `status: "ready"`, `status: "fetching"`, or `status: "failed"` payload with the next best playable file chosen.

### `POST /api/play/{play_id}/check?profile=home`

Immediately re-probes the currently chosen play address for real (for when the player received something much shorter than the film, such as an AIOStreams notice video). Shares the 60/minute per-household limit with `/choose` and `/reject`. If the file is still downloading although it was called ready, it loses any `/next` check mark and counts as a download from then on: another version that is ready takes its place, and only without one does the answer say `status: "fetching"`. If it does not work, it loses any `/next` check mark, is skipped for this play only (not remembered as rejected), and answers the next best playable file (`ready`, `fetching`, or `failed`).

### `POST /api/play/{play_id}/next?profile=home`

Prepares one other ready version of an active play so the player can warm and switch to it without waiting, without changing what is currently playing (`GET /api/play/{play_id}`, playback reports, and existing subtitle URLs all stay on the current version).

Body: `{}` (or empty) or `{"file": "<file id of this play>"}`.

- Without `file`: picks the same ready (`is_instant`) version that `/reject` of the version currently playing (`once: false`) would pick now. If a ready candidate turns out to be still downloading or broken, tries the next ready one, up to 3 in one call (broken files are remembered for this play only, as on `/reject`). With `file`: checks that file.
- Never begins a download and never waits for one.
- Answers `200` with the same `status: "ready"` shape as `GET /api/play/{play_id}`, built for the prepared file (`chosen`, `chosen_bytes`, `stream`, `audio`, `default_audio`, `subtitles`, `default_subtitle`, `parts`, `groups`, ...). Its external `/api/subtitles/{id}` addresses work immediately, and those of the currently playing version keep working.
- Answers `200 {"id": "...", "status": "none"}` when no other ready version is available (or when the play switched while `/next` was in flight).
- Answers `400 bad_request` when the play is early, still searching, cancelled, or failed, or when `file` does not belong to this play; `404 unknown_play` as the other play endpoints; `429 too_many_requests` with `Retry-After` when asked more often than once in 2 seconds for the same play or while an earlier `/next` for that play is still running (uses its own limit, never the `/choose` + `/reject` budget); takes at most 20 seconds.
- A file confirmed ready by `/next` is taken over by `/choose` and `/reject` within 10 minutes without re-probing or fetching `PlaybackInfo` again. `/check` always probes for real and clears that mark if the file is no longer ready.

### `POST /api/play/{play_id}/report?profile=home`

Reports playback state to AIOStreams so history stays there:

```json
{"event": "progress", "position_ms": 120000, "duration_ms": 3600000, "is_paused": false}
```

`event` is `start`, `progress`, `pause`, `stop`, or `failed` (when the player gave up after trying available files, while AIOStreams itself answered). `duration_ms` and `is_paused` are optional. A failed play hides the title from recommendations (30 days then penalized on one failure; 180 days on two or more), and clears once playback reports progress; network or server outages never count as failed plays. When a `progress`, `pause` or `stop` report on a disliked title crosses the real-start border (10 minutes or 40% of runtime, whichever comes first; notice videos ignored), the dislike is cleared automatically.

```json
{"ok": true}
```

### `POST /api/places?profile=home`

Syncs places watched offline on the phone back to AIOStreams and updates the profile's local watch copy and home page immediately. Uses its own limit of 6 calls a minute per device (`429 too_many_requests` with `Retry-After`).

```json
{
  "places": [
    {
      "id": "series-1002",
      "season": 1,
      "episode": 5,
      "position_ms": 1234000,
      "duration_ms": 2600000,
      "at_ms": 1798600000000
    }
  ]
}
```

- At most 50 entries per call (51 or more answers `400 bad_request`). Request body may be up to 16 KiB.
- Each entry is validated independently (valid title id, matching `season`/`episode` for series and none for movies, `0 < position_ms <= duration_ms`, `at_ms` not in the future and at most 60 days old): a broken or out-of-range entry is skipped without stopping the others. Entries whose `duration_ms` cannot belong to that film or episode (under 10 minutes and shorter than a quarter of `expected_ms`) are skipped and count as neither `taken` nor `older`.
- Each valid entry is compared against AIOStreams' latest known look for that movie or episode (`last_played_date` / `lastPlayedAt`; unstarted `NextUp` rows ignored) before fetching uncached title metadata. Entries at or older than what AIOStreams knows (including films finished later) are left alone and counted in `older`.
- Newer entries at 90% or more (`position_ms / duration_ms >= 0.90`) are marked watched at AIOStreams (`POST /UserPlayedItems/{id}?DatePlayed=<ISO-8601>`); newer entries below 90% write their position and watch time (`POST /UserItems/{id}/UserData` with `PlaybackPositionTicks` and `LastPlayedDate`). Each taken entry also clears any failed-play record, undismisses Continue watching, clears a dislike when crossing the real-start border, and updates the profile's local watch copy and home page immediately.
- Each call stops itself after 30 seconds: completed entries are persisted locally and reflected right away while the call answers `503 not_ready` so the next call continues with the remaining entries. Watched writes lock per film only (never while fetching titles or episode lists), so concurrent `PUT /api/watched/{id}` presses on other titles never wait.

Answer:

```json
{"taken": 2, "older": 1}
```

### `GET /api/subtitles/{id}`

Returns the WebVTT (`text/vtt; charset=utf-8`) for an external subtitle track returned in a play answer. Requires the device token of the household that owns it.

```text
WEBVTT

00:00:01.000 --> 00:00:03.500
Example subtitle line.
```

The answer has a header `X-Couch-Timing`: `right` when these words were held against the file itself and are in time (moved or already right), `unchecked` when there was nothing to hold them against, so they may run ahead or behind.

Before returning the file, Couch first checks that its script (and common short words for sure Latin-script languages) matches the claimed language and that its last cue falls between 60% and 102% of the title's length (skipped when forced or when there is not enough text to judge). If that check fails, Couch remembers the subtitle as bad for that file, omits it from later play answers, and answers `422`:

```json
{"error": "wrong_subtitle"}
```

The app should then fetch the next candidate in the same language group.

An add-on of AIOStreams that could not get a subtitle sends a message in its place (one line that stands for hours, or nothing at all). Couch never shows that. When the message names the number of the subtitle, Couch gets it straight from the public list when one is set (`COUCH_SUBTITLE_LIST_URL`, off by default); without one, or when that fails too, it answers `422 wrong_subtitle`, and remembers nothing, so the next time it is tried again.

When the chosen file has embedded subtitles inside and the viewer's first subtitle language has only outside subtitles, Couch starts reading the file's subtitle timing index in the background as soon as the play is ready (and after `/choose` or `/reject`), reading only the container index over public addresses and public redirects (at most 8 MB and 10 seconds per file) and keeping the ruler in `couch.db` for 30 days (up to 300 files). On `GET /api/subtitles/{id}`, Couch waits at most 8 seconds for that ruler (forced subtitles and subtitles with fewer than 20 cues are never moved):

- **Fits after moving**: returns the moved WebVTT (`200`) and remembers the track as fitted (`is_synced: true` on subsequent play answers).
- **Already right**: returns the WebVTT as-is (`200`) and remembers the track as fitted.
- **No ruler, incomplete ruler, or not ready in time**: returns the WebVTT as-is (`200`).
- **Does not fit on a complete ruler**: remembers the track as not fitting (moves it to the bottom of its language on later play answers) and answers `422 {"error": "wrong_subtitle"}` so the app tries the next candidate in that language — **except** when this is the last untried candidate left in that language or 4 candidates of that language have already been tried automatically, in which case Couch returns `200` as-is.

- Validated and aligned subtitles are cached per household for 24 hours, so re-selecting a subtitle does not contact AIOStreams again.
- When AIOStreams rate-limits or temporarily refuses a subtitle fetch, Couch never marks the subtitle as wrong and answers `429 {"error": "too_many_requests"}` or `503 {"error": "not_ready"}` with a `Retry-After` header in seconds.

## Live TV

Live TV channels, official country lists and programme guides are refreshed only in the background (never while a page request waits) and held in memory per household. Hide Live TV when `has_live_tv` on `/api/profiles` and `/api/home` is `false`.

### `GET /api/live?profile=home&list=NL&kind=all&from=0&count=60`

Windowed Live TV lists (`can` includes `"lists"`).

- `list`: two uppercase letters (ISO country code or `ZZ` for the rest of the world), or `mine` (saved first, then most watched, each once; no `kinds`). Unknown or empty at this household falls back to the household's own country (`COUCH_COUNTRY`), or the first list present.
- `kind`: `all` (default; everything except `radio`, `events`, `nonstop`; when a list has none of those, `kind=all` answers with the first kind the list does have, falling back to `events` only when nothing else is there, and says so in `kind`), or one of `general`, `sport`, `movies`, `kids`, `news`, `documentary`, `music`, `regional`, `other`, `radio`, `events`, `nonstop`.
- Window (at most one of `from`, `at`, `number`; combining two returns `400`; `count` outside `1..=120` returns `400`):
  - `from` (default `0`) with `count` (1–120, default `60`).
  - `at=<channel id>`: window centered on that channel in the requested line (`found: {"id", "index"}`). Not found: `found: null` and window from `0`.
  - `number=<n>`: window centered on the channel with that number in this list (searched in `all`, then `radio`, then `nonstop`; `kind` becomes `"radio"` or `"nonstop"` when found there). Not found: `found: null` and window from `0`.
- `q`: up to 100 characters. Searches across everything (including `radio`, `events`, `nonstop`, and event `about`), own country first on ties, returning at most 12 channels in the legacy wrapper with the new card fields.

```json
{
  "clock": 1798515000120,
  "read_at": 1798514920012,
  "is_old": false,
  "list": "NL",
  "kind": "all",
  "lists": [
    {"list": "mine", "channels": 5},
    {"list": "NL", "channels": 1054},
    {"list": "BE", "channels": 176},
    {"list": "ZZ", "channels": 40}
  ],
  "kinds": [
    {"kind": "all", "channels": 559},
    {"kind": "general", "channels": 398}
  ],
  "saved": ["ch-0123456789abcdef"],
  "total": 559,
  "from": 0,
  "found": {"id": "ch-0123456789abcdef", "index": 10},
  "channels": [
    {
      "id": "ch-0123456789abcdef",
      "number": 11,
      "name": "Beacon 1",
      "country": "NL",
      "kind": "general",
      "logo": "live0123456789abcdef01234567.png",
      "picture": true,
      "sources": 2,
      "is_saved": true,
      "now": {
        "name": "A Made-up Show",
        "episode": "The Long Road",
        "start_at": 1798513200000,
        "end_at": 1798516800000
      },
      "next": {
        "name": "Another One",
        "episode": null,
        "start_at": 1798516800000,
        "end_at": 1798520400000
      },
      "starts_at": null,
      "about": null
    }
  ]
}
```

- `clock` is the time at the service when it answered (milliseconds): decide with this one what is on now, not with the device's own clock, which can be an hour wrong. `read_at` is when the list or guide was last read.
- `lists` lists `mine` (only when non-empty), the household's own country, other countries by channel count descending, and `ZZ` last. `kinds` puts `all` first, then the display order above, omitting empty kinds (empty for `mine`).
- `number` is `null` for events. `starts_at` and `about` (league or round) are set only for events, which have `now: null` and `next: null`.
- `picture` is `true` when a live screenshot can be fetched from `images + "live/" + id + "-s.jpg"` or `"-l.jpg"` (always `false` for adult channels, which also have no programmes).
- `logo` is a file name for `images + "channel/" + logo`, or `null`. It is the logo of the channel's official entry when there is one (see [docs/tv.md](tv.md)), otherwise the provider's. The provider's logos are fetched only for the device's own household; external redirects are checked against `COUCH_LOGO_HOSTS` without following redirects and over public IPs only.
- Official country lists, guides, and live pictures are configured via `COUCH_TV_GUIDES` (see [docs/tv.md](tv.md)). Without it, Couch works without official numbers, official guides, or live pictures. Channels without an official guide fall back to AIOStreams' guide (up to 300 channels per household: saved and most watched first, then manually numbered channels, then own country by number; respecting `COUCH_GUIDE_CLOCK`).
- `saved` and `most_watched` are kept per profile in `keep.db`; channels absent from the current list are omitted from responses without deleting them.
- **Older pages (`GET /api/live` without `list`)**: returns the legacy response (`read_at`, `is_old`, `countries`, `kinds`, `saved`, `most_watched`, `channels`) from the same in-memory index, with saved and most watched channels plus at most 600 of the own country (or requested `country`), and only the 9 legacy kinds (no `radio`, `events`, `nonstop`).

### `GET /img/{key}/live/{channel id}-s.jpg` and `-l.jpg`

Live screenshot of what is airing now on `{channel id}` (small `-s.jpg` or large `-l.jpg`; add `?t=<number>` to say of which moment: the same number gives the same picture from the browser's own cache). Responds with `image/jpeg` and `Cache-Control: private, max-age=10` (`max-age=60` with `?t=`), or `404` when unavailable, adult, not in the device's household, or invalid. Cached in memory only (fresh 10 s, up to 96 pictures, stale fallback up to 60 s when upstream is slow or away, 404 remembered 60 s, singleflight coalesced, max 8 concurrent upstream fetches, max 1 MB, JPEG magic bytes checked, no redirects, HTTPS and public `hosts` only).

### `PUT` and `DELETE /api/live/{id}/saved?profile=home`

Saves (`PUT`) or unsaves (`DELETE`) a Live TV channel for this profile in `keep.db`.

```json
{"id": "ch-0123456789abcdef", "is_saved": true}
```

### `PUT /api/live/{id}/watched?profile=home`

Counts a Live TV channel toward `most_watched` for this profile in `keep.db`. Call this only after a minute of moving picture (opening `/play` no longer counts).

```json
{"id": "ch-0123456789abcdef", "watched": true}
```

### `POST /api/live/{id}/play?profile=home`

Resolves a playable stream for a Live TV channel, automatically skipping unsafe, disallowed (`COUCH_STREAM_HOSTS`), or failing sources. Does not count toward `most_watched` (call `PUT /api/live/{id}/watched` after a minute of playback).

A stream address on a machine at home is refused unless `COUCH_STREAM_HOSTS` names that machine. When `COUCH_STREAM_HOSTS` is set (comma-separated host names, or IPv4 addresses at home), every film, download (`keep`), next version (`/next`), and live channel stream address on any other host is refused as a non-working source and counted in at most one summary log line per household and hour (never logging any address).

A channel can have several lines: one or more `sources`, and each source one or more ways to it (`way`, playlists only when there are any). The first call names the first line.

Body (all optional):

```json
{"tried": [{"source": 0, "way": 0}], "is_empty": true, "source": 0}
```

- `tried`: the lines that gave nothing since the channel was opened, oldest first (at most 100). The answer names one that is not among them; `503 not_ready` means that nothing is left.
- `is_empty`: the last of `tried` had no picture at all. Providers do not refuse such a line: it is a playlist that is already finished, with a few seconds of black. For three hours it then only comes when nothing else is left.
- `source`: where to begin, for pages that only know sources.

Answer:

```json
{
  "id": "ch-0123456789abcdef",
  "name": "Harbour Sport 1",
  "stream": "https://cdn.example/live/harbour1.m3u8",
  "source": 0,
  "sources": 2,
  "way": 0
}
```

If playback fails in the app, add this `source` and `way` to `tried` and call again.

## Diary

### `POST /api/diary`

Sends app diagnostics, playback events and user-triggered "Something is wrong" reports to the server's local diary (`diary.db`). Requires `Authorization: Bearer <token>` (without a valid token answers `401 unknown_device`).

Limits per device: at most 60 KB per request body, 100 entries per call, 30 calls a minute, and 5 MB a day. Payloads over the limit, excess entries, malformed bodies, or writes when the queue or database is unavailable are dropped and counted, and still answer `200 {"ok": true, "trouble": null}` so the viewer never sees an error.

Unknown entry kinds, unknown `play.event` / `slow.what` values, and unknown fields are left out. Texts are cut at 500 characters, `stack` at 3000 characters, and `trouble.words` at 300 characters. Because a TV clock can be wrong, Couch keeps the server receive time alongside `at` and records the difference. Resent entries with the same device, `at`, `kind` and body are stored and counted once (entries without `at` are always stored).

```json
{
  "app": {
    "build": "ab12cd",
    "view": "tv",
    "player": "avplay",
    "system": "Tizen 4.0",
    "model": "UE49...",
    "browser": "Chromium 56",
    "screen": "1920x1080",
    "motion": "light"
  },
  "entries": [
    {"at": 1796000000000, "kind": "step", "what": "open", "screen": "title", "id": "movie-1"},
    {"at": 1796000001000, "kind": "error", "message": "...", "stack": "...", "screen": "home"},
    {"at": 1796000002000, "kind": "call", "route": "/api/home", "status": 503, "ms": 812, "error": "not_ready"},
    {"at": 1796000003000, "kind": "play", "play": "<play id>", "event": "first_picture", "ms": 2310, "code": "...", "file": "<file id>"},
    {"at": 1796000004000, "kind": "slow", "what": "start", "ms": 1900},
    {"at": 1796000005000, "kind": "crash", "message": "...", "stack": "..."}
  ],
  "trouble": {
    "screen": "player",
    "words": "optional, at most 300 characters"
  }
}
```

- `entries[].kind`: `step`, `error`, `call`, `play`, `slow`, or `crash`.
- `play.event`: `first_picture`, `stall`, `resumed`, `file_failed`, or `ended`. `ended` says in `code` why: `eof` (it played to
  its end), `back` (the viewer left), `fetching_back` (the viewer left while it was still being fetched) or `error`.
- `slow.what`: `start`, `screen`, or `key`.
- `trouble`: present only when a person pressed "Something is wrong".

Answer:

```json
{"ok": true, "trouble": "T-12"}
```

`trouble` is the short trouble id (`"T-12"`) when `trouble` was submitted and accepted, or `null` otherwise. `null` after a press means that it was not written down (too many in an hour, or the logbook is busy): keep it and send it again later, and do not say that it was sent.

The diary keeps request/upstream summaries, play telemetry, crashes, panics, outages and trouble trails locally in `diary.db` (mode 600) for at most 90 days and at most 200 MB (oldest first out), never stores codes, tokens, passwords, stream addresses, file names, IP addresses or search query words, deletes a device's or household's entries when the owner removes that device or household (signing out keeps them), and never sends anything off the server. Set `COUCH_DIARY=off` to turn it off.

Play ids (`entries[].play`) are validated to match a Couch play or channel id and belong to the calling household; troubles are scoped per household (same error in two households creates two separate troubles). Apps should clear any locally queued diary storage (`localStorage['couch-diary']`) on `401 unknown_device` before connecting to another household.

#### Scrubber patterns (`POST /api/diary` / `diary.js`)

The service does the cleaning, before anything is written down. An app may leave out web addresses, keys and household codes itself before sending, but the service never counts on it.

Free-form text is cleaned in one pass per line (after stripping terminal controls, `U+2028`/`U+2029`, BiDi marks/overrides/isolates, zero-width characters, and registered runtime secrets):

| Pattern | What it matches | Replacement |
|---|---|---|
| Control / invisible chars | C0/DEL/C1 controls (`\n`/`\t` kept in stack traces), `U+2028`/`U+2029`, BiDi (`U+061C`, `U+200E`–`U+200F`, `U+202A`–`U+202E`, `U+2066`–`U+2069`), zero-width (`U+00AD`, `U+034F`, `U+200B`–`U+200D`, `U+2060`–`U+2064`, `U+FEFF`) | stripped (or space for line breaks in single-line fields) |
| Runtime secrets | Registered secrets (`>= 6` chars, case-insensitive + URL-encoded, FIFO max 256 dropping oldest): TMDB token, the TMDB key a household has in AIOStreams, household users/passwords (including runtime `keep.password`), AIOStreams session tokens | `[redacted]` |
| Markdown link | `[label](target)` where `target` is a URL, `//...`, `/...`, `mailto:`, `javascript:`, `data:`, or `host/path` | `[url]` |
| HTML / angle markup | `<tag ...>`, `</tag>`, `<!...>`, `<?...>` (not preceded by identifier char; excludes `<anonymous>` and `<id>`), and `<scheme://...>` / `<mailto:...>` | `[markup]` (or `[url]` for scheme autolinks) |
| URLs | `http://`, `https://`, `ws://`, `wss://`, `rtsp://`, `file://` anywhere (including after `=`, `(`, `"`, `'`), plus protocol-relative `//host.tld/...` (not `// comment`) | `script.js:line:col` for JS stack frames, else `[url]` |
| Image key paths | `/img/...` anywhere (including `src=/img/...`) | `/img/[key]` |
| API query strings | `/api/<path>?<query>` anywhere | `/api/<path>?[redacted]` |
| Bearer header | `Bearer <value>` (case-insensitive) | `Bearer [redacted]` |
| Sensitive key-value | `apikey`, `api_key`, `token`, `password`, `passwd`, `pw`, `secret`, `auth`, `authorization` with `=` or `:` (quoted or unquoted, including JSON); `q=<val>`; `code=`/`code:`/`"code":` (including 4+4 `K7RM 4WQ9`), leaving short numeric status codes (`<= 4` digits) and error constants (`MEDIA_ERR_*`) intact | `<key><sep>[redacted]` (preserving quotes) |
| Household codes | Standalone 8-char or 4+4 (`-` or space) from 31-char `CODE_LETTERS` (`23456789ABCDEFGHJKMNPQRSTUVWXYZ`, case-insensitive when containing a digit, or all-uppercase) | `[code]` |
| Secret tokens | JWT (`eyJ...` 3 dot-separated segments, `>= 24` chars), `>= 32`-char hex, or `>= 32`-char high-entropy base64url/alnum (digit + letter, and mixed-case or no `_` or `=` padding) | `[token]` |
| IP addresses | IPv4 (`1.2.3.4`, `1.2.3.4:port`, `err@1.2.3.4`, not preceded by letter/digit/`.`) and IPv6 (`2001:db8::1`, `[::1]:8080`, `ip=2001:db8::1`, `fe80::1%eth0`, preserving trailing `.`) | `[ip]` |
| Media filenames | `.mkv`, `.mp4`, `.m4v`, `.avi`, `.mov`, `.ts`, `.m2ts`, `.webm`, `.flv`, `.wmv`, `.mpg`, `.mpeg`, `.m3u8`, `.mpd`, `.srt`, `.vtt`, `.ass`, `.ssa`, `.sub`, `.idx`, `.nfo` at boundary (including spaces, parentheses like `My Film (2024).mkv`, paths, and trailing sentence `.`) | `[file]` |

## Packaged apps (CORS)

CORS is off by default: no `Access-Control-*` headers are sent unless origins are configured in `COUCH_CORS_ORIGINS` (comma-separated, e.g. `https://localhost,capacitor://localhost,tizen`; `*`, `null`, and `file://` are refused at startup).

Packaged Samsung TV (Tizen) apps send `Origin: null` or `Origin: file://`, depending on the model. Use the keyword `tizen` in `COUCH_CORS_ORIGINS` (**off by default**): Couch then answers `Access-Control-Allow-Origin` with that same origin only when `Origin` is `null` or `file://`, `User-Agent` contains `Tizen`, and no `http://`/`https://` `Referer` header is present. A sandboxed frame on a website in an ordinary browser gets no CORS headers (and `403` on preflight). Note: some models give their apps the same `User-Agent` as the TV's own browser, so a sandboxed web page in that browser that sends `Origin: null` without a `Referer` cannot be told apart from the packaged app; keep `tizen` off unless you run the packaged Samsung app (tokens stay in `Authorization: Bearer` headers and cookies are never used, so a web page without a device token still gains no authenticated access).

The page's own files (`/lang/*.json`, `/version.json` and the fonts) come from the web server in front, not from Couch. A packaged app may read those only when that server sends `Access-Control-Allow-Origin: *` with them; without it the app opens, but speaks English.

When `COUCH_CORS_ORIGINS` is set:

- Applies to `/api/*` and `/img/*`, with `Vary: Origin` (and `Vary: User-Agent` when `tizen` is enabled).
- Preflight `OPTIONS` requests on `/api/*` from an allowed origin answer `204` allowing `GET, POST, PUT, DELETE, OPTIONS` and headers `Authorization, Content-Type`. Unknown origins answer `403` without CORS headers.
- Device tokens stay in the `Authorization: Bearer <token>` header; cookies and `Access-Control-Allow-Credentials` are never used.
- `Access-Control-Expose-Headers: Retry-After` is set on `/api/*` so apps can read wait times on `429` and `503`.
