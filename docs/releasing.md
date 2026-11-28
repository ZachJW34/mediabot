# Releasing Mediabot

## Build and verify locally

On Linux x86-64:

```sh
cargo fetch --locked
cargo test --locked --offline
cargo build --release --locked --offline
bash scripts/package-release.sh
(
  cd dist
  sha256sum -c SHA256SUMS
  tar -tzf mediabot-linux-x86_64.tar.gz
)
```

The archive includes the binary, README, MIT license, credits, and the
unmodified TMDB logo, but no token, cache, or fixtures. A local binary can
require a newer glibc than the published build; use the Ubuntu 22.04 build
environment to reproduce the release baseline. The checksum detects download
corruption; it is not a signature.

## Publish when ready

Commit the changes you want to release on `main`, then run the script with
the next version (without the `v` prefix):

```sh
bash scripts/release.sh 0.1.2
```

The script updates `Cargo.toml` and `Cargo.lock`, checks formatting and runs
tests, creates a release commit and annotated tag, and pushes both to `origin`
in one operation. If the push fails, resolve the cause and rerun with the
same version to retry the existing release commit and tag.

[The tag workflow](../.github/workflows/release.yml) runs offline tests,
builds and checks the archive, then publishes it with `SHA256SUMS` and
marks it as GitHub's **Latest** release. It uses GitHub's built-in workflow
token and does not need a TMDB token.

## TMDB attribution

[TMDB's official API FAQ](https://developer.themoviedb.org/docs/faq) says
non-commercial API use is free with attribution. It requires the exact
non-endorsement notice and an approved logo in an About or Credits section,
with TMDB branding less prominent than the app's own branding. The
[official logo page](https://www.themoviedb.org/about/logos-attribution)
provides the included, unmodified Primary full (blue) SVG.

Bringing your own token avoids redistributing credentials; it does not replace
attribution. The FAQ does not list a user-token or CLI exception. Mediabot
includes the notice in `mediabot credits` and the notice and logo in its
README and packaged credits. The public FAQ does not prescribe how a
terminal-only app must display a logo, so this is a practical implementation
of the published rules, not a claim of TMDB approval. For commercial use,
review the applicable API terms and contact
[TMDB's API sales team](https://www.themoviedb.org/api-for-business).
