<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/site/assets/couch.svg">
    <img src="docs/pictures/couch-black.svg" width="280" alt="Couch">
  </picture>
</p>

Couch is a self-hosted front end for [AIOStreams](https://github.com/Viren070/AIOStreams). It gives a household one simple place to choose and watch something, on the TV, a laptop or a phone.

![Home on a television](docs/pictures/tv.jpg)

<p>
  <img src="docs/pictures/laptop.jpg" width="62%" alt="A series on a laptop">
  <img src="docs/pictures/phone-home.jpg" width="18%" alt="Home on a phone">
  <img src="docs/pictures/phone-title.jpg" width="18%" alt="A film on a phone">
</p>

## Features

- Its own layout for a remote, a mouse and a thumb, in 20 languages
- A Home for every person, with suggestions from [rules you can read and change](service/recommender.toml)
- Picks a version the device can play, and tries another when one fails
- Moves subtitles that run early or late back in step
- Goes on where you stopped, also on another device

## How it is built

- [`service/`](service): Rust and SQLite. Talks to AIOStreams, makes the suggestions and serves the API.
- [`web/`](web): plain HTML, CSS and JavaScript modules, without a framework. A separate build covers TVs from 2018.
- [`apps/`](apps): an Android app in Kotlin for phones and TVs, and a small Samsung TV app that has not been on a real TV yet.
- More than 1,300 automated tests, and CI for the service, the page and the Android app.

[docs/develop.md](docs/develop.md) explains how the parts fit together.

## Quick start

Look around without a server:

```sh
python3 -m http.server 8080 --directory web/site --bind 127.0.0.1
```

Then open `http://127.0.0.1:8080/?demo=1`.

To run it for real you need Docker and your own AIOStreams. Couch uses the TMDB key in there, or a free one of its own. [docs/install.md](docs/install.md) goes through the settings, and [docs/apps.md](docs/apps.md) covers the apps.

## Disclaimer

Couch hosts and supplies no media, and comes without sources. You are responsible for having the rights to what you watch with it. It is not affiliated with AIOStreams or any [service it uses](docs/sources.md), and comes without warranty.

Couch was built with heavy AI assistance.

## Licence

[MIT](LICENSE), by [Mees Kroes](https://github.com/mees-kroes). What others made keeps [its own licence](docs/sources.md#what-others-made).
