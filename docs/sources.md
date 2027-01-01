# Where the data comes from

Couch asks these services for details about films and series. All of them are for personal, non-commercial use here. Anyone who runs Couch uses them under their own account or address and has to keep to their terms.

- **TMDB** ([terms](https://www.themoviedb.org/api-terms-of-use)): details and artwork. This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB. What comes from TMDB is kept for at most 6 months, and none of it goes to an AI or ML model.
- **IMDb** ([terms](https://help.imdb.com/article/imdb/general-information/can-i-use-imdb-data-in-my-software/G5JTRESSHJBBHTGX)): ratings, from its dataset for non-commercial use. Information courtesy of IMDb (https://www.imdb.com). Used with permission.
- **JustWatch**: where a title can be watched, through TMDB.
- **IntroDB** ([open data](https://api.introdb.app/open-data)): the times of intros, recaps and credits. Contains data from IntroDB (introdb.app), available under the [ODbL](https://opendatacommons.org/licenses/odbl/1-0/). The whole list is fetched once a day, so nobody outside learns what you watch. `COUCH_INTROS_URL=` in `.env` turns it off.

These three are off. Couch asks them nothing until you put the line in `.env` and run `docker compose up -d`. Read their terms first: whether you may use them this way is up to you.

- **YouTube** ([terms](https://www.youtube.com/t/terms)): trailers, in YouTube's own player, straight from YouTube to the device. `COUCH_TRAILERS=on` turns them on. On a TV a trailer then also starts by itself, without sound and behind the title, and everybody can turn that off in their own settings.
- **Netflix**: a row with the weekly Top 10 of your country, from a list on netflix.com. `COUCH_CHART_URL=https://www.netflix.com/tudum/top10/data/all-weeks-countries.tsv` turns it on.
- **OpenSubtitles**: a second place to look when AIOStreams cannot fetch a subtitle, by the IMDb number of that one film or episode. `COUCH_SUBTITLE_LIST_URL=https://opensubtitles-v3.strem.io/subtitles` turns it on.

The credits that TMDB, IMDb, JustWatch and IntroDB ask for are also in the app, under About.

Couch is not affiliated with or endorsed by any of these services, AIOStreams, Google or Samsung. Their names and logos belong to them.

## What others made

Couch itself is under the [MIT licence](../LICENSE). These parts keep their own:

- [service/THIRD_PARTY.txt](../service/THIRD_PARTY.txt): the libraries in the service.
- [apps/THIRD_PARTY_LICENSES.md](../apps/THIRD_PARTY_LICENSES.md): the apps, the fonts and the build tools.
- [web/site/vendor/hls.LICENSE](../web/site/vendor/hls.LICENSE): hls.js (Apache-2.0), for live channels in browsers that cannot read a playlist themselves.
- [web/site/art/CREDITS.md](../web/site/art/CREDITS.md): the pictures of the built-in sample, also those in the screenshots.

- [apps/tizen/fonts/OFL.txt](../apps/tizen/fonts/OFL.txt) and [web/site/assets/fonts/OFL.txt](../web/site/assets/fonts/OFL.txt): the Figtree font (SIL OFL 1.1).

The logo, the icons and the animal faces were drawn for Couch. The TMDB logo belongs to TMDB.
