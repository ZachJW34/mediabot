use std::{collections::BTreeMap, path::Path, sync::LazyLock};

use regex::Regex;

use crate::{
    format::check_collisions,
    model::{Issue, Item, Status},
    parse::{lexical_parent, video_ext},
};

static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^[a-z]{2,3}(?:-[a-z]{4})?(?:-[a-z]{2}|-[0-9]{3})?$").unwrap()
});

pub fn is_subtitle(source: &str) -> bool {
    !source.ends_with(std::path::is_separator)
        && !source.contains('\0')
        && Path::new(source)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "srt" | "ass" | "vtt"))
}

fn recognized_suffix(suffix: &str) -> bool {
    let flag = |part: &str| {
        ["forced", "sdh", "hi", "cc", "default"]
            .iter()
            .any(|flag| part.eq_ignore_ascii_case(flag))
    };
    let mut parts = suffix.split('.');
    parts
        .next()
        .is_some_and(|part| LANGUAGE.is_match(part) || flag(part))
        && parts.all(flag)
}

enum Pairing {
    Linked { video: usize, suffix: String },
    Missing,
    Ambiguous,
}

fn pairings(items: &[Item]) -> Vec<(usize, Pairing)> {
    let mut videos = BTreeMap::<_, Vec<_>>::new();
    for (index, item) in items.iter().enumerate() {
        let source = item.source_path.as_str();
        let path = Path::new(source);
        if !source.ends_with(std::path::is_separator)
            && !source.contains('\0')
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(video_ext)
            && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
        {
            videos
                .entry((lexical_parent(source), stem))
                .or_default()
                .push(index);
        }
    }
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let source = item.source_path.as_str();
            if !is_subtitle(source) {
                return None;
            }
            let path = Path::new(source);
            let stem = path.file_stem()?.to_str()?;
            let ext = path.extension()?.to_str()?;
            let parent = lexical_parent(source);
            let mut options = Vec::new();
            if let Some(exact) = videos.get(&(parent, stem)) {
                options.extend(exact.iter().map(|&video| (video, "")));
            } else {
                for (offset, _) in stem.match_indices('.') {
                    let suffix = &stem[offset + 1..];
                    if recognized_suffix(suffix)
                        && let Some(owners) = videos.get(&(parent, &stem[..offset]))
                    {
                        options.extend(owners.iter().map(|&video| (video, &stem[offset..])));
                    }
                }
            }
            let pairing = match options.as_slice() {
                [] => Pairing::Missing,
                &[(video, suffix)] => Pairing::Linked {
                    video,
                    suffix: format!("{suffix}.{ext}"),
                },
                _ => Pairing::Ambiguous,
            };
            Some((index, pairing))
        })
        .collect()
}

pub fn plan(items: &mut [Item]) {
    let mut linked = Vec::new();
    for (index, pairing) in pairings(items) {
        match pairing {
            Pairing::Missing => items[index].fail(
                Status::Unmatched,
                Issue::new(
                    "subtitle_video_missing",
                    "no companion video in this batch with the same folder and basename",
                ),
            ),
            Pairing::Ambiguous => items[index].fail(
                Status::Ambiguous,
                Issue::new(
                    "subtitle_video_ambiguous",
                    "more than one video could own this subtitle",
                ),
            ),
            Pairing::Linked { video, suffix } => {
                items[index].sidecar_of = Some(items[video].source_path.clone());
                if let Some(destination) = &items[video].destination_path {
                    let ext = Path::new(&items[video].source_path)
                        .extension()
                        .unwrap()
                        .to_str()
                        .unwrap();
                    let stem = destination
                        .strip_suffix(&format!(".{ext}"))
                        .unwrap_or(destination);
                    items[index].destination_path = Some(format!("{stem}{suffix}"));
                    items[index].status = Status::Matched;
                    linked.push((index, video));
                } else {
                    block(&mut items[index]);
                }
            }
        }
    }
    if !linked.is_empty() {
        check_collisions(items);
        for (index, video) in linked {
            if items[video].destination_path.is_none() {
                block(&mut items[index]);
            }
        }
    }
}

fn block(item: &mut Item) {
    item.destination_path = None;
    let issue = Issue::new(
        "subtitle_video_unresolved",
        "companion video has no usable destination",
    );
    if item.status == Status::Error {
        item.issues.push(issue);
    } else {
        item.fail(Status::Unmatched, issue);
    }
}
