use std::{path::Path, sync::LazyLock};

use hunch::{Pipeline, Property};
use regex::Regex;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::model::{Hints, Issue, Kind, Status};

#[cfg(test)]
mod tests;

static COORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:s([0-9]{1,4})[ ._-]*e([0-9]{1,4})|([0-9]{1,4})x([0-9]{1,4})|e(?:p)?([0-9]{1,4}))(?:v[0-9]+)?",
    )
    .unwrap()
});
static CONTINUATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:e\d|[ ._]*[-+&][ ._]*(?:s\d+e|e|x)?\d+(?:v[0-9]+)?(?:\b|_))").unwrap()
});
static SEASON_FOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^season[ ._-]+(\d{1,4})$").unwrap());
static SEASON_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._\[\(-])(?:s\d{1,4}|season[ ._-]+\d{1,4})(?:$|[ ._\])_-])").unwrap()
});
static ABSOLUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)[-–]\s*\d{1,3}(?:[vV]\d+)?(?:$|[ ._\[\(])").unwrap());
static BARE_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)\s+[-–]\s+([0-9]{1,3})(?:[vV][0-9]+)?(?:\s*\[[^\[\]]+\])*\s*$").unwrap()
});
static EPISODE_TITLE_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s+[-–]\s+").unwrap());
static RELEASE_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+[-–]\s+(?:[0-9]{3,4}[pi]|[248]k)(?:$|[\s._\[\]-])").unwrap()
});
static EXTRA_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:sample\d*|trailer\d*|featurette\d*)(?:$|[ ._-])|(?:^|[._ -])(?:sample|trailer|featurette)$").unwrap()
});

#[derive(Debug, Default)]
pub struct Evidence {
    pub title: Option<String>,
    pub parent_title: Option<String>,
    pub year: Option<u16>,
    pub kind: Option<Kind>,
    pub coordinates: Option<(u32, u32)>,
    pub episode_title: Option<String>,
    pub extension: Option<String>,
    pub group: Option<String>,
}

impl Evidence {
    pub fn titles(&self) -> impl Iterator<Item = &str> {
        self.title
            .iter()
            .chain(self.parent_title.iter().filter(|parent| {
                self.title
                    .as_ref()
                    .is_none_or(|title| normalize(parent) != normalize(title))
            }))
            .map(String::as_str)
    }

    pub fn parent_agrees(&self) -> bool {
        matches!((&self.title, &self.parent_title), (Some(a), Some(b)) if normalize(a) == normalize(b))
    }
}

pub fn normalize(value: &str) -> String {
    let folded: String = value
        .nfc()
        .flat_map(char::to_lowercase)
        .map(|c| {
            if c.is_alphanumeric() || is_combining_mark(c) {
                c
            } else {
                ' '
            }
        })
        .nfc()
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn lexical_parent(source: &str) -> Option<&str> {
    source
        .rfind(std::path::is_separator)
        .map(|index| &source[..=index])
}

fn title(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !normalize(s).is_empty())
        .filter(|s| !generic(s) && !extra_folder(s))
        .map(str::to_owned)
}

fn generic(value: &str) -> bool {
    matches!(
        normalize(value).as_str(),
        "tv" | "tv shows"
            | "shows"
            | "movies"
            | "movie"
            | "films"
            | "downloads"
            | "download"
            | "media"
            | "videos"
            | "video"
            | "anime"
            | "incoming"
            | "complete"
            | "completed"
    )
}

fn extra_folder(value: &str) -> bool {
    matches!(
        normalize(value).as_str(),
        "sample"
            | "samples"
            | "trailer"
            | "trailers"
            | "extra"
            | "extras"
            | "bonus"
            | "featurettes"
            | "behind the scenes"
            | "video ts"
            | "bdmv"
            | "stream"
    )
}

pub fn video_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mkv"
            | "mp4"
            | "m4v"
            | "avi"
            | "mov"
            | "wmv"
            | "mpg"
            | "mpeg"
            | "ts"
            | "m2ts"
            | "webm"
            | "flv"
            | "ogv"
            | "divx"
            | "asf"
            | "rmvb"
            | "3gp"
    )
}

fn parse_year(raw: i32) -> Option<u16> {
    u16::try_from(raw)
        .ok()
        .filter(|year| (1870..=2199).contains(year))
}

fn unsupported(code: &'static str, message: &str) -> (Status, Issue) {
    (Status::Unsupported, Issue::new(code, message))
}

fn conflict(code: &'static str, message: &str) -> (Status, Issue) {
    (Status::Ambiguous, Issue::new(code, message))
}

pub fn extract(
    pipeline: &Pipeline,
    source: &str,
    hints: &Hints,
) -> Result<Evidence, (Status, Issue)> {
    let path = Path::new(source);
    let invalid = || {
        (
            Status::Error,
            Issue::new("invalid_source", "expected a path with a filename"),
        )
    };
    let last = source
        .rsplit(std::path::is_separator)
        .next()
        .unwrap_or_default();
    if matches!(last, "" | "." | "..") || source.contains('\0') {
        return Err(invalid());
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let extension = path.extension().and_then(|s| s.to_str());
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|p| p.to_str());
    if parent.is_some_and(extra_folder) || EXTRA_NAME.is_match(stem) {
        return Err(unsupported(
            "extra_or_disc",
            "samples, extras, and disc layouts are not supported",
        ));
    }
    if let Some(ext) = extension.filter(|ext| !video_ext(ext)) {
        return Err((
            Status::Unsupported,
            Issue::new(
                "unsupported_extension",
                format!("unrecognized video extension `{ext}`"),
            ),
        ));
    }

    let folder_season: Option<u32> = parent.and_then(|name| {
        if name.eq_ignore_ascii_case("specials") {
            Some(0)
        } else {
            SEASON_FOLDER
                .captures(name)
                .and_then(|caps| caps[1].parse().ok())
        }
    });
    let context_name = if folder_season.is_some() {
        path.parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
    } else {
        parent
    };
    if context_name.is_some_and(extra_folder) {
        return Err(unsupported(
            "extra_or_disc",
            "samples, extras, and disc layouts are not supported",
        ));
    }
    let context_name = context_name.filter(|name| !generic(name));
    let context = context_name.map(|name| pipeline.run(name));
    let parent_title = context.as_ref().and_then(|result| title(result.title()));
    let parent_year = context
        .as_ref()
        .and_then(|result| result.year())
        .and_then(parse_year);

    let parsed = pipeline.run(filename);
    let mut markers = COORD.captures_iter(stem).filter(|caps| {
        let marker = caps.get(0).unwrap();
        let before = stem[..marker.start()].chars().next_back();
        let after = &stem[marker.end()..];
        before.is_none_or(|c| c.is_whitespace() || matches!(c, '.' | '_' | '[' | '(' | '-'))
            && (after.chars().next().is_none_or(|c| !c.is_alphanumeric())
                || after
                    .as_bytes()
                    .first()
                    .is_some_and(|c| matches!(c, b'e' | b'E'))
                    && after.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
    });
    let first = markers.next();
    let multiple = first
        .as_ref()
        .is_some_and(|caps| CONTINUATION.is_match(&stem[caps.get(0).unwrap().end()..]));
    if parsed.all(Property::Episode).len() > 1 || markers.next().is_some() || multiple {
        return Err(unsupported(
            "multi_episode",
            "multi-episode files are not supported",
        ));
    }

    let mut evidence = Evidence {
        group: context_name.and(lexical_parent(source)).map(str::to_owned),
        extension: extension.map(str::to_owned),
        ..Evidence::default()
    };
    // Recognize a bare release number, but require explicit season context below
    // before treating it as season-relative.
    let bare = if first.is_none()
        && hints.kind != Some(Kind::Movie)
        && parsed.date().is_none()
        && !SEASON_ONLY.is_match(stem)
    {
        BARE_EPISODE.captures(stem).and_then(|caps| {
            let prefix = caps.get(1)?.as_str().trim_end();
            let episode = caps.get(2)?.as_str().parse().ok()?;
            (!ABSOLUTE.is_match(prefix) && title(Some(prefix)).is_some())
                .then_some((None, episode, prefix, None))
        })
    } else {
        None
    };
    let episode_marker = first
        .map(|caps| {
            let number = |i| caps.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
            let file_season = number(1).or_else(|| number(3));
            let episode = number(2)
                .or_else(|| number(4))
                .or_else(|| number(5))
                .unwrap();
            let prefix = stem[..caps.get(0).unwrap().start()].trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, '.' | '_' | '-' | '[' | '(')
            });
            // A delimited title can contain words or part numbers that the
            // general release parser treats as tags (e.g. "Festival" or "(2)").
            let after = &stem[caps.get(0).unwrap().end()..];
            let delimited_title = EPISODE_TITLE_SEPARATOR.find(after).and_then(|separator| {
                let tail = &after[separator.end()..];
                RELEASE_TAIL
                    .find(tail)
                    .map(|release| &tail[..release.start()])
            });
            (
                file_season,
                episode,
                prefix,
                title(delimited_title).or_else(|| title(parsed.episode_title())),
            )
        })
        .or(bare);
    let explicit_tv = episode_marker.is_some();
    if hints.kind == Some(Kind::Movie) && (explicit_tv || folder_season.is_some()) {
        return Err(conflict(
            "conflicting_type",
            "movie hint conflicts with TV coordinates or season folder",
        ));
    }
    let observed_tv = explicit_tv || folder_season.is_some() || hints.season.is_some();
    if let Some((file_season, episode, prefix, episode_title)) = episode_marker {
        let seasons: Vec<_> = [file_season, folder_season, hints.season]
            .into_iter()
            .flatten()
            .collect();
        if seasons.windows(2).any(|pair| pair[0] != pair[1]) {
            return Err(conflict(
                "conflicting_season",
                "filename, folder, or hint specifies a different season",
            ));
        }
        if episode == 0 {
            return Err(unsupported(
                "invalid_episode",
                "episode number must be positive",
            ));
        }
        let Some(&season) = seasons.first() else {
            return Err((
                Status::Unsupported,
                Issue::new(
                    "missing_season",
                    format!("Episode {episode} found; supply --season or use a season folder"),
                ),
            ));
        };
        evidence.coordinates = Some((season, episode));
        evidence.episode_title = episode_title;
        // Hunch can interpret a year in the episode title as the show premiere year.
        if !prefix.is_empty() {
            let prefix_parsed = pipeline.run(prefix);
            evidence.title = title(prefix_parsed.title()).or_else(|| title(parsed.title()));
            evidence.year = prefix_parsed.year().and_then(parse_year);
        }
    } else {
        if parsed.date().is_some()
            || parsed.episode().is_some()
            || SEASON_ONLY.is_match(stem)
            || ABSOLUTE.is_match(stem)
        {
            return Err(unsupported(
                "unsupported_numbering",
                "expected a single TV episode in season/episode notation",
            ));
        }
        if observed_tv || hints.kind == Some(Kind::Tv) {
            return Err(unsupported(
                "missing_episode",
                "a TV match needs an explicit episode number",
            ));
        }
        evidence.title = title(parsed.title());
        evidence.year = parsed.year().and_then(parse_year);
        if evidence.title.is_none() && stem.chars().all(|c| c.is_ascii_digit()) {
            evidence.title = title(Some(stem));
            evidence.year = None;
        }
    }
    evidence.kind = if explicit_tv {
        Some(Kind::Tv)
    } else {
        hints.kind
    };

    let agrees = matches!((&evidence.title, &parent_title),
        (Some(a), Some(b)) if normalize(a) == normalize(b));
    // A folder for an unrelated title is a search lead, not a year constraint.
    if evidence.title.is_none() || agrees {
        if matches!((evidence.year, parent_year), (Some(a), Some(b)) if a != b) {
            return Err(conflict(
                "conflicting_year",
                "filename and matching title folder specify different years",
            ));
        }
        evidence.year = evidence.year.or(parent_year);
    }
    if matches!((hints.year, evidence.year), (Some(a), Some(b)) if a != b) {
        return Err(conflict(
            "conflicting_year",
            "year hint disagrees with the path",
        ));
    }
    evidence.year = hints.year.or(evidence.year);
    if let Some(hint) = &hints.title {
        // A supplied title is the query; don't score agreement inferred from the hint.
        evidence.title = Some(hint.clone());
        evidence.parent_title = None;
    } else if evidence.title.is_none() || agrees || folder_season.is_some() || parent_year.is_some()
    {
        // Don't search for arbitrary storage folder names beside usable filename titles.
        evidence.parent_title = parent_title;
    }
    Ok(evidence)
}
