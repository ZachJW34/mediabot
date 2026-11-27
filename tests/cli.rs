use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    time::{Duration, SystemTime},
};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mediabot"));
    command.env_remove("TMDB_READ_TOKEN");
    command
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout is a single JSON document")
}

#[test]
fn offline_stdin_cache_and_stdout_contract() {
    let cache = tempfile::tempdir().unwrap();
    let version = cache.path().join("v1");
    fs::create_dir(&version).unwrap();
    let key = Sha256::digest(b"https://api.themoviedb.org/3/movie/102?language=en-US");
    let fixture: Value = serde_json::from_str(include_str!("fixtures/tmdb.json")).unwrap();
    let path = version.join(format!("{key:x}.json"));
    fs::write(&path, serde_json::to_vec(&fixture["/3/movie/102"]).unwrap()).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60))
        .unwrap();

    let mut child = cli()
        .args([
            "plan",
            "--offline",
            "--cache-dir",
            cache.path().to_str().unwrap(),
            "--stdin-json",
            "--type",
            "movie",
            "--tmdb-id",
            "102",
            "--movie-template",
            "{title}-{tmdb_id:05}.{ext}",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"["input/obfuscated.mkv"]"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let value = json(&output);
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["items"][0]["destination_path"], "Arrival-00102.mkv");
    assert_eq!(
        value["items"][0]["metadata"]["poster_url"],
        "https://image.tmdb.org/t/p/w342/arrival-poster.jpg"
    );
    assert_eq!(value["items"][0]["score"], Value::Null);
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("stale_cache")
    );
}

#[test]
fn mixed_failures_have_structured_issues_and_exit_one() {
    let cache = tempfile::tempdir().unwrap();
    let output = cli()
        .args([
            "plan",
            "--offline",
            "--cache-dir",
            cache.path().to_str().unwrap(),
            "--",
            "Arrival (2016).mkv",
            "Arrival.srt",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value = json(&output);
    assert_eq!(value["items"][0]["issues"][0]["code"], "offline_cache_miss");
    assert_eq!(
        value["items"][1]["issues"][0]["code"],
        "subtitle_video_missing"
    );
    assert!(fs::read_dir(cache.path()).unwrap().next().is_none());
}

#[test]
fn invalid_invocations_do_not_emit_partial_json() {
    for args in [
        vec!["plan", "--tmdb-id", "102", "a.mkv"],
        vec!["plan", "--offline", "--no-cache", "a.mkv"],
        vec!["plan", "--type", "movie", "--season", "2", "a.mkv"],
        vec!["plan", "--movie-template", "../{title}.mkv", "a.mkv"],
        vec!["plan", "--stdin-json", "a.mkv"],
    ] {
        let output = cli().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn missing_token_is_required_only_for_uncached_lookups() {
    let output = cli()
        .args(["plan", "--no-cache", "Arrival (2016).mkv"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        json(&output)["items"][0]["issues"][0]["code"],
        "missing_tmdb_token"
    );
}

#[test]
#[ignore = "requires TMDB_READ_TOKEN and network access"]
fn live_tmdb_smoke() {
    let token = std::env::var("TMDB_READ_TOKEN")
        .expect("set TMDB_READ_TOKEN before running the smoke test");
    let output = cli()
        .env("TMDB_READ_TOKEN", token)
        .args([
            "plan",
            "--no-cache",
            "--type",
            "movie",
            "--tmdb-id",
            "329865",
            "--",
            "Arrival (2016).mkv",
        ])
        .output()
        .unwrap();
    let value = json(&output);
    assert_eq!(output.status.code(), Some(0), "{value}");
    assert_eq!(
        value["items"][0]["destination_path"],
        "Movies/Arrival (2016)/Arrival (2016).mkv"
    );
}
