use std::collections::{BTreeMap, BTreeSet};

use unicode_normalization::UnicodeNormalization;

use crate::model::{Issue, Item, ResolvedMedia, Status};

pub const MOVIE_DEFAULT: &str = "Movies/{title} ({year})/{title} ({year}).{ext}";
pub const TV_DEFAULT: &str =
    "TV/{show} ({year})/Season {season:02}/{show} - S{season:02}E{episode:02}.{ext}";

#[derive(Clone, Copy)]
enum Field {
    Title,
    Show,
    Year,
    Ext,
    Id,
    Season,
    Episode,
    EpisodeTitle,
}

impl Field {
    fn numeric(self) -> bool {
        matches!(self, Self::Year | Self::Id | Self::Season | Self::Episode)
    }
}

enum Part {
    Literal(String),
    Field(Field, usize, String),
}

pub struct Template(Vec<Part>);

impl Template {
    pub fn parse(mut raw: &str, tv: bool) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut sample = String::new();
        while let Some(index) = raw.find(['{', '}']) {
            let (literal, rest) = raw.split_at(index);
            sample.push_str(literal);
            parts.push(Part::Literal(literal.to_owned()));
            let Some(rest) = rest.strip_prefix('{') else {
                return Err("unexpected `}`".into());
            };
            let (name, next) = rest.split_once('}').ok_or("unclosed `{`")?;
            let (key, padding) = name
                .split_once(':')
                .map_or((name, None), |(key, width)| (key, Some(width)));
            let field = match key {
                "title" if !tv => Field::Title,
                "show" if tv => Field::Show,
                "year" => Field::Year,
                "ext" => Field::Ext,
                "tmdb_id" => Field::Id,
                "season" if tv => Field::Season,
                "episode" if tv => Field::Episode,
                "episode_title" if tv => Field::EpisodeTitle,
                _ => return Err(format!("unknown field `{{{key}}}` for this template")),
            };
            let width = if let Some(padding) = padding {
                if !field.numeric()
                    || !padding.starts_with('0')
                    || !padding.bytes().all(|b| b.is_ascii_digit())
                    || padding.len() > 3
                {
                    return Err(format!("invalid padding in `{{{name}}}` (use `:02`)"));
                }
                padding
                    .parse::<usize>()
                    .ok()
                    .filter(|width| (1..=16).contains(width))
                    .ok_or("padding width must be between 1 and 16")?
            } else {
                0
            };
            sample.push('x');
            parts.push(Part::Field(field, width, key.to_owned()));
            raw = next;
        }
        sample.push_str(raw);
        validate_path(&sample).map_err(str::to_owned)?;
        parts.push(Part::Literal(raw.to_owned()));
        Ok(Self(parts))
    }

    pub fn render(&self, media: &ResolvedMedia, ext: Option<&str>) -> Result<String, Issue> {
        let mut path = String::new();
        for part in &self.0 {
            let Part::Field(field, width, key) = part else {
                if let Part::Literal(text) = part {
                    path.push_str(text);
                }
                continue;
            };
            let number = |n: u64| format!("{n:0width$}");
            use ResolvedMedia::{Episode, Movie};
            let value = match (field, media) {
                (Field::Title, Movie { title, .. }) => Some(sanitize(title)),
                (Field::Show, Episode { show_title, .. }) => Some(sanitize(show_title)),
                (
                    Field::Year,
                    Movie { year, .. }
                    | Episode {
                        show_year: year, ..
                    },
                ) => year.map(|v| number(v.into())),
                (Field::Ext, _) => ext.map(sanitize),
                (
                    Field::Id,
                    Movie { tmdb_id, .. }
                    | Episode {
                        show_tmdb_id: tmdb_id,
                        ..
                    },
                ) => Some(number(*tmdb_id)),
                (Field::Season, Episode { season, .. }) => Some(number((*season).into())),
                (Field::Episode, Episode { episode, .. }) => Some(number((*episode).into())),
                (Field::EpisodeTitle, Episode { episode_title, .. }) => {
                    episode_title.as_deref().map(sanitize)
                }
                _ => None,
            };
            let value = value.filter(|v| !v.is_empty()).ok_or_else(|| {
                Issue::new(
                    "missing_template_value",
                    format!("`{{{key}}}` has no value"),
                )
            })?;
            path.push_str(&value);
        }
        validate_path(&path).map_err(|message| Issue::new("invalid_destination", message))?;
        Ok(path)
    }
}

fn forbidden(c: char) -> bool {
    c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*')
}

fn sanitize(value: &str) -> String {
    value
        .trim()
        .chars()
        .map(|c| if forbidden(c) || c == '/' { '_' } else { c })
        .collect()
}

fn validate_path(path: &str) -> Result<(), &'static str> {
    for component in path.split('/') {
        if component.is_empty()
            || component.ends_with(['.', ' '])
            || component.chars().any(forbidden)
            || reserved(component)
        {
            return Err("destination must be a relative path with portable, nonempty components");
        }
    }
    Ok(())
}

fn reserved(component: &str) -> bool {
    let base = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub fn check_collisions(items: &mut [Item]) {
    let mut destinations: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(path) = &item.destination_path {
            let key = path.nfc().flat_map(char::to_uppercase).nfc().collect();
            destinations.entry(key).or_default().push(index);
        }
    }
    let mut collisions = BTreeSet::new();
    for (key, indices) in &destinations {
        if indices.len() > 1 {
            collisions.extend(indices);
        }
        for (offset, _) in key.match_indices('/') {
            if let Some(ancestors) = destinations.get(&key[..offset]) {
                collisions.extend(ancestors);
                collisions.extend(indices);
            }
        }
    }
    for &index in collisions {
        let item: &mut Item = &mut items[index];
        if let Some(path) = item.destination_path.take() {
            item.fail(
                Status::Error,
                Issue::new(
                    "destination_collision",
                    format!("`{path}` conflicts with another destination in this batch"),
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_values_cannot_create_directories() {
        let episode = ResolvedMedia::Episode {
            show_tmdb_id: 123,
            episode_tmdb_id: 456,
            show_title: "Here/There: Again".into(),
            show_year: None,
            season: 0,
            episode: 113,
            episode_title: Some("A\\B".into()),
            poster_url: None,
            episode_still_url: None,
        };
        let template = Template::parse(
            "{show}/S{season:02}E{episode:02} - {episode_title}.{ext}",
            true,
        )
        .unwrap();
        assert_eq!(
            template.render(&episode, Some("MKV")).unwrap(),
            "Here_There_ Again/S00E113 - A_B.MKV"
        );
        for invalid in [
            "/{show}",
            "C:/{show}",
            "{show}//file",
            "{show}/..",
            "COM1.{ext}",
            "{episode:99}",
            "{show:02}",
            "{unknown}",
            "{show}}",
        ] {
            assert!(Template::parse(invalid, true).is_err(), "{invalid}");
        }
        let empty = Template::parse("{year}", true).unwrap();
        assert_eq!(
            empty.render(&episode, None).unwrap_err().code,
            "missing_template_value"
        );
    }

    #[test]
    fn file_directory_and_unicode_equivalent_destinations_conflict() {
        let mut items: Vec<_> = [
            "Films/Foo",
            "films/foo/Bar.mkv",
            "Café.mkv",
            "Cafe\u{301}.mkv",
            "safe.mkv",
        ]
        .into_iter()
        .map(|path| {
            let mut item = Item::new(path.to_owned());
            item.status = Status::Matched;
            item.destination_path = Some(path.to_owned());
            item
        })
        .collect();
        check_collisions(&mut items);
        for item in &items[..4] {
            assert_eq!(item.status, Status::Error);
            assert!(item.destination_path.is_none());
        }
        assert_eq!(items[4].destination_path.as_deref(), Some("safe.mkv"));
    }
}
