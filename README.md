# Mediabot

Mediabot is a CLI for planning movie and TV paths with TMDB metadata. It reads path strings, not media files. It never lists directories or moves, probes, or renames anything. Only the optional metadata cache is written to disk.

## Install on Linux

Releases target **Linux x86-64 with glibc 2.35 or newer** (Ubuntu 22.04 baseline; not Alpine/musl). No Rust installation or TMDB token is needed to install or run `mediabot --help`.

To install the latest published version, run this from an empty download directory:

```sh
repo=ZachJW34/mediabot
base="https://github.com/$repo/releases/latest/download"

curl -fLO "$base/mediabot-linux-x86_64.tar.gz" &&
  curl -fLO "$base/SHA256SUMS" &&
  sha256sum -c SHA256SUMS &&
  tar -xzf mediabot-linux-x86_64.tar.gz &&
  install -Dm755 mediabot "$HOME/.local/bin/mediabot"
```

Run `"$HOME/.local/bin/mediabot" --help`, or add `~/.local/bin` to your `PATH`.
For a reproducible install, pick a tag from [GitHub Releases](https://github.com/ZachJW34/mediabot/releases) and use `releases/download/<tag>` in place of `releases/latest/download`.

## Build from source

With Rust 1.88 or later:

```sh
cargo build --release --locked
./target/release/mediabot plan --help
```

## Usage

For live lookups, set your own [TMDB API Read Access Token](https://developer.themoviedb.org/docs/authentication-application) as `TMDB_READ_TOKEN` in your environment. Don’t put the token in a command argument, binary, or Git history. If you keep it in a local `.env` as `export TMDB_READ_TOKEN='…'`, source that file in your shell before running Mediabot; the CLI does not load it automatically.

```sh
mediabot plan -- 'Arrival (2016).mkv' 'TV/Severance (2022)/Season 01/S01E02.mkv'

mediabot plan --type movie --title 'Arrival' --year 2016 -- 'untitled.mkv'

printf '%s\n' '["Arrival (2016).mkv"]' | mediabot plan --stdin-json --offline
```

Use the binary path from the build step if `mediabot` is not on your `PATH`. Inputs don't need to exist; use your platform's path syntax. Hints (`--type`, `--title`, `--year`, `--season`, `--tmdb-id`) apply to the whole invocation. A TMDB ID requires an explicit `--type`; for TV it identifies the show, so the path still needs an episode number and a season from the filename, folder, or hint.

## Output

`plan` writes one JSON document to stdout with `schema_version: 1` and an `items` array in input order. Each row contains its source path, a relative destination or `null`, resolved metadata when available, and issues and ranked candidates explaining the decision. Scores are heuristics, not confidence percentages. Typed-ID and batch-consensus matches have no heuristic score. Operational warnings and invocation errors go to stderr.

Resolved `metadata.poster_url` links to the TMDB movie or show poster. For TV, it’s repeated per episode, and `metadata.episode_still_url` links to that episode’s own still. Missing artwork is `null`; callers can fall back to the show poster. Mediabot builds these URLs from its existing metadata responses, including cached responses. It never fetches images, nor does artwork affect matching.

| Exit code | Meaning |
|---|---|
| `0` | All rows have usable proposals. |
| `1` | At least one row has no proposal. Read the JSON even on this exit code. |
| `2` | The invocation was invalid or the report could not be produced. |

`--movie-template` and `--tv-template` customize relative paths:

```text
Movies/{title} ({year})/{title} ({year}).{ext}
TV/{show} ({year})/Season {season:02}/{show} - S{season:02}E{episode:02}.{ext}
```

Both templates support `{tmdb_id}` (the movie or show ID); TV also supports `{episode_title}`. Numeric fields support optional zero-padding. A missing value or a destination shared by two inputs withholds the path rather than inventing a value or suffix. Existing files and directories aren't checked.

## Cache and matching limits

- `--offline` reads existing cache entries without a token and warns on stale entries. `--cache-dir` overrides the default OS cache directory under `mediabot`; `--no-cache` disables disk access to the cache entirely. Cached responses are considered fresh for seven days online.
- Matching favors precision. A movie normally needs a title and year; a TV file needs a single episode in TMDB's standard season order. Ambiguous results, truncated searches, and metadata failures are not treated as matches. For a known title that won't resolve, retry with a typed `--tmdb-id`.
- If a release uses separate seasons while TMDB's default order combines them, try `--split-seasons`. This uses TMDB's TV (Seasons) episode groups, preserves their season/episode numbers in the output path, and withholds matches where the groups disagree or the episode title conflicts.
- Filenames like `Title - 02 [1080p].mkv` and `Title - 02v2 [1080p].mkv` can be treated as season-relative only with `--season` or an explicit season folder. The `v2` is a release revision, not part of the episode number. For example, `mediabot plan --type tv --tmdb-id 62745 --season 3 -- 'DanMachi III - 02v2 [BD 1080p].mkv'` plans episode 2 of season 3. Mediabot does not infer the season from `III`.
- Multi-episode files, date-based and absolute episode numbering, other alternate orders, extras, external audio, and disc layouts aren't supported. A valid episode number does not prove that your release uses TMDB's ordering.

## External subtitles

Pass `.srt`, `.ass`, or `.vtt` files alongside their videos in the same invocation. A subtitle links to a video in the same source folder with the exact basename or a basename plus a recognized language tag and/or flags such as `forced` or `sdh`. For example, `Show.S01E02.en.sdh.srt` follows `Show.S01E02.mkv` to `Show - S01E02.en.sdh.srt`.

```sh
mediabot plan -- 'Show.S01E02.mkv' 'Show.S01E02.en.sdh.srt'
```

Subtitle rows use `sidecar_of` to identify the source video when the pairing is unique. They make no metadata requests and have no independent metadata or matching score. Missing or ambiguous companion videos, withheld video proposals, and destination collisions also withhold the affected subtitle proposals. Use `{ext}` at the end of custom video templates for conventional media-server naming.

## Development

Run `cargo fetch --locked` once to fetch dependencies, then `cargo test --locked --offline`. Tests use hand-authored TMDB response fixtures and do not contact TMDB by default. With a token set, you can opt in to a real request using `cargo test --locked live_tmdb_smoke -- --ignored`. The [MVP plan](docs/mvp-plan.md) describes the matching and formatting rules.

Keep filename regressions in [`tests/fixtures/naming.json`](tests/fixtures/naming.json). Each case records the original path, an optional `season` hint, and the expected coordinates, issue code, or `no_episode`. Add `episode_title` to check the extracted title as well. The parser tests also generate combinations of marker styles, release revisions, and tags, and check that episode ranges never become single-episode matches. Run them with `cargo test --locked --offline parse::tests`.

See [Releasing](docs/releasing.md) for local packaging, GitHub Releases, and the publication checklist. The source code is [MIT licensed](LICENSE).

## Credits

Metadata is provided by [TMDB](https://www.themoviedb.org). **This product uses the TMDB API but is not endorsed or certified by TMDB.** See [Credits](CREDITS.md) or run `mediabot credits`.

[<img src="assets/tmdb-logo.svg" width="92" alt="The Movie Database (TMDB)">](https://www.themoviedb.org)
# mediabot
