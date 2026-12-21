# respot

A terminal UI for the [go-librespot](https://github.com/devgianlu/go-librespot)
daemon: browse your Spotify library like in lynx, see what is playing with its
cover, and control playback — all through the daemon's HTTP API.

```
 ♫ respot  tron · computer                                                ● live
 ██████████  ▶ Close My Eyes ♥
 ██████████  Leonid Vorobyev & Friends · Summer Sessions (2019)
 ██████████  from Liked Songs
 ██████████  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━──────────────────────── 1:12 / 3:20
 ██████████  vol 60%   s ⤮ shuffle   r ⟳ off   vorbis 320 kbps
 ────────────────────────────────────────────────────────────────────────────────
 Start › Playlists › Cool                                                     123
     1 Tell Me — Pages                                                   ♥ 3:52
 ▶   2 Close My Eyes — Leonid Vorobyev & Friends                         ♥ 3:20
     3 Keep on Running — Byrne & Barnes                                    3:17
 ↑↓ move  → open  ← back  ⏎ play  space pause  ⇧←→ seek  / filter  ? help  q quit
```

## Install

Requires Go 1.24.2 or newer and a running go-librespot daemon with its API
server enabled.

```sh
go install github.com/isnogudus/respot@latest
respot                                   # uses http://localhost:3678
respot -addr http://raspberrypi.local:3678
LIBRESPOT_ADDR=http://raspberrypi.local:3678 respot
respot -version                          # which release, or which commit
```

`@latest` installs the newest release; a version such as `@v0.1.0` pins one.
The [releases](https://github.com/isnogudus/respot/releases) list what each
one brought and which go-librespot it needs.

The daemon's API has no authentication. To control a daemon on another
machine, prefer an SSH tunnel over exposing its port:

```sh
ssh -N -L 3678:127.0.0.1:3678 pi@raspberrypi.local
```

## The Rust version plays by itself

The Rust port on this branch needs no daemon: started without `-addr` it is
its own Spotify Connect device, built on
[librespot](https://github.com/librespot-org/librespot).

```sh
cargo install --locked --path .
respot
```

- The first start opens Spotify's login in the browser (`-no-browser` only
  shows the address). The credentials are kept in `~/.config/respot`,
  downloaded audio in the cache folder, at most 1 GB.
- The device is called `respot`; `-name` changes that.
- Quitting respot stops the music and takes the device off Spotify Connect.
- `-addr URL` or `LIBRESPOT_ADDR` steers a go-librespot daemon as before.
- `RESPOT_LOG=file` writes the player's log, `RESPOT_LOG_LEVEL=debug` more
  of it.
- On macOS the media keys, headphone buttons and the Now Playing widget
  control it and show the track with its cover.
- When tracks fail to load one after the other, as they all do while Spotify
  throttles an account, the next one waits: 1 s after the second failure,
  doubling up to 16 s. respot says so on its message line.
- A connection that leaves a request for an audio key unanswered is replaced
  at once, and what played is taken up again where it stood. The same happens
  after any other loss of the connection, for up to ten minutes.
- `third_party/librespot-connect` is librespot-connect 0.8.0 with a few
  additions, see its README. `--locked` matters: librespot 0.8.0 does not build with
  the newest release of one of its build dependencies.

## Browsing

The player sits on top, below it a page you browse with the arrow keys:

```
Start
├─ ♪ Now playing · <what plays now>
├─ ♥ Liked Songs
├─ ≡ Playlists      ← your Spotify folders are folders here too
├─ ◎ Albums         ← saved albums
└─ ☺ Artists        ← followed artists
```

- **↑ / ↓** move, **→** opens the row, **←** goes back to where you were.
- **Enter** plays the row: a playlist, album or artist from its start, a track
  within the page's list.
- **→ on a track** opens its actions: play, queue, add to or remove from Liked
  Songs, add to a playlist, remove it from your playlist, go to its album or
  artist. Adding a track a playlist already holds asks first, and so does
  removing one.
- **N** creates a playlist, at the top of your library like in Spotify.
- **x on a playlist** deletes it, or for someone else's playlist removes it
  from your library, after asking. Like in Spotify, a deleted playlist stays
  for its followers and can be restored.
- **/** filters any page.
- A track playing from your queue says so, and what plays on after it:
  `from the queue (Discover Weekly), then Liked Songs`. Where it was queued
  from shows for tracks queued in respot.
- **S** searches Spotify: the best tracks, artists, albums and playlists
  first, each with a row listing all of them, which loads more as you
  scroll. Enter plays a track or a whole album or playlist, **→** opens one.
  The daemon searches only with `search.enabled: true` in its config.
- **F** filters a track list by a playlist: without the tracks in it, or only
  those also in it, as a page of its own — `Liked Songs › − Cool` lists your
  liked tracks that Cool lacks. Filters chain, **←** takes one back, and **F**
  on a filtered list adds all it shows to a playlist or queues them. Tracks are
  compared by their Spotify uri, so the same recording from another album
  counts as another track. Enter plays what the filter shows from the selected
  track, in order or shuffled (**s**), and Now playing lists it again. What
  you change in respot carries over while it plays: a track you add to Cool
  leaves the list, and the playing one plays to its end.

The album cover is drawn as the real image in iTerm2 (its inline image
protocol) and in Ghostty and kitty (the kitty graphics protocol's Unicode
placeholders), and in coloured half blocks (`▀`) elsewhere and inside tmux.
`-cover auto|iterm2|kitty|blocks|off` overrides the choice, `i` hides it,
and it hides by itself in windows smaller than 60 × 20.

## Keys

| Key                | Action                                         |
|--------------------|------------------------------------------------|
| `↑` `↓` / `j` `k`  | move (`pgup` `pgdn` `g` `G` too)               |
| `→` / `l`          | open; on a track: its actions                  |
| `←` / `h`          | back                                           |
| `enter`            | play the row                                   |
| `/`                | filter the page; `enter` keeps it, `esc` clears it |
| `S`                | search Spotify                                 |
| `m`                | start page                                     |
| `c`                | now playing, on the playing track (and follow it again) |
| `space`            | play / pause                                   |
| `n` / `p`          | next / previous track                          |
| `shift+←` / `shift+→` | seek ±10 s                                  |
| `+` / `-`          | volume ±5 %                                    |
| `s`                | shuffle ⤮ / play in order →                    |
| `r`                | cycle repeat: off → all → track                |
| `f`                | add the selected (or playing) track to Liked Songs, or remove it when liked (♥) |
| `A`                | add the selected (or playing) track to Liked Songs or a playlist |
| `e`                | add the selected track to the queue            |
| `x`                | remove the selected track from your playlist, or delete the selected playlist (asks first) |
| `N`                | create a playlist                              |
| `F`                | filter the track list by a playlist; on a filtered one also add or queue all it shows |
| `o` / `a`          | play / queue a Spotify URI or open.spotify.com link |
| `ctrl+r`           | reload the library                             |
| `i`                | show / hide the album cover                    |
| `?`                | help                                           |
| `q`                | quit                                           |

## Daemon requirements

respot talks only to go-librespot's HTTP API and uses what the daemon offers;
parts the daemon lacks show a hint and everything else keeps working.

Track lists need metadata caching in the daemon's `config.yml`:

```yaml
metadata:
  enabled: true
```

Some features need daemon endpoints that newer go-librespot releases added:

| Feature | Needs | Available in |
|---|---|---|
| Player, controls, now playing list, cover | — | any recent release |
| Playlists page | `GET /library/playlists` | 0.10.3 ([#402](https://github.com/devgianlu/go-librespot/pull/402)) |
| Go to album / artist | `album_uri`, `artist_uris` on tracks | 0.10.3 ([#404](https://github.com/devgianlu/go-librespot/pull/404)) |
| Liked Songs hearts, `f`, adding to playlists | `/library/liked`, `/library/playlists/add_tracks` | 0.10.3 ([#403](https://github.com/devgianlu/go-librespot/pull/403)) |
| Removing from playlists, asking before duplicates | `/library/playlists/remove_track`, `/library/playlists/contains` | 0.10.4 ([#411](https://github.com/devgianlu/go-librespot/pull/411)) |
| Albums and Artists pages | `/library/albums`, `/library/artists` | 0.10.6 ([#405](https://github.com/devgianlu/go-librespot/pull/405)) |
| Creating and deleting playlists | `/library/playlists/create`, `/library/playlists/remove` | `master` ([#450](https://github.com/devgianlu/go-librespot/pull/450)), not released yet |
| Playing a filtered list with Enter | `/player/play` with `uris`, `/player/update_list` | pull request [#454](https://github.com/devgianlu/go-librespot/pull/454), not merged yet |
| Search, `S` | `/search/*`, with `search.enabled: true` in the daemon's config | `master` ([#442](https://github.com/devgianlu/go-librespot/pull/442)), not released yet |

Prefer 0.10.7 or newer. Before it, respot cannot find the playing track in
its list when Spotify plays it under another uri, as it does for tracks
relinked to a version available in your country
([#448](https://github.com/devgianlu/go-librespot/pull/448)), and on macOS
playback can turn distorted after a few track changes until the daemon
restarts ([#447](https://github.com/devgianlu/go-librespot/pull/447)).

## License

MIT, see [LICENSE](LICENSE).
