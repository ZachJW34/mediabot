#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

version=${1:-}
if [[ $# != 1 || ! "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  die "Usage: bash scripts/release.sh MAJOR.MINOR.PATCH"
fi
tag="v$version"
tag_ref="refs/tags/$tag"
message="Release Mediabot $tag"

[[ "$(git branch --show-current)" == main ]] || die "Run from the main branch."
[[ -z "$(git status --porcelain)" ]] || die "Commit your changes before releasing."
git fetch origin main --tags
git merge-base --is-ancestor FETCH_HEAD HEAD || die "Update main from origin before releasing."

if git ls-remote --exit-code --refs origin "$tag_ref" >/dev/null; then
  die "$tag already exists on origin."
else
  [[ $? == 2 ]] || die "Could not check release tags on origin."
fi

current=$(sed -n '/^\[package\]$/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
[[ -n "$current" ]] || die "Could not read the package version from Cargo.toml."
if [[ "$current" != "$version" ]]; then
  newest=$(printf '%s\n' "v$current" "$tag" | sort -V | tail -n 1)
  [[ "$newest" == "$tag" ]] || die "Choose a version newer than $current."
  if git show-ref --verify --quiet "$tag_ref"; then
    die "$tag already exists locally."
  fi

  sed -i.bak "/^\[package\]$/,/^\[/s/^version = \".*\"$/version = \"$version\"/" Cargo.toml
  rm -- Cargo.toml.bak
  cargo update --workspace
  cargo fmt --check
  cargo test --locked
  git add -- Cargo.toml Cargo.lock
  git commit -m "$message"
elif [[ "$(git log -1 --format=%s)" != "$message" ]]; then
  die "Version $version is already in Cargo.toml. Choose a new version."
fi

# A rejected push leaves the release commit and tag available for retry.
if git show-ref --verify --quiet "$tag_ref"; then
  [[ "$(git cat-file -t "$tag_ref")" == tag &&
     "$(git rev-parse "$tag_ref^{commit}")" == "$(git rev-parse HEAD)" ]] ||
    die "$tag already exists locally and is not an annotated tag for HEAD."
else
  git tag -a "$tag" -m "Mediabot $tag"
fi

git push --atomic origin HEAD:refs/heads/main "$tag_ref"
printf 'Pushed %s. The Linux release workflow will publish it after verification.\n' "$tag"
