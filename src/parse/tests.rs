use serde::Deserialize;

use super::{Hints, Pipeline, extract};

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Expected {
    Episode(u32, u32),
    Issue(String),
    NoEpisode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamingCase {
    path: String,
    season: Option<u32>,
    episode_title: Option<String>,
    expect: Expected,
}

fn outcome(pipeline: &Pipeline, path: &str, season: Option<u32>) -> (Expected, Option<String>) {
    let hints = Hints {
        season,
        ..Hints::default()
    };
    match extract(pipeline, path, &hints) {
        Ok(evidence) => (
            match evidence.coordinates {
                Some((season, episode)) => Expected::Episode(season, episode),
                None => Expected::NoEpisode,
            },
            evidence.episode_title,
        ),
        Err((_, issue)) => (Expected::Issue(issue.code.to_owned()), None),
    }
}

#[test]
fn naming_edge_cases() {
    let pipeline = Pipeline::new();
    let cases: Vec<NamingCase> =
        serde_json::from_str(include_str!("../../tests/fixtures/naming.json")).unwrap();
    for case in cases {
        let (actual, title) = outcome(&pipeline, &case.path, case.season);
        assert_eq!(
            actual, case.expect,
            "{} (season hint {:?})",
            case.path, case.season
        );
        if let Some(expected) = case.episode_title {
            assert_eq!(title.as_deref(), Some(expected.as_str()), "{}", case.path);
        }
    }
}

#[test]
fn generated_episode_names_keep_their_coordinates() {
    let pipeline = Pipeline::new();
    for (season, episode) in [(0, 1), (1, 7), (4, 12), (12, 105)] {
        for marker in [
            format!("S{season:02}E{episode:02}"),
            format!("s{season} e{episode}"),
            format!("{season}x{episode:02}"),
        ] {
            for prefix in ["Show.", "Show_", "[Group] 名探偵 - ", "Koukaku Kidoutai "] {
                for revision in ["", "v2", "V12"] {
                    for tail in [".mkv", " [1080p] [A1B2C3D4].MKV", ".WEB-DL.x265.mp4"] {
                        let path = format!("{prefix}{marker}{revision}{tail}");
                        assert_eq!(
                            outcome(&pipeline, &path, None).0,
                            Expected::Episode(season, episode),
                            "{path}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn generated_episode_ranges_are_never_single_episodes() {
    let pipeline = Pipeline::new();
    for first in ["S01E07", "s1e7", "1x07"] {
        for revision in ["", "v2", "V12"] {
            for continuation in ["E08", "-08", "+08v2", " - S01E08v3", ".S01E08"] {
                let path = format!("[Group] Show - {first}{revision}{continuation} [1080p].mkv");
                assert_eq!(
                    outcome(&pipeline, &path, None).0,
                    Expected::Issue("multi_episode".to_owned()),
                    "{path}"
                );
            }
        }
    }
}
