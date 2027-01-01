# Recommender v1

All weights, thresholds, caps, and retention periods live in `recommender.toml` and can be overridden with `COUCH_RECOMMENDER=/path`.

## Decisions

- A film watched for 2% can still be chosen as a suggested hero because titles watched under 5% do not count as started.
- Saved titles have weight 0 in v1 because they only feed the content match planned for v2.
- Films that are only in the cinema stay hidden (`cinema_only = "hide"`).
- There is no age filter in v1.
- The 0.25 recency floor applies to the final seed weight, not to the decay factor.
- After two failed plays and 180 days, a title still counts at x0.6.
- A half-watched episode in Continue watching uses the same 20-85% sweet-spot band as a film.
- There is no "choose 3 titles" card, no session summary, and no daily score archive in v1.
- Film and series rows that run short are filled with the best rated titles of the profile's genres that at least 1500 people voted for, so series that almost nobody has heard of stay out.
- Genre shelves and thematic TMDB Discover shelves (`new`, `genre-<g>`, `from_country`, `short_films`, `short_series`, `true_story`, `classics`) are enabled and pass through the same recommender page builder (same watched/disliked/failed-play/cinema-only, collection, director, and page-dedupe filters; 8-title minimum; no 0.35 score gate; stronger daily shuffle). Each profile gets two liked broad genres (fallback `comedy` and `crime`) and two untried broad genres rotating every few days; horror is only ever shown to someone who watched horror.
- `short_films` (60 to 95 minutes) keeps animation out of the first half of the row so family cartoons do not crowd out live-action films.
- The page shows up to 18 rows after Continue watching in fixed order, with a second `because-*` row from 4 counting titles and a third from 8.
- Profiles with fewer than 20 known titles see `which_liked` (15 widely voted, maximally spread titles including 3 from country C in its main language; movies and series alternating; at most 2 per main genre, 2 per decade, 1 per collection, 1 per director; 6-title minimum; shown right after `for_you` below 5 counting titles and after `new` otherwise). Titles shown 3 days without a tick cool down for 60 days; 14 shown days without any tick hide the row for 90 days. Ticks (`elsewhere: true`) live only in `keep.db`, count with full seed weight (null episodes on a series count as watched far; explicit episode counts follow the normal episode bands), keep the ticked card in `which_liked` until the next day or a full rebuild, and never enter history, Continue watching, Play or next-episode logic.
- Weekly country charts (`top10`, key `top_in_country`) are lists rather than suggestions: watched titles stay in `top10`, it neither removes titles from nor loses titles to other rows, and disliked or not-out-at-home titles are left out (8-title minimum).
- TV's joined TMDB genre "Sci-Fi & Fantasy" (10765) is split into `fantasy` or `sci-fi` using exact lowercase TMDB keywords fetched with series details (keeping both when keywords point to both or neither; Discover hits without keywords keep both). Legacy stored 10765 series without `has_genre_keywords` backfill in the background.
