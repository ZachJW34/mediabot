# Mediabot MVP: a CLI media path planner

`mediabot plan` takes path strings and returns one JSON result per input. It proposes a destination only when it can identify a TMDB movie or a specific TV episode with enough evidence. It never opens, scans, moves, or renames media files. The metadata cache is the only thing it writes; `--no-cache` disables that too.

Support **movies and single TV episodes in TMDB’s standard season/episode order** and external subtitle sidecars supplied in the same batch. Leave multi-episode files, date-based and absolute numbering, alternate episode orders, extras, external audio, and disc layouts out of v1. Detect common forms of these inputs and report `unsupported`, rather than treating them as movies or taking the first episode. No GUI, LLM, background service, or opportunistic matching mode.

A path-only tool cannot tell whether a file contains what its name says, whether a destination already exists, or whether a release uses a different numbering scheme.

## Research and decisions

| Finding | MVP decision |
|---|---|
| [Hunch 2.0.2](https://docs.rs/hunch/2.0.2/hunch/) provides a reusable `Pipeline`, sibling context, and multi-valued episode properties. Its [known limitations](https://lijunzh.github.io/hunch/user-guide/known-limitations.html) include samples, extras, and misleading episode markers. | Reuse one pipeline and read all episode values, not just `episode()`. Treat parser output as evidence, not a verdict. Use explicit parent and batch rules first; enable Hunch sibling context only if fixtures show a precision gain. |
| [TMDB search](https://developer.themoviedb.org/docs/search-and-query-for-details) finds titles; [TV season details](https://developer.themoviedb.org/reference/tv-season-details) returns a season’s episode list. Search can surface translated and alternative titles without explaining which title matched. | Use typed [movie](https://developer.themoviedb.org/reference/search-movie) and [TV](https://developer.themoviedb.org/reference/search-tv) searches. Score against returned display and original titles. Verify episode numbers against season metadata. Defer separate alias lookups and episode groups. |
| [FileBot’s CLI](https://www.filebot.net/cli.html) defaults to strict matching. [Plex](https://support.plex.tv/articles/naming-and-organizing-your-tv-show-files) and [Sonarr](https://wiki.servarr.com/en/sonarr/xem-guide) document how the same coordinate can identify different episodes under different orders. | Treat TMDB standard order as an input assumption. If a clearly parsed episode title contradicts the TMDB episode title, withhold the proposal for review. |

## CLI contract

```sh
mediabot plan -- 'Arrival (2016).mkv' 'TV/Severance (2022)/Season 01/S01E02.mkv'

mediabot plan --type tv --tmdb-id 12345 --season 2 -- 'E03.mkv'

producer | mediabot plan --stdin-json
```

- Accept positional UTF-8 paths or a JSON array of path strings on stdin, not both. Preserve input strings and order. Interpret paths lexically using host path syntax; do not glob, canonicalize, check existence, or read directories.
- Support `--type movie|tv`, `--title`, `--year`, `--season`, and `--tmdb-id`. Hints apply to the whole invocation. `--tmdb-id` requires `--type`; a TV ID identifies the show, not the episode.
- Hints constrain matching or fill missing fields. A title hint supplies a search title, not proof of a match. Surface clear conflicts, such as `--season 2` on `S01E03`. A typed ID bypasses title search and similarity, but not TV coordinate validation.
- Accept `--movie-template`, `--tv-template`, `--cache-dir`, `--offline`, and `--no-cache`. Use flags and `TMDB_READ_TOKEN` rather than a config file. Offline mode needs no token; reject `--offline --no-cache`.
- For a valid `plan` invocation, stdout contains one JSON document even if individual items fail. Diagnostics go to stderr. Exit `0` if every item has a usable proposal, `1` if any item does not, and `2` for invalid invocation or a fatal failure that prevents a report.

## Data model

Use a versioned `PlanReport { schema_version, items }` envelope. Each input produces one row:

| Field | Contract |
|---|---|
| `source_path`, `destination_path` | Original string and relative proposal, respectively; the proposal is `null` when withheld. |
| `status` | `matched`, `ambiguous`, `unmatched`, `unsupported`, or `error`. |
| `metadata` | Resolved movie or episode, or `null`. Retain it if matching succeeds but formatting or collision checks fail. |
| `score`, `candidates` | Selected integer heuristic score and up to five ranked summaries with score reasons. Direct-ID and batch-consensus matches have no heuristic score. |
| `issues` | Stable codes with messages, e.g. `close_candidates`, `episode_not_found`, `offline_cache_miss`, `destination_collision`. |

Keep `ParsedEvidence`, `Candidate`, and `ResolvedMedia` separate. Tag resolved metadata as `Movie { tmdb_id, title, year }` or `Episode { show_tmdb_id, episode_tmdb_id, show_title, show_year, season, episode, episode_title }`. Keep unavailable metadata nullable instead of manufacturing values.

## Matching algorithm

1. **Extract evidence.** Parse the basename and inspect the nearest useful parent. Look one level above a recognized `Season 01` folder for the show title. Generic folders such as `TV`, `Movies`, and `Downloads` provide no title evidence. Recognize `S01E02` and `1x02`; accept `E02` and a clean `Title - 02 [release tags]` only with a season hint or recognized season folder. Never derive episode numbers from sort order, gaps, or neighboring files. Hunch’s default movie classification is not proof of media type.
2. **Collect bounded candidates.** Query the filename or hinted title and at most one distinct useful parent title. Route explicit TV coordinates to TV. For type-uncertain, movie-shaped names, also check for an exact-title TV competitor. Deduplicate by `(type, TMDB ID)`. Start with two pages per query; if more remain, withhold the proposal with `search_truncated` and suggest a narrower title or typed ID. Apply year constraints locally. A failed required lookup is an error, not an empty result.
3. **Score and verify.** Normalize titles with Unicode normalization, lowercase, and punctuation/whitespace folding; preserve digits, diacritics, and non-Latin text. Use exact title equality for automatic matches. Start with:

   | Evidence | Points |
   |---|---:|
   | Exact normalized display or original title | 70 |
   | Exact reliable movie release year or show premiere year | 20 |
   | Requested TV coordinate exists in the TMDB season response | 20 |
   | Useful parent independently agrees with the filename title | 5 |

   Require an exact title, at least **90 points**, and a **15-point lead** over the next plausible candidate. A clear media-type or reliable-year conflict disqualifies a candidate; missing metadata earns no points. TV also requires a verified episode coordinate. For a type-uncertain input with no coordinate, an exact-title TV candidate blocks automatic movie matching unless year or explicit type rules it out. Do not use popularity, API result order, or ID to break substantive ties. Scores are heuristics, not probabilities. A bare movie title without a reliable year intentionally won’t auto-match; ask for a year or typed ID.
4. **Use batch context once, locally.** After independent matching, a title-less file with valid coordinates may borrow a show identity from its exact lexical parent group when at least two independently matched siblings with distinct episode numbers agree and none contradict. Verify the borrowed file’s episode in TMDB. Do not propagate borrowed matches, pool files in generic folders, or override a conflicting title. Record `batch_consensus` rather than inventing a score.
5. **Render and check the whole plan.** Generate destinations only for resolved items. Mark all rows with colliding proposals, including case-equivalent or file/directory conflicts under the portable naming policy, and clear those destinations. Do not auto-suffix or check files outside the batch.

The determinism contract is **same inputs, options, and metadata snapshot → same decisions and candidate order**. Live TMDB results may change. Sort equal-scoring candidates by type and ID for display only. Shuffling input must not change per-path decisions.

## Formatting

Default templates:

```text
Movies/{title} ({year})/{title} ({year}).{ext}
TV/{show} ({year})/Season {season:02}/{show} - S{season:02}E{episode:02}.{ext}
```

Support named placeholders and numeric zero-padding only. Also expose `{tmdb_id}` (movie or show ID) and `{episode_title}`. Validate templates up front. A missing referenced value is a formatting issue, not a blank substitution. Preserve the source extension. Only literal `/` in a template creates directories: sanitize substituted values as single-component text, and reject absolute paths, drive prefixes, empty components, `.`/`..`, and invalid or reserved names after rendering. No expressions, conditionals, or FileBot template compatibility.

## Architecture and cache

Use one Cargo package: thin `main.rs` plus `parse`, `tmdb`, `matching`, and `format` modules. Keep provider response structs private to `tmdb`. Give it one small request/response seam so fixtures exercise the real decoder and matcher without HTTP.

Use Hunch, [`clap` derive](https://docs.rs/clap/latest/clap/_derive/index.html), `serde`/`serde_json`, a small Unicode normalization crate, and one reused [`reqwest::blocking`](https://docs.rs/reqwest/latest/reqwest/blocking/) client with Rustls. Skip a template engine, database, provider framework, and application-level async runtime. Track `Cargo.lock` and verify the toolchain minimum for the entire dependency set. The MVP resolves Hunch 2.1 with a Rust 1.88 minimum.

Use TMDB v3 with [Bearer application authentication](https://developer.themoviedb.org/docs/authentication-application), fixed `en-US` response language, sequential requests, and finite timeouts. Handle [HTTP 429](https://developer.themoviedb.org/docs/rate-limiting) with a bounded wait or a rate-limit error. Cache successfully decoded responses by API version, endpoint, and canonical query parameters, including language and page but never the token. Use a versioned disk cache in the OS cache directory, atomic writes, and a seven-day online freshness window. Offline mode can use stale entries with a warning; cache misses are explicit. Do not cache transport errors or malformed responses.

Before distribution, confirm [TMDB attribution and licensing requirements](https://developer.themoviedb.org/docs/faq), including how the notice and approved logo apply to a CLI and what recorded data may be redistributed in fixtures.

## Implementation order and release checks

1. **Prove parsing and reporting offline.** Build the CLI envelope and evidence extractor. Add real-world filename fixtures for nonexistent paths, remakes, numeric and Unicode titles, misleading folders, `S00` specials, multi-episode markers, and file/parent conflicts. Verify stdout, stderr, and exit codes.
2. **Build the first useful vertical slice.** Match movies by exact title and year and TV by verified coordinates. Use recorded response shapes through the production decoder. Add typed-ID lookup, templates, and collision checks. Test ties, missing dates, incomplete searches, missing episodes, and API errors before tuning for coverage.
3. **Add live TMDB and caching.** Test cache keys, expiry, offline misses, corruption, authentication failure, rate limits, and repeated season lookups in offline CI. Keep live smoke tests opt-in.
4. **Add batch inference last.** Use held-out batches with mixed shows, duplicate encodes, misleading siblings, and season-folder conflicts. Require identical decisions after input shuffling and no auto-matches on the known-negative fixtures. Track precision of accepted proposals separately from coverage; don’t loosen acceptance rules just to match more files.

The MVP is ready when a mixed batch produces a repeatable plan, every withheld proposal explains why, and no operation touches the media library.
