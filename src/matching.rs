use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use hunch::Pipeline;
use regex::Regex;

use crate::{
    format::{Template, check_collisions},
    model::{Candidate, Hints, Issue, Item, Kind, PlanReport, ResolvedMedia, Status},
    parse::{Evidence, extract, lexical_parent, normalize},
    sidecar,
    tmdb::{EpisodeInfo, Title, Tmdb},
};

const MIN_SCORE: u16 = 90;
const MIN_LEAD: u16 = 15;
const MAX_SEASONS_PER_ITEM: usize = 8;

pub fn plan(
    paths: Vec<String>,
    hints: &Hints,
    movie: &Template,
    tv: &Template,
    tmdb: &mut Tmdb,
) -> PlanReport {
    let pipeline = Pipeline::new();
    let mut items: Vec<_> = paths.into_iter().map(Item::new).collect();
    let mut evidence = Vec::with_capacity(items.len());
    for item in &mut items {
        if sidecar::is_subtitle(&item.source_path) {
            evidence.push(None);
            continue;
        }
        match extract(&pipeline, &item.source_path, hints) {
            Ok(parsed) => evidence.push(Some(parsed)),
            Err((status, issue)) => {
                item.fail(status, issue);
                evidence.push(None);
            }
        }
    }

    // Stable request order as well as stable output decisions for shuffled batches.
    let mut order: Vec<_> = (0..items.len()).collect();
    order.sort_by(|&a, &b| items[a].source_path.cmp(&items[b].source_path));
    for &index in &order {
        if let Some(parsed) = &evidence[index] {
            resolve_independently(&mut items[index], parsed, hints, tmdb);
        }
    }
    infer_batch(&mut items, &evidence, &order, hints.split_seasons, tmdb);
    for (item, parsed) in items.iter_mut().zip(evidence.iter()) {
        if let (Some(media), Some(parsed)) = (&item.metadata, parsed) {
            let template = if matches!(media, ResolvedMedia::Movie { .. }) {
                movie
            } else {
                tv
            };
            match template.render(media, parsed.extension.as_deref()) {
                Ok(path) => item.destination_path = Some(path),
                Err(issue) => item.fail(Status::Error, issue),
            }
        }
    }
    check_collisions(&mut items);
    sidecar::plan(&mut items);
    PlanReport {
        schema_version: 1,
        items,
    }
}

fn resolve_independently(item: &mut Item, evidence: &Evidence, hints: &Hints, tmdb: &mut Tmdb) {
    if let (Some(kind), Some(id)) = (hints.kind, hints.tmdb_id) {
        match tmdb
            .details(kind, id)
            .and_then(|title| resolve_id(title, evidence, hints, tmdb))
        {
            Ok(media) => item.resolve(media, None),
            Err(issue) => {
                let status = match issue.code {
                    "tmdb_not_found"
                    | "episode_not_found"
                    | "split_episode_not_found"
                    | "year_unverified" => Status::Unmatched,
                    "episode_title_conflict" | "conflicting_year" | "episode_order_conflict" => {
                        Status::Ambiguous
                    }
                    _ => Status::Error,
                };
                item.fail(status, issue);
            }
        }
        return;
    }
    if evidence.titles().next().is_none() {
        item.fail(
            Status::Unmatched,
            Issue::new(
                "missing_title",
                "no usable title in the path; provide --title or a typed --tmdb-id",
            ),
        );
        return;
    }
    let kinds: &[Kind] = match evidence.kind {
        Some(Kind::Movie) => &[Kind::Movie],
        Some(Kind::Tv) => &[Kind::Tv],
        None => &[Kind::Movie, Kind::Tv],
    };
    let mut titles = BTreeMap::new();
    let mut truncated = false;
    for query in evidence.titles() {
        for &kind in kinds {
            match tmdb.search(kind, query) {
                Ok(result) => {
                    truncated |= result.truncated;
                    for title in result.titles {
                        titles.entry((kind, title.id)).or_insert(title);
                    }
                }
                Err(issue) => {
                    item.fail(Status::Error, issue);
                    return;
                }
            }
        }
    }
    let mut ranked: Vec<_> = titles
        .into_values()
        .map(|title| Ranked::new(title, evidence))
        .collect();
    if truncated {
        item.fail(Status::Ambiguous, Issue::new("search_truncated", "candidate search exceeded two pages; try a more specific --title or a typed --tmdb-id"));
    } else {
        match decide(&mut ranked, evidence, hints, tmdb) {
            Ok((media, score)) => item.resolve(media, Some(score)),
            Err((status, issue)) => item.fail(status, issue),
        }
    }
    sort_ranked(&mut ranked);
    item.candidates = ranked
        .into_iter()
        .take(5)
        .map(|candidate| candidate.summary)
        .collect();
}

struct Ranked {
    title: Title,
    summary: Candidate,
    // A TV title without coordinates can block a movie match but can't produce a plan.
    tv_blocker: bool,
    episode: Option<EpisodeInfo>,
}

fn exact(query: &str, title: &Title) -> bool {
    let query = normalize(query);
    !query.is_empty()
        && (query == normalize(&title.name)
            || title
                .original_name
                .as_deref()
                .is_some_and(|original| query == normalize(original)))
}

fn different_year(a: Option<u16>, b: Option<u16>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

impl Ranked {
    fn new(title: Title, evidence: &Evidence) -> Self {
        let mut summary = Candidate {
            kind: title.kind,
            tmdb_id: title.id,
            title: title.name.clone(),
            year: title.year,
            score: 0,
            reasons: Vec::new(),
            eligible: false,
        };
        let primary = evidence.title.as_deref().is_some_and(|q| exact(q, &title));
        let parent = evidence
            .parent_title
            .as_deref()
            .is_some_and(|q| exact(q, &title));
        let year_conflict = different_year(evidence.year, title.year);
        if primary || parent {
            summary.score += 70;
            summary.reasons.push("exact_title");
            if parent && primary && evidence.parent_agrees() {
                summary.score += 5;
                summary.reasons.push("agreeing_parent");
            }
        } else {
            summary.reasons.push("title_mismatch");
        }
        if year_conflict {
            summary.reasons.push("year_conflict");
        } else if evidence.year.is_some() && evidence.year == title.year {
            summary.score += 20;
            summary.reasons.push("exact_year");
        } else if evidence.year.is_some() {
            summary.reasons.push("missing_tmdb_year");
        }
        let plausible =
            (primary || parent) && !year_conflict && title.id != 0 && !title.name.trim().is_empty();
        let tv_blocker = plausible && title.kind == Kind::Tv && evidence.coordinates.is_none();
        if tv_blocker {
            summary.reasons.push("missing_episode");
        }
        summary.eligible = plausible && !tv_blocker;
        Self {
            title,
            summary,
            tv_blocker,
            episode: None,
        }
    }
}

fn sort_ranked(ranked: &mut [Ranked]) {
    ranked.sort_by_key(|r| {
        (
            !(r.summary.eligible || r.tv_blocker),
            std::cmp::Reverse(r.summary.score),
            r.summary.kind,
            r.summary.tmdb_id,
        )
    });
}

fn decide(
    ranked: &mut [Ranked],
    evidence: &Evidence,
    hints: &Hints,
    tmdb: &mut Tmdb,
) -> Result<(ResolvedMedia, u16), (Status, Issue)> {
    let ambiguous = |code, msg| (Status::Ambiguous, Issue::new(code, msg));
    let unmatched = |code, msg| (Status::Unmatched, Issue::new(code, msg));
    let mut missing_episode = false;
    let mut episode_conflict = false;

    if let Some((season, number)) = evidence.coordinates {
        if ranked.iter().filter(|r| r.summary.eligible).count() > MAX_SEASONS_PER_ITEM {
            return Err(ambiguous(
                "too_many_shows",
                "too many exact-title shows to verify; provide a year or typed --tmdb-id",
            ));
        }
        for entry in ranked.iter_mut().filter(|r| r.summary.eligible) {
            match tmdb
                .episode_in_order(entry.title.id, season, number, hints.split_seasons)
                .map_err(|issue| {
                    let status = if issue.code == "episode_order_conflict" {
                        Status::Ambiguous
                    } else {
                        Status::Error
                    };
                    (status, issue)
                })? {
                Some(episode) if !episode_title_conflicts(evidence, &episode) => {
                    entry.episode = Some(episode);
                    entry.summary.score += 20;
                    entry.summary.reasons.push("verified_episode");
                }
                Some(_) => {
                    episode_conflict = true;
                    entry.summary.eligible = false;
                    entry.summary.reasons.push("episode_title_conflict");
                }
                None => {
                    missing_episode = true;
                    entry.summary.eligible = false;
                    entry.summary.reasons.push("episode_not_found");
                }
            }
        }
    }
    sort_ranked(ranked);
    if ranked.iter().any(|candidate| candidate.tv_blocker) {
        return Err(ambiguous(
            "possible_tv_match",
            "an exact TV title also fits, but the path has no episode number; provide --type or a year",
        ));
    }
    let mut eligible = ranked.iter().filter(|c| c.summary.eligible);
    let Some(best) = eligible.next() else {
        if episode_conflict {
            return Err(ambiguous(
                "episode_title_conflict",
                "the parsed episode title differs from TMDB’s episode title in the selected order",
            ));
        }
        if missing_episode {
            return Err((Status::Unmatched, episode_not_found(hints.split_seasons)));
        }
        return Err(unmatched(
            "no_exact_match",
            "no candidate has an exact title and compatible year",
        ));
    };
    if eligible
        .next()
        .is_some_and(|runner| best.summary.score - runner.summary.score < MIN_LEAD)
    {
        return Err(ambiguous(
            "close_candidates",
            "exact-title candidates are too close; provide a year or typed --tmdb-id",
        ));
    }
    if let Some(file_title) = &evidence.title
        && !exact(file_title, &best.title)
    {
        return Err(ambiguous(
            "parent_title_conflict",
            "the candidate matches the parent but not the filename title; confirm with --title or a typed --tmdb-id",
        ));
    }
    if hints.year.is_some() && best.title.year.is_none() {
        return Err(unmatched(
            "year_unverified",
            "TMDB has no year to verify against --year",
        ));
    }
    if best.summary.score < MIN_SCORE {
        return Err(unmatched(
            "insufficient_evidence",
            "exact title alone is not sufficient; provide a year or typed --tmdb-id",
        ));
    }
    if let (Some(coords), Some(episode)) = (evidence.coordinates, &best.episode) {
        return Ok((
            resolved_episode(&best.title, coords, episode),
            best.summary.score,
        ));
    }
    Ok((resolved_movie(&best.title), best.summary.score))
}

fn episode_not_found(split_seasons: bool) -> Issue {
    if split_seasons {
        Issue::new(
            "split_episode_not_found",
            "TMDB's Seasons groups do not have the requested season and episode",
        )
    } else {
        Issue::new(
            "episode_not_found",
            "TMDB's default order does not have the requested season and episode; try --split-seasons",
        )
    }
}

fn episode_title_conflicts(evidence: &Evidence, episode: &EpisodeInfo) -> bool {
    let (Some(parsed), Some(canonical)) = (&evidence.episode_title, &episode.name) else {
        return false;
    };
    let parsed_normalized = normalize(parsed);
    let canonical_normalized = normalize(canonical);
    // Release filenames often omit apostrophes instead of replacing them
    // with separators: "Im Used to It" is the same title as "I'm Used to It".
    let without_apostrophes = |title: &str| normalize(&title.replace(['\'', '’', '‘'], ""));
    static PAREN_PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" +\(([0-9]+)\)$").unwrap());
    let with_part =
        |title: &str| without_apostrophes(&PAREN_PART.replace(title.trim(), " part $1"));
    !parsed_normalized.is_empty()
        && !canonical_normalized.is_empty()
        && parsed_normalized != canonical_normalized
        && without_apostrophes(parsed) != without_apostrophes(canonical)
        && with_part(parsed) != with_part(canonical)
}

fn resolve_id(
    title: Title,
    evidence: &Evidence,
    hints: &Hints,
    tmdb: &mut Tmdb,
) -> Result<ResolvedMedia, Issue> {
    if different_year(evidence.year, title.year) {
        return Err(Issue::new(
            "conflicting_year",
            "TMDB ID has a different year from the path or hint",
        ));
    }
    if hints.year.is_some() && title.year.is_none() {
        return Err(Issue::new(
            "year_unverified",
            "TMDB has no year to verify against --year",
        ));
    }
    if title.kind == Kind::Movie {
        return Ok(resolved_movie(&title));
    }
    let (season, number) = evidence
        .coordinates
        .ok_or_else(|| Issue::new("missing_episode", "a TV match needs explicit coordinates"))?;
    let episode = tmdb
        .episode_in_order(title.id, season, number, hints.split_seasons)?
        .ok_or_else(|| episode_not_found(hints.split_seasons))?;
    if episode_title_conflicts(evidence, &episode) {
        return Err(Issue::new(
            "episode_title_conflict",
            "the parsed episode title differs from TMDB’s episode title in the selected order",
        ));
    }
    Ok(resolved_episode(&title, (season, number), &episode))
}

fn resolved_movie(title: &Title) -> ResolvedMedia {
    ResolvedMedia::Movie {
        tmdb_id: title.id,
        title: title.name.clone(),
        year: title.year,
        poster_url: title.poster_url.clone(),
    }
}

fn resolved_episode(
    title: &Title,
    (season, episode): (u32, u32),
    info: &EpisodeInfo,
) -> ResolvedMedia {
    ResolvedMedia::Episode {
        show_tmdb_id: title.id,
        episode_tmdb_id: info.id,
        show_title: title.name.clone(),
        show_year: title.year,
        season,
        episode,
        episode_title: info.name.clone(),
        poster_url: title.poster_url.clone(),
        episode_still_url: info.still_url.clone(),
    }
}

fn infer_batch(
    items: &mut [Item],
    evidence: &[Option<Evidence>],
    order: &[usize],
    split_seasons: bool,
    tmdb: &mut Tmdb,
) {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for &index in order {
        if let Some(group) = evidence[index].as_ref().and_then(|e| e.group.as_deref()) {
            groups.entry(group).or_default().push(index);
        } else if items[index]
            .issues
            .iter()
            .any(|issue| issue.code.starts_with("conflicting_"))
            && let Some(parent) = lexical_parent(&items[index].source_path)
        {
            conflicts.insert(parent);
        }
    }
    groups.retain(|parent, group| group.len() >= 3 && !conflicts.contains(parent));
    for group in groups.into_values() {
        let mut anchors = group
            .iter()
            .filter_map(|&index| match &items[index].metadata {
                Some(ResolvedMedia::Episode {
                    show_tmdb_id,
                    show_title,
                    show_year,
                    episode,
                    poster_url,
                    ..
                }) => Some((
                    index,
                    *show_tmdb_id,
                    show_title,
                    *show_year,
                    *episode,
                    poster_url,
                )),
                _ => None,
            });
        let Some((first, id, name, year, episode, poster)) = anchors.next() else {
            continue;
        };
        let mut title = Title {
            kind: Kind::Tv,
            id,
            name: name.clone(),
            original_name: None,
            year,
            poster_url: poster.clone(),
        };
        let mut distinct = BTreeSet::from([episode]);
        let mut title_keys = BTreeSet::from([normalize(name)]);
        let add_observed_title = |keys: &mut BTreeSet<String>, index: usize| {
            if let Some(value) = evidence[index].as_ref().and_then(|e| e.title.as_deref()) {
                keys.insert(normalize(value));
            }
        };
        add_observed_title(&mut title_keys, first);
        let all_agree = anchors.all(|(index, other_id, _, _, number, poster)| {
            distinct.insert(number);
            add_observed_title(&mut title_keys, index);
            if id == other_id && title.poster_url.is_none() {
                title.poster_url = poster.clone();
            }
            id == other_id
        });
        if !all_agree || distinct.len() < 2 {
            continue;
        }
        if group.iter().any(|&i| {
            let e = evidence[i].as_ref().unwrap();
            matches!(items[i].metadata, Some(ResolvedMedia::Movie { .. }))
                || items[i]
                    .issues
                    .iter()
                    .any(|issue| issue.code.starts_with("conflicting_"))
                || (e.coordinates.is_some()
                    && (different_year(e.year, year)
                        || e.title
                            .as_ref()
                            .is_some_and(|s| !title_keys.contains(&normalize(s)))
                        || items[i]
                            .candidates
                            .iter()
                            .any(|c| c.eligible && c.tmdb_id != id)))
        }) {
            continue;
        }
        for index in group {
            let parsed = evidence[index].as_ref().unwrap();
            let item = &mut items[index];
            if item.status != Status::Unmatched
                || parsed.title.is_some()
                || !item
                    .issues
                    .iter()
                    .all(|issue| matches!(issue.code, "missing_title" | "no_exact_match"))
            {
                continue;
            }
            let Some((season, episode)) = parsed.coordinates else {
                continue;
            };
            item.issues.clear();
            match tmdb.episode_in_order(id, season, episode, split_seasons) {
                Ok(Some(info)) if !episode_title_conflicts(parsed, &info) => {
                    item.resolve(resolved_episode(&title, (season, episode), &info), None);
                    item.issues.push(Issue::new(
                        "batch_consensus",
                        "show identity inferred from independently matched siblings",
                    ));
                }
                Ok(Some(_)) => item.fail(
                    Status::Ambiguous,
                    Issue::new(
                        "episode_title_conflict",
                        "the episode title contradicts the batch match",
                    ),
                ),
                Ok(None) => item.fail(Status::Unmatched, episode_not_found(split_seasons)),
                Err(issue) => item.fail(Status::Error, issue),
            }
        }
    }
}
