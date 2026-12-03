use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use serde_json::Value;

use crate::{
    format::{MOVIE_DEFAULT, TV_DEFAULT, Template},
    matching::plan,
    model::{Hints, Issue, Kind, PlanReport, Status},
    tmdb::Tmdb,
};

type Calls = Rc<RefCell<Vec<String>>>;

fn fixtures(cache: Option<std::path::PathBuf>) -> (Tmdb, Calls) {
    let recorded: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../tests/fixtures/tmdb.json")).unwrap();
    let calls = Calls::default();
    let sink = calls.clone();
    let client = Tmdb::with_transport(
        cache,
        Some(Box::new(move |url| {
            let params: BTreeMap<_, _> = url.query_pairs().collect();
            assert_eq!(params.get("language").unwrap(), "en-US");
            let route = if let Some(query) = params.get("query") {
                assert_eq!(params.get("include_adult").unwrap(), "false");
                format!("{}|{}|{}", url.path(), query, params.get("page").unwrap())
            } else {
                url.path().to_owned()
            };
            sink.borrow_mut().push(route.clone());
            let data = recorded
                .get(&route)
                .ok_or_else(|| Issue::new("fixture_missing", route))?;
            Ok(serde_json::to_vec(data).unwrap())
        })),
    );
    (client, calls)
}

fn make_plan(client: &mut Tmdb, paths: &[&str], hints: &Hints) -> PlanReport {
    let report = plan(
        paths.iter().map(ToString::to_string).collect(),
        hints,
        &Template::parse(MOVIE_DEFAULT, false).unwrap(),
        &Template::parse(TV_DEFAULT, true).unwrap(),
        client,
    );
    for (item, source) in report.items.iter().zip(paths) {
        assert_eq!(item.source_path, *source);
    }
    report
}

#[test]
fn mixed_batch_uses_filename_parent_and_standard_numbering() {
    let (mut client, calls) = fixtures(None);
    let paths = [
        "/nonexistent/Movies/Arrival.2016.1080p.BluRay.x264-GRP.MKV",
        "TV/Severance (2022)/Season 01/S01E02.mkv",
        "TV/Severance (2022)/Season 01/E03.mp4",
        "Severance.1x04.1080p.WEB-DL.mkv",
        "TV/Severance (2022)/Specials/E01.mkv",
        "1917 (2019).mkv",
        "千と千尋の神隠し (2001).mkv",
    ];
    let report = make_plan(&mut client, &paths, &Hints::default());
    let expected = [
        "Movies/Arrival (2016)/Arrival (2016).MKV",
        "TV/Severance (2022)/Season 01/Severance - S01E02.mkv",
        "TV/Severance (2022)/Season 01/Severance - S01E03.mp4",
        "TV/Severance (2022)/Season 01/Severance - S01E04.mkv",
        "TV/Severance (2022)/Season 00/Severance - S00E01.mkv",
        "Movies/1917 (2019)/1917 (2019).mkv",
        "Movies/Spirited Away (2001)/Spirited Away (2001).mkv",
    ];
    for (item, expected) in report.items.iter().zip(expected) {
        assert_eq!(
            item.destination_path.as_deref(),
            Some(expected),
            "{item:#?}"
        );
        assert_eq!(item.status, Status::Matched);
    }
    let json = serde_json::to_value(&report).unwrap();
    let rows = &json["items"];
    assert_eq!(
        rows[0]["metadata"]["poster_url"],
        "https://image.tmdb.org/t/p/w342/arrival-poster.jpg"
    );
    assert_eq!(
        rows[1]["metadata"]["poster_url"],
        "https://image.tmdb.org/t/p/w342/severance-poster.jpg"
    );
    assert_eq!(
        rows[1]["metadata"]["poster_url"],
        rows[2]["metadata"]["poster_url"]
    );
    assert_eq!(
        rows[1]["metadata"]["episode_still_url"],
        "https://image.tmdb.org/t/p/w300/half-loop.jpg"
    );
    assert_eq!(
        rows[2]["metadata"]["episode_still_url"],
        "https://image.tmdb.org/t/p/w300/in-perpetuity.jpg"
    );
    assert_eq!(
        rows[3]["metadata"].get("episode_still_url"),
        Some(&Value::Null)
    );
    assert_eq!(rows[5]["metadata"].get("poster_url"), Some(&Value::Null));
    assert_eq!(
        calls
            .borrow()
            .iter()
            .filter(|route| *route == "/3/tv/601/season/1")
            .count(),
        1
    );
    assert_eq!(
        calls
            .borrow()
            .iter()
            .filter(|route| *route == "/3/search/tv|Severance|1")
            .count(),
        1
    );
}

#[test]
fn ties_missing_year_and_cross_type_competition_abstain() {
    let (mut client, _) = fixtures(None);
    let report = make_plan(
        &mut client,
        &[
            "Dune (2021).mkv",
            "Arrival.mkv",
            "Echo (2024).mkv",
            "Severance.S01E99.mkv",
            "Severance.S01E02.Totally Different Title.mkv",
        ],
        &Hints::default(),
    );
    for (item, (status, issue)) in report.items.iter().zip([
        (Status::Ambiguous, "close_candidates"),
        (Status::Unmatched, "insufficient_evidence"),
        (Status::Ambiguous, "possible_tv_match"),
        (Status::Unmatched, "episode_not_found"),
        (Status::Ambiguous, "episode_title_conflict"),
    ]) {
        assert_eq!(item.status, status, "{item:#?}");
        assert_eq!(item.issues[0].code, issue, "{item:#?}");
        assert!(item.destination_path.is_none());
    }
    assert_eq!(
        report.items[0]
            .candidates
            .iter()
            .take(2)
            .map(|c| c.tmdb_id)
            .collect::<Vec<_>>(),
        [202, 203]
    );
    let remake = make_plan(&mut client, &["Dune (1984).mkv"], &Hints::default());
    assert_eq!(
        remake.items[0].status,
        Status::Matched,
        "{:#?}",
        remake.items[0]
    );
    let hinted = make_plan(
        &mut client,
        &["Echo (2024).mkv"],
        &Hints {
            kind: Some(Kind::Movie),
            ..Hints::default()
        },
    );
    assert_eq!(hinted.items[0].status, Status::Matched);
}

#[test]
fn pagination_and_failed_lookup_do_not_act_like_empty_results() {
    let (mut client, calls) = fixtures(None);
    let report = make_plan(
        &mut client,
        &["Titanic (1997).mkv"],
        &Hints {
            kind: Some(Kind::Movie),
            ..Hints::default()
        },
    );
    assert_eq!(report.items[0].status, Status::Ambiguous);
    assert_eq!(report.items[0].issues[0].code, "search_truncated");
    assert_eq!(
        *calls.borrow(),
        ["/3/search/movie|Titanic|1", "/3/search/movie|Titanic|2"]
    );

    let report = make_plan(
        &mut client,
        &["Unknown (2016).mkv", "Arrival (2016).mkv"],
        &Hints::default(),
    );
    assert_eq!(report.items[0].status, Status::Error);
    assert_eq!(report.items[0].issues[0].code, "fixture_missing");
    assert_eq!(report.items[1].status, Status::Matched);
}

#[test]
fn id_bypasses_title_search_but_not_episode_validation() {
    let (mut client, calls) = fixtures(None);
    let hints = Hints {
        kind: Some(Kind::Tv),
        tmdb_id: Some(601),
        season: Some(1),
        ..Hints::default()
    };
    let report = make_plan(&mut client, &["E02.mkv", "E99.mkv", "S02E02.mkv"], &hints);
    assert_eq!(report.items[0].status, Status::Matched);
    assert_eq!(report.items[0].score, None);
    assert_eq!(report.items[1].issues[0].code, "episode_not_found");
    assert_eq!(report.items[2].issues[0].code, "conflicting_season");
    assert_eq!(*calls.borrow(), ["/3/tv/601", "/3/tv/601/season/1"]);

    let hints = Hints {
        kind: Some(Kind::Movie),
        tmdb_id: Some(103),
        ..Hints::default()
    };
    let report = make_plan(&mut client, &["untitled.mkv"], &hints);
    assert_eq!(report.items[0].status, Status::Error);
    assert_eq!(report.items[0].issues[0].code, "missing_template_value");
    assert!(report.items[0].metadata.is_some());
    let explicit_year = Hints {
        year: Some(2020),
        ..hints
    };
    let report = make_plan(&mut client, &["untitled.mkv"], &explicit_year);
    assert_eq!(report.items[0].status, Status::Unmatched);
    assert_eq!(report.items[0].issues[0].code, "year_unverified");
}

#[test]
fn bare_release_numbers_require_and_use_explicit_season_context() {
    let (mut client, calls) = fixtures(None);
    let path = "DanMachi II [BD 1080p x265 OPUS][Anipakku]/DanMachi II - 02 [BD 1080p x265 OPUS][Anipakku].mkv";
    let hints = Hints {
        kind: Some(Kind::Tv),
        tmdb_id: Some(62745),
        ..Hints::default()
    };
    let report = make_plan(&mut client, &[path], &hints);
    assert_eq!(report.items[0].issues[0].code, "missing_season");
    assert!(
        report.items[0].issues[0]
            .message
            .contains("Episode 2 found")
    );
    assert!(calls.borrow().is_empty());

    let hints = Hints {
        season: Some(2),
        ..hints
    };
    let report = make_plan(
        &mut client,
        &[
            path,
            "DanMachi II - 09.mkv",
            "DanMachi II - 99.mkv",
            "DanMachi II - 00.mkv",
            "DanMachi II - 02-03.mkv",
            "DanMachi II - 01 - 02.mkv",
            "DanMachi II - OVA [BD 1080p].mkv",
            "DanMachi/Season 01/DanMachi II - 02.mkv",
        ],
        &hints,
    );
    for (item, episode) in report.items[..2].iter().zip([2, 9]) {
        assert_eq!(item.status, Status::Matched, "{item:#?}");
        assert!(
            matches!(&item.metadata, Some(crate::model::ResolvedMedia::Episode {
            season: 2, episode: n, ..
        }) if *n == episode)
        );
    }
    for (item, code) in report.items[2..].iter().zip([
        "episode_not_found",
        "invalid_episode",
        "missing_episode",
        "multi_episode",
        "missing_episode",
        "conflicting_season",
    ]) {
        assert_eq!(item.issues[0].code, code, "{item:#?}");
        assert!(item.destination_path.is_none());
    }
    assert_eq!(*calls.borrow(), ["/3/tv/62745", "/3/tv/62745/season/2"]);
    let json = serde_json::to_value(&report).unwrap();
    let rows = &json["items"];
    assert_eq!(
        rows[0]["metadata"]["poster_url"],
        "https://image.tmdb.org/t/p/w342/danmachi-poster.jpg"
    );
    assert_eq!(
        rows[0]["metadata"]["episode_still_url"],
        "https://image.tmdb.org/t/p/w300/danmachi-s02e02.jpg"
    );
    assert_eq!(
        rows[1]["metadata"].get("episode_still_url"),
        Some(&Value::Null)
    );

    let report = make_plan(
        &mut client,
        &["TV/Severance (2022)/Season 01/Severance - 02 [1080p].mkv"],
        &Hints::default(),
    );
    assert_eq!(
        report.items[0].status,
        Status::Matched,
        "{:#?}",
        report.items[0]
    );
}

#[test]
fn unsupported_paths_and_conflicts_never_call_provider() {
    let (mut client, calls) = fixtures(None);
    let report = make_plan(
        &mut client,
        &[
            "Show.S01E01E02.mkv",
            "Show.S01E01-E03.mkv",
            "Show.S01E01+02.mkv",
            "Show.S01E01.S01E02.mkv",
            "Show_S01E01_S01E02.mkv",
            "Show.E02.mkv",
            "Daily.2024.02.15.mkv",
            "[Group] Naruto - 012 [1080p].mkv",
            "Severance/Season 02/S01E02.mkv",
            "Severance/Extras/S01E02.mkv",
            "Severance/Extras/Season 01/S01E02.mkv",
            "sample.mkv",
            "Arrival.srt",
            "TV/Season 01/",
            "Show.S٠١E٠٢.mkv",
        ],
        &Hints::default(),
    );
    let expected = [
        "multi_episode",
        "multi_episode",
        "multi_episode",
        "multi_episode",
        "multi_episode",
        "missing_season",
        "unsupported_numbering",
        "missing_season",
        "conflicting_season",
        "extra_or_disc",
        "extra_or_disc",
        "extra_or_disc",
        "subtitle_video_missing",
        "invalid_source",
    ];
    for (item, code) in report.items.iter().zip(expected) {
        assert_eq!(item.issues[0].code, code, "{item:#?}");
    }
    assert!(report.items[expected.len()].destination_path.is_none());
    assert!(
        calls.borrow().iter().all(|route| route.contains("٠")),
        "{:?}",
        calls.borrow()
    );
}

#[test]
fn explicit_episode_markers_allow_release_revisions() {
    let (mut client, _) = fixtures(None);
    let report = make_plan(
        &mut client,
        &[
            "[Judas] Koukaku Kidoutai - S01E01v2.mkv",
            "Severance - 1x02V3 [1080p].mkv",
            "Severance/Season 01/E03v4.mkv",
            "Severance - S01E04v2E05.mkv",
            "Severance - S01E04v2-05v3.mkv",
            "Severance - S01E04-05v2.mkv",
            "Severance - S01E04v2extra.mkv",
        ],
        &Hints {
            kind: Some(Kind::Tv),
            tmdb_id: Some(601),
            ..Hints::default()
        },
    );
    for (item, episode) in report.items[..3].iter().zip(1..=3) {
        assert_eq!(item.status, Status::Matched, "{item:#?}");
        assert!(
            matches!(&item.metadata, Some(crate::model::ResolvedMedia::Episode {
                season: 1, episode: n, ..
            }) if *n == episode),
            "{item:#?}"
        );
    }
    for item in &report.items[3..6] {
        assert_eq!(item.issues[0].code, "multi_episode", "{item:#?}");
        assert!(item.destination_path.is_none());
    }
    assert!(report.items[6].destination_path.is_none());
}

#[test]
fn episode_titles_allow_omitted_apostrophes_but_still_reject_wrong_order() {
    let (mut client, _) = fixtures(None);
    let paths = [
        "Solo Leveling - S01E01 - Im Used to It - 2160p HDR Ai Upscale -Mesc.mkv",
        "Solo Leveling - S01E03 - Its Like a Game - 2160p HDR Ai Upscale -Mesc.mkv",
        "Solo Leveling - S01E04 - Ive Gotta Get Stronger - 2160p HDR Ai Upscale -Mesc.mkv",
        "Solo Leveling - S01E07 - Lets See How Far I Can Go - 2160p HDR Ai Upscale -Mesc.mkv",
        "Solo Leveling - S01E09 - Youve Been Hiding Your Skills - 2160p HDR Ai Upscale -Mesc.mkv",
        "Solo Leveling - S01E01 - Its Like a Game - 2160p HDR Ai Upscale -Mesc.mkv",
    ];
    for hints in [
        Hints::default(),
        Hints {
            kind: Some(Kind::Tv),
            tmdb_id: Some(127532),
            ..Hints::default()
        },
    ] {
        let report = make_plan(&mut client, &paths, &hints);
        for (item, episode) in report.items[..5].iter().zip([1, 3, 4, 7, 9]) {
            assert_eq!(item.status, Status::Matched, "{item:#?}");
            assert!(
                item.destination_path
                    .as_ref()
                    .is_some_and(|path| path.ends_with(&format!("S01E{episode:02}.mkv"))),
                "{item:#?}"
            );
        }
        let wrong_order = &report.items[5];
        assert_eq!(wrong_order.status, Status::Ambiguous, "{wrong_order:#?}");
        assert_eq!(wrong_order.issues[0].code, "episode_title_conflict");
        assert!(wrong_order.destination_path.is_none());
    }
}

#[test]
fn split_seasons_keep_group_coordinates_and_validate_episode_identity() {
    for tmdb_id in [None, Some(601)] {
        let (mut client, calls) = fixtures(None);
        let report = make_plan(
            &mut client,
            &[
                "Severance - S03E01 - The You You Are.mkv",
                "Severance - S03E02 - Tokyo Colony No 1-Part 2.mkv",
                "Severance - S03E03 - Original title.mkv",
                "Severance - S03E02 - Tokyo Colony No 1-Part 3.mkv",
                "Severance - S03E99.mkv",
            ],
            &Hints {
                kind: Some(Kind::Tv),
                tmdb_id,
                split_seasons: true,
                ..Hints::default()
            },
        );
        for (index, id) in [614, 615].into_iter().enumerate() {
            let item = &report.items[index];
            assert_eq!(item.status, Status::Matched, "{item:#?}");
            assert!(
                matches!(&item.metadata, Some(crate::model::ResolvedMedia::Episode {
                season: 3, episode, episode_tmdb_id, ..
            }) if *episode == index as u32 + 1 && *episode_tmdb_id == id)
            );
            assert!(
                item.destination_path
                    .as_ref()
                    .is_some_and(|path| path.contains("/Season 03/"))
            );
        }
        for (item, code) in report.items[2..].iter().zip([
            "episode_order_conflict",
            "episode_title_conflict",
            "split_episode_not_found",
        ]) {
            assert_eq!(item.issues[0].code, code, "{item:#?}");
            assert!(item.destination_path.is_none());
        }
        assert_eq!(
            calls
                .borrow()
                .iter()
                .filter(|url| url.contains("/episode_group"))
                .count(),
            3
        );
    }
}

#[test]
fn revision_suffix_preserves_the_episode_and_requires_season_context() {
    let (mut client, calls) = fixtures(None);
    let path = "[sam] Dungeon ni Deai wo Motomeru no wa Machigatteiru Darou ka III - 02v2 [BD 1080p FLAC] [43CDBF15].mkv";
    let no_season = Hints {
        kind: Some(Kind::Tv),
        tmdb_id: Some(601),
        ..Hints::default()
    };
    let report = make_plan(&mut client, &[path], &no_season);
    assert_eq!(report.items[0].issues[0].code, "missing_season");
    assert!(calls.borrow().is_empty());

    let hints = Hints {
        season: Some(1),
        ..no_season
    };
    let report = make_plan(
        &mut client,
        &[path, "Show - 02v2-03.mkv", "Show - 03V12.mkv"],
        &hints,
    );
    for (index, episode) in [(0, 2), (2, 3)] {
        let item = &report.items[index];
        assert!(
            matches!(&item.metadata, Some(crate::model::ResolvedMedia::Episode {
                season: 1, episode: n, ..
            }) if *n == episode),
            "{item:#?}"
        );
        assert_eq!(item.status, Status::Matched);
    }
    assert!(report.items[1].destination_path.is_none());
}

#[test]
fn batch_inference_is_local_and_order_independent() {
    let (mut client, _) = fixtures(None);
    let paths = [
        "Bundle/Severance.S01E01.mkv",
        "Bundle/Severance.S01E02.mkv",
        "Bundle/S01E03.mkv",
        "Downloads/S01E04.mkv",
    ];
    let report = make_plan(&mut client, &paths, &Hints::default());
    assert_eq!(
        report.items[2].status,
        Status::Matched,
        "{:#?}",
        report.items
    );
    assert_eq!(report.items[2].issues[0].code, "batch_consensus");
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(
        json["items"][2]["metadata"]["poster_url"],
        "https://image.tmdb.org/t/p/w342/severance-poster.jpg"
    );
    assert_eq!(
        json["items"][2]["metadata"]["episode_still_url"],
        "https://image.tmdb.org/t/p/w300/in-perpetuity.jpg"
    );
    assert_eq!(report.items[3].status, Status::Unmatched);
    let (mut client, _) = fixtures(None);
    let reversed = make_plan(
        &mut client,
        &paths.into_iter().rev().collect::<Vec<_>>(),
        &Hints::default(),
    );
    for (a, b) in report.items.iter().zip(reversed.items.iter().rev()) {
        assert_eq!(
            serde_json::to_value(a).unwrap(),
            serde_json::to_value(b).unwrap()
        );
    }
    let mixed = make_plan(
        &mut client,
        &[
            "Bundle/Severance.S01E01.mkv",
            "Bundle/Severance.S01E02.mkv",
            "Bundle/S01E03.mkv",
            "Bundle/Andor.S01E04.mkv",
        ],
        &Hints::default(),
    );
    assert_eq!(mixed.items[2].status, Status::Unmatched);
    let duplicate_encodes = make_plan(
        &mut client,
        &[
            "Bundle/Severance.S01E01.mkv",
            "Bundle/Severance.S01E01.mp4",
            "Bundle/S01E03.mkv",
        ],
        &Hints::default(),
    );
    assert_eq!(duplicate_encodes.items[2].status, Status::Unmatched);
    let conflicting_season = make_plan(
        &mut client,
        &[
            "Bundle/Season 01/Severance.S01E01.mkv",
            "Bundle/Season 01/Severance.S01E02.mkv",
            "Bundle/Season 01/S01E03.mkv",
            "Bundle/Season 01/Severance.S02E04.mkv",
        ],
        &Hints::default(),
    );
    assert_eq!(conflicting_season.items[2].status, Status::Unmatched);
    assert_eq!(
        conflicting_season.items[3].issues[0].code,
        "conflicting_season"
    );
}

#[test]
fn trustworthy_folder_years_help_but_conflicts_block_batch_inference() {
    let (mut client, _) = fixtures(None);
    let report = make_plan(
        &mut client,
        &[
            "Movies/Arrival (2016)/Arrival.mkv",
            "Movies/Arrival (1996)/Arrival (2016).mp4",
            "TV/Severance (2022)/Season 01/Severance.S01E02.Half.Loop.1080p.mkv",
            "Bundle/Severance (2022).S01E01.mkv",
            "Bundle/Severance (2022).S01E02.mp4",
            "Bundle/Severance (2021).S01E04.mkv",
            "Bundle/S01E03.mkv",
        ],
        &Hints::default(),
    );
    assert_eq!(report.items[0].score, Some(95));
    assert_eq!(report.items[1].issues[0].code, "conflicting_year");
    assert_eq!(
        report.items[2].status,
        Status::Matched,
        "{:#?}",
        report.items[2]
    );
    assert_eq!(report.items[6].status, Status::Unmatched);
}

#[test]
fn explicit_search_hints_only_make_claims_backed_by_metadata() {
    let (mut client, _) = fixtures(None);
    let hints = Hints {
        kind: Some(Kind::Movie),
        title: Some("Arrival".into()),
        year: Some(2016),
        ..Hints::default()
    };
    let report = make_plan(
        &mut client,
        &["unlabeled.mkv", "Arrival (1996).mkv"],
        &hints,
    );
    assert_eq!(report.items[0].score, Some(90));
    assert_eq!(report.items[1].issues[0].code, "conflicting_year");
}

#[test]
fn collisions_clear_every_destination_but_preserve_metadata() {
    let (mut client, _) = fixtures(None);
    let report = make_plan(
        &mut client,
        &["Arrival (2016).MKV", "Arrival (2016).mkv"],
        &Hints::default(),
    );
    for item in &report.items {
        assert_eq!(item.status, Status::Error);
        assert_eq!(item.issues[0].code, "destination_collision");
        assert!(item.destination_path.is_none());
        assert!(item.metadata.is_some());
        assert_eq!(item.score, Some(90));
    }
}

#[test]
fn subtitle_sidecars_follow_the_rendered_video_without_lookups() {
    let (mut client, calls) = fixtures(None);
    let report = plan(
        [
            "Release/Severance.S01E02.en.SDH.SRT",
            "Release/Severance.S01E02.mkv",
            "Release/Severance.S01E02.ass",
            "Release/Severance.S01E02.zh-Hant-TW.forced.vtt",
            "Other/Severance.S01E02.srt",
            "Release/Severance.S01E02.flac",
        ]
        .map(str::to_owned)
        .to_vec(),
        &Hints {
            kind: Some(Kind::Tv),
            tmdb_id: Some(601),
            ..Hints::default()
        },
        &Template::parse(MOVIE_DEFAULT, false).unwrap(),
        &Template::parse(
            "{show}/S{season:02}E{episode:02} - {episode_title}.{ext}",
            true,
        )
        .unwrap(),
        &mut client,
    );
    let items = &report.items;
    for (index, expected) in [
        (0, "Severance/S01E02 - Half Loop.en.SDH.SRT"),
        (2, "Severance/S01E02 - Half Loop.ass"),
        (3, "Severance/S01E02 - Half Loop.zh-Hant-TW.forced.vtt"),
    ] {
        assert_eq!(items[index].destination_path.as_deref(), Some(expected));
        assert_eq!(
            items[index].sidecar_of.as_deref(),
            Some(items[1].source_path.as_str())
        );
        assert_eq!(items[index].status, Status::Matched);
        assert!(items[index].metadata.is_none());
    }
    assert_eq!(items[4].issues[0].code, "subtitle_video_missing");
    assert_eq!(items[5].issues[0].code, "unsupported_extension");
    assert_eq!(*calls.borrow(), ["/3/tv/601", "/3/tv/601/season/1"]);
}

#[test]
fn subtitle_sidecars_abstain_on_ambiguous_unresolved_or_colliding_paths() {
    let (mut client, _) = fixtures(None);
    let report = make_plan(
        &mut client,
        &[
            "Dune (2021).mkv",
            "Dune (2021).en.srt",
            "Arrival (2016).mkv",
            "Arrival (2016).en.srt",
            "Arrival (2016).EN.SRT",
        ],
        &Hints::default(),
    );
    let items = &report.items;
    assert_eq!(items[1].issues[0].code, "subtitle_video_unresolved");
    assert!(items[1].destination_path.is_none());
    assert_eq!(items[2].status, Status::Matched);
    for item in &items[3..] {
        assert_eq!(item.issues[0].code, "destination_collision");
        assert!(item.destination_path.is_none());
    }

    let report = make_plan(
        &mut client,
        &[
            "Arrival (2016).mkv",
            "Arrival (2016).mp4",
            "Arrival (2016).srt",
        ],
        &Hints::default(),
    );
    assert_eq!(report.items[2].issues[0].code, "subtitle_video_ambiguous");
    assert!(report.items[2].sidecar_of.is_none());

    let report = make_plan(
        &mut client,
        &[
            "a/Arrival (2016).mkv",
            "b/Arrival (2016).mkv",
            "a/Arrival (2016).srt",
        ],
        &Hints::default(),
    );
    assert_eq!(report.items[2].issues[0].code, "subtitle_video_unresolved");
    assert!(report.items[2].destination_path.is_none());
}
