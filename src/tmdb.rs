use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::{StatusCode, Url, blocking::Client};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::model::{Issue, Kind};

const BASE: &str = "https://api.themoviedb.org/3";
const IMAGE_BASE: &str = "https://image.tmdb.org/t/p";
const MAX_BODY: u64 = 8 * 1024 * 1024;
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const PAGE_LIMIT: u32 = 2;

#[derive(Clone, Debug)]
pub struct Title {
    pub kind: Kind,
    pub id: u64,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<u16>,
    pub poster_url: Option<String>,
}

pub struct SearchResults {
    pub titles: Vec<Title>,
    pub truncated: bool,
}

#[derive(Clone)]
pub struct EpisodeInfo {
    pub id: u64,
    pub name: Option<String>,
    pub still_url: Option<String>,
}

#[derive(Deserialize)]
struct MovieResponse {
    id: u64,
    title: String,
    original_title: Option<String>,
    release_date: Option<String>,
    #[serde(default, deserialize_with = "artwork_path")]
    poster_path: Option<String>,
}

#[derive(Deserialize)]
struct ShowResponse {
    id: u64,
    name: String,
    original_name: Option<String>,
    first_air_date: Option<String>,
    #[serde(default, deserialize_with = "artwork_path")]
    poster_path: Option<String>,
}

#[derive(Deserialize)]
struct Page<T> {
    page: u32,
    total_pages: u32,
    results: Vec<T>,
}

#[derive(Deserialize)]
struct SeasonResponse {
    season_number: u32,
    episodes: Vec<EpisodeResponse>,
}

#[derive(Deserialize)]
struct EpisodeResponse {
    id: u64,
    season_number: u32,
    episode_number: u32,
    name: Option<String>,
    #[serde(default, deserialize_with = "artwork_path")]
    still_path: Option<String>,
}

#[derive(Deserialize)]
struct EpisodeGroupIndex {
    results: Vec<EpisodeGroupSummary>,
}

#[derive(Deserialize)]
struct EpisodeGroupSummary {
    id: String,
    #[serde(rename = "type")]
    kind: u32,
}

#[derive(Deserialize)]
struct EpisodeGroup {
    id: String,
    groups: Vec<GroupSeason>,
}

#[derive(Deserialize)]
struct GroupSeason {
    order: u32,
    episodes: Vec<GroupEpisode>,
}

#[derive(Deserialize)]
struct GroupEpisode {
    order: u32,
    #[serde(flatten)]
    info: EpisodeResponse,
}

type EpisodeOrder = HashMap<(u32, u32), EpisodeInfo>;

fn artwork_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    // Optional artwork should not make otherwise usable matching metadata fail decoding.
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(path) => Some(path),
        _ => None,
    })
}

fn image_url(path: Option<String>, size: &str) -> Option<String> {
    let path = path?;
    let (stem, extension) = path.strip_prefix('/')?.rsplit_once('.')?;
    if stem.is_empty()
        || extension.is_empty()
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || !extension.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(format!("{IMAGE_BASE}/{size}{path}"))
}

fn present(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}

fn year(value: Option<String>) -> Option<u16> {
    let (prefix, _) = value.as_deref()?.split_once('-')?;
    if prefix.len() != 4 || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    prefix.parse::<u16>().ok().filter(|year| *year > 0)
}

impl From<MovieResponse> for Title {
    fn from(movie: MovieResponse) -> Self {
        Self {
            kind: Kind::Movie,
            id: movie.id,
            name: movie.title,
            original_name: present(movie.original_title),
            year: year(movie.release_date),
            poster_url: image_url(movie.poster_path, "w342"),
        }
    }
}

impl From<ShowResponse> for Title {
    fn from(show: ShowResponse) -> Self {
        Self {
            kind: Kind::Tv,
            id: show.id,
            name: show.name,
            original_name: present(show.original_name),
            year: year(show.first_air_date),
            poster_url: image_url(show.poster_path, "w342"),
        }
    }
}

type Transport = Box<dyn FnMut(&Url) -> Result<Vec<u8>, Issue>>;

pub struct Tmdb {
    cache: Option<PathBuf>,
    transport: Option<Transport>,
    memory: HashMap<Url, Result<Vec<u8>, Issue>>,
    seasons: HashMap<(u64, u32), HashMap<u32, EpisodeInfo>>,
    split_orders: HashMap<u64, Result<Vec<EpisodeOrder>, Issue>>,
    stopped: Option<Issue>,
    pub diagnostics: Vec<Issue>,
}

impl Tmdb {
    pub fn new(cache: Option<PathBuf>, offline: bool, token: Option<String>) -> Self {
        let transport: Option<Transport> = if offline {
            None
        } else {
            let mut client = None;
            Some(Box::new(move |url| {
                let token = token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        Issue::new(
                            "missing_tmdb_token",
                            "set TMDB_READ_TOKEN for uncached online lookups",
                        )
                    })?;
                if client.is_none() {
                    client = Some(
                        Client::builder()
                            .connect_timeout(Duration::from_secs(5))
                            .timeout(Duration::from_secs(12))
                            .redirect(reqwest::redirect::Policy::none())
                            .user_agent(concat!("mediabot/", env!("CARGO_PKG_VERSION")))
                            .build()
                            .map_err(|_| {
                                Issue::new("tmdb_client", "could not initialize HTTP client")
                            })?,
                    );
                }
                let response = client
                    .as_ref()
                    .unwrap()
                    .get(url.clone())
                    .bearer_auth(token)
                    .send()
                    .map_err(|e| {
                        Issue::new(
                            "tmdb_transport",
                            if e.is_timeout() {
                                "TMDB request timed out"
                            } else {
                                "could not complete TMDB request"
                            },
                        )
                    })?;
                check_status(response.status())?;
                let mut data = Vec::new();
                response
                    .take(MAX_BODY + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| Issue::new("tmdb_transport", "could not read TMDB response"))?;
                if data.len() as u64 > MAX_BODY {
                    return Err(Issue::new(
                        "tmdb_response",
                        "TMDB response exceeds size limit",
                    ));
                }
                Ok(data)
            }))
        };
        Self::with_transport(cache, transport)
    }

    pub(crate) fn with_transport(cache: Option<PathBuf>, transport: Option<Transport>) -> Self {
        Self {
            cache,
            transport,
            memory: HashMap::new(),
            seasons: HashMap::new(),
            split_orders: HashMap::new(),
            stopped: None,
            diagnostics: Vec::new(),
        }
    }

    pub fn search(&mut self, kind: Kind, title: &str) -> Result<SearchResults, Issue> {
        let mut titles = Vec::new();
        let mut total = 0;
        for page in 1..=PAGE_LIMIT {
            let url = url(
                &format!("/search/{}", kind.endpoint()),
                &[
                    ("include_adult", "false"),
                    ("page", &page.to_string()),
                    ("query", title),
                ],
            );
            match kind {
                Kind::Movie => {
                    let reply =
                        self.get(url, |reply: Page<MovieResponse>| check_page(reply, page))?;
                    total = total.max(reply.total_pages);
                    titles.extend(reply.results.into_iter().map(Title::from));
                }
                Kind::Tv => {
                    let reply =
                        self.get(url, |reply: Page<ShowResponse>| check_page(reply, page))?;
                    total = total.max(reply.total_pages);
                    titles.extend(reply.results.into_iter().map(Title::from));
                }
            }
            if page >= total {
                break;
            }
        }
        Ok(SearchResults {
            titles,
            truncated: total > PAGE_LIMIT,
        })
    }

    pub fn details(&mut self, kind: Kind, id: u64) -> Result<Title, Issue> {
        let url = url(&format!("/{}/{id}", kind.endpoint()), &[]);
        match kind {
            Kind::Movie => self.get(url, |movie: MovieResponse| check_title(movie.into(), id)),
            Kind::Tv => self.get(url, |show: ShowResponse| check_title(show.into(), id)),
        }
    }

    pub fn episode(
        &mut self,
        id: u64,
        season: u32,
        episode: u32,
    ) -> Result<Option<EpisodeInfo>, Issue> {
        let key = (id, season);
        if let Some(episodes) = self.seasons.get(&key) {
            return Ok(episodes.get(&episode).cloned());
        }
        let url = url(&format!("/tv/{id}/season/{season}"), &[]);
        let episodes = match self.get(url, |reply: SeasonResponse| checked_episodes(reply, season))
        {
            Ok(episodes) => episodes,
            Err(e) if e.code == "tmdb_not_found" => return Ok(None),
            Err(e) => return Err(e),
        };
        let result = episodes.get(&episode).cloned();
        self.seasons.insert(key, episodes);
        Ok(result)
    }

    pub fn episode_in_order(
        &mut self,
        id: u64,
        season: u32,
        episode: u32,
        split_seasons: bool,
    ) -> Result<Option<EpisodeInfo>, Issue> {
        if split_seasons {
            self.split_episode(id, season, episode)
        } else {
            self.episode(id, season, episode)
        }
    }

    fn split_episode(
        &mut self,
        id: u64,
        season: u32,
        episode: u32,
    ) -> Result<Option<EpisodeInfo>, Issue> {
        if !self.split_orders.contains_key(&id) {
            let orders = self.load_split_orders(id);
            self.split_orders.insert(id, orders);
        }
        let orders = self.split_orders[&id].as_ref().map_err(Clone::clone)?;
        let mut found = orders
            .iter()
            .filter_map(|order| order.get(&(season, episode)));
        let first = found.next();
        if let Some(first) = first
            && found.any(|other| other.id != first.id)
        {
            return Err(Issue::new(
                "episode_order_conflict",
                "TMDB's Seasons episode groups disagree on this episode",
            ));
        }
        Ok(first.cloned())
    }

    fn load_split_orders(&mut self, id: u64) -> Result<Vec<EpisodeOrder>, Issue> {
        let index = self.get(
            url(&format!("/tv/{id}/episode_groups"), &[]),
            |reply: EpisodeGroupIndex| Ok(reply),
        )?;
        // TMDB group type 6 is "TV"; it represents conventional split seasons.
        let mut groups: Vec<_> = index
            .results
            .into_iter()
            .filter(|group| group.kind == 6)
            .collect();
        groups.sort_by(|a, b| a.id.cmp(&b.id));
        groups.dedup_by(|a, b| a.id == b.id);
        if groups.len() > 8 {
            return Err(Issue::new(
                "episode_order_conflict",
                "too many TMDB season orders to verify",
            ));
        }
        groups
            .into_iter()
            .map(|group| {
                if group.id.is_empty() || !group.id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                {
                    return Err(Issue::new(
                        "tmdb_response",
                        "TMDB returned an invalid episode group ID",
                    ));
                }
                self.get(
                    url(&format!("/tv/episode_group/{}", group.id), &[]),
                    |reply: EpisodeGroup| checked_episode_group(reply, &group.id),
                )
            })
            .collect()
    }

    fn get<T: DeserializeOwned, U>(
        &mut self,
        url: Url,
        validate: impl Fn(T) -> Result<U, Issue>,
    ) -> Result<U, Issue> {
        let decode = |bytes: &[u8]| {
            serde_json::from_slice::<T>(bytes)
                .map_err(|_| {
                    Issue::new(
                        "tmdb_response",
                        format!("invalid TMDB response for {}", url.path()),
                    )
                })
                .and_then(&validate)
        };
        if let Some(entry) = self.memory.get(&url) {
            return match entry {
                Ok(bytes) => decode(bytes),
                Err(error) => Err(error.clone()),
            };
        }

        let offline = self.transport.is_none();
        let cache_path = self.cache.as_deref().map(|root| key_path(root, &url));
        if let Some(path) = &cache_path {
            match read_cache(path, offline) {
                Ok(Some((bytes, fresh))) => match decode(&bytes) {
                    Ok(parsed) => {
                        if !fresh {
                            self.diagnostics.push(Issue::new(
                                "stale_cache",
                                format!("using stale cache for {}", url.path()),
                            ));
                        }
                        self.memory.insert(url, Ok(bytes));
                        return Ok(parsed);
                    }
                    Err(_) if offline => {
                        return Err(Issue::new(
                            "offline_cache_invalid",
                            format!("invalid cached response for {}", url.path()),
                        ));
                    }
                    Err(_) => self.diagnostics.push(Issue::new(
                        "cache_invalid",
                        format!("ignoring invalid cached response for {}", url.path()),
                    )),
                },
                Ok(None) => {}
                Err(_) if offline => {
                    return Err(Issue::new(
                        "offline_cache_invalid",
                        format!("could not read cached response for {}", url.path()),
                    ));
                }
                Err(_) => self.diagnostics.push(Issue::new(
                    "cache_read",
                    format!("could not read cached response for {}", url.path()),
                )),
            }
        }

        let result = (|| {
            if let Some(issue) = &self.stopped {
                return Err(issue.clone());
            }
            let transport = self.transport.as_mut().ok_or_else(|| {
                Issue::new(
                    "offline_cache_miss",
                    format!("no cached response for {}", url.path()),
                )
            })?;
            let bytes = transport(&url)?;
            let parsed = decode(&bytes)?;
            if let Some(path) = &cache_path
                && write_cache(path, &bytes).is_err()
            {
                self.diagnostics.push(Issue::new(
                    "cache_write",
                    format!("could not cache response for {}", url.path()),
                ));
            }
            Ok((parsed, bytes))
        })();
        match result {
            Ok((parsed, bytes)) => {
                self.memory.insert(url, Ok(bytes));
                Ok(parsed)
            }
            Err(issue) => {
                if matches!(
                    issue.code,
                    "tmdb_rate_limited" | "tmdb_auth" | "missing_tmdb_token"
                ) {
                    self.stopped = Some(issue.clone());
                }
                self.memory.insert(url, Err(issue.clone()));
                Err(issue)
            }
        }
    }
}

fn check_status(status: StatusCode) -> Result<(), Issue> {
    match status {
        StatusCode::NOT_FOUND => Err(Issue::new("tmdb_not_found", "TMDB resource was not found")),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Issue::new(
            "tmdb_auth",
            "TMDB rejected the request; verify TMDB_READ_TOKEN",
        )),
        StatusCode::TOO_MANY_REQUESTS => Err(Issue::new(
            "tmdb_rate_limited",
            "TMDB rate limit reached; retry later",
        )),
        _ if !status.is_success() => Err(Issue::new(
            "tmdb_http",
            format!("TMDB returned HTTP {status}"),
        )),
        _ => Ok(()),
    }
}

fn check_page<T>(reply: Page<T>, page: u32) -> Result<Page<T>, Issue> {
    if reply.page != page {
        return Err(Issue::new(
            "tmdb_response",
            "TMDB returned the wrong search page",
        ));
    }
    Ok(reply)
}

fn check_title(title: Title, id: u64) -> Result<Title, Issue> {
    if title.id != id || title.name.trim().is_empty() {
        return Err(Issue::new(
            "tmdb_response",
            "TMDB details returned an unexpected identity",
        ));
    }
    Ok(title)
}

fn checked_episodes(
    reply: SeasonResponse,
    season: u32,
) -> Result<HashMap<u32, EpisodeInfo>, Issue> {
    if reply.season_number != season {
        return Err(Issue::new(
            "tmdb_response",
            "TMDB returned the wrong season",
        ));
    }
    let mut episodes = HashMap::new();
    for entry in reply.episodes {
        if entry.season_number != season
            || entry.id == 0
            || episodes
                .insert(
                    entry.episode_number,
                    EpisodeInfo {
                        id: entry.id,
                        name: present(entry.name),
                        still_url: image_url(entry.still_path, "w300"),
                    },
                )
                .is_some()
        {
            return Err(Issue::new(
                "tmdb_response",
                "TMDB returned inconsistent episode data",
            ));
        }
    }
    Ok(episodes)
}

fn checked_episode_group(reply: EpisodeGroup, id: &str) -> Result<EpisodeOrder, Issue> {
    let invalid = || {
        Issue::new(
            "tmdb_response",
            "TMDB returned inconsistent episode group data",
        )
    };
    if reply.id != id {
        return Err(invalid());
    }
    let mut episodes = HashMap::new();
    let mut seasons = std::collections::HashSet::new();
    for season in reply.groups {
        if !seasons.insert(season.order) {
            return Err(invalid());
        }
        for entry in season.episodes {
            let number = entry.order.checked_add(1).ok_or_else(invalid)?;
            if entry.info.id == 0
                || episodes
                    .insert(
                        (season.order, number),
                        EpisodeInfo {
                            id: entry.info.id,
                            name: present(entry.info.name),
                            still_url: image_url(entry.info.still_path, "w300"),
                        },
                    )
                    .is_some()
            {
                return Err(invalid());
            }
        }
    }
    Ok(episodes)
}
fn url(endpoint: &str, params: &[(&str, &str)]) -> Url {
    let mut url = Url::parse(&format!("{BASE}{endpoint}")).expect("valid static TMDB base URL");
    let mut params = params.to_vec();
    params.push(("language", "en-US"));
    params.sort_unstable();
    url.query_pairs_mut().extend_pairs(params);
    url
}

fn key_path(root: &Path, url: &Url) -> PathBuf {
    let key = Sha256::digest(url.as_str().as_bytes());
    root.join("v1").join(format!("{key:x}.json"))
}

fn read_cache(path: &Path, allow_stale: bool) -> io::Result<Option<(Vec<u8>, bool)>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid cache file",
        ));
    }
    let fresh = metadata
        .modified()?
        .elapsed()
        .is_ok_and(|age| age <= FRESH_FOR);
    if !fresh && !allow_stale {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BODY + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cache response too large",
        ));
    }
    Ok(Some((bytes, fresh)))
}

fn write_cache(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().expect("cache key always has a parent");
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::SystemTime};

    use super::*;

    const MOVIE: &[u8] = br#"{"id":102,"title":"Arrival","release_date":"2016-11-11"}"#;

    #[test]
    fn fresh_cache_is_reused_expired_cache_is_refreshed_and_corruption_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let path = key_path(&root, &url("/movie/102", &[]));
        let calls = Rc::new(Cell::new(0));
        let transport = || {
            let calls = calls.clone();
            Some(Box::new(move |_: &Url| {
                calls.set(calls.get() + 1);
                Ok(MOVIE.to_vec())
            }) as Transport)
        };
        assert_eq!(
            Tmdb::with_transport(Some(root.clone()), transport())
                .details(Kind::Movie, 102)
                .unwrap()
                .year,
            Some(2016)
        );
        assert_eq!(fs::read(&path).unwrap(), MOVIE);
        Tmdb::with_transport(Some(root.clone()), transport())
            .details(Kind::Movie, 102)
            .unwrap();
        assert_eq!(calls.get(), 1, "fresh cache avoids a request in a new run");
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - FRESH_FOR - Duration::from_secs(3600))
            .unwrap();
        Tmdb::with_transport(Some(root.clone()), transport())
            .details(Kind::Movie, 102)
            .unwrap();
        assert_eq!(calls.get(), 2);
        fs::write(&path, b"not-json").unwrap();
        let err = Tmdb::new(Some(root.clone()), true, None)
            .details(Kind::Movie, 102)
            .unwrap_err();
        assert_eq!(err.code, "offline_cache_invalid");
        let mut repair = Tmdb::with_transport(Some(root), transport());
        repair.details(Kind::Movie, 102).unwrap();
        assert_eq!(repair.diagnostics[0].code, "cache_invalid");
        assert_eq!(fs::read(&path).unwrap(), MOVIE);
    }

    #[test]
    fn structurally_and_semantically_invalid_responses_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        for response in [
            b"{}".as_slice(),
            br#"{"id":999,"title":"Wrong Movie"}"#,
            br#"{"id":102,"title":" "}"#,
        ] {
            let mut tmdb = Tmdb::with_transport(
                Some(dir.path().to_owned()),
                Some(Box::new(move |_| Ok(response.to_vec()))),
            );
            assert_eq!(
                tmdb.details(Kind::Movie, 102).unwrap_err().code,
                "tmdb_response"
            );
        }
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn auth_and_rate_limits_stop_uncached_calls_without_writing_failures() {
        for (status, code) in [
            (StatusCode::UNAUTHORIZED, "tmdb_auth"),
            (StatusCode::FORBIDDEN, "tmdb_auth"),
            (StatusCode::TOO_MANY_REQUESTS, "tmdb_rate_limited"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let calls = Rc::new(Cell::new(0));
            let sink = calls.clone();
            let mut tmdb = Tmdb::with_transport(
                Some(dir.path().to_owned()),
                Some(Box::new(move |_| {
                    sink.set(sink.get() + 1);
                    check_status(status)?;
                    unreachable!()
                })),
            );
            for id in [101, 102, 103] {
                assert_eq!(tmdb.details(Kind::Movie, id).unwrap_err().code, code);
            }
            assert_eq!(calls.get(), 1);
            assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
        }
    }
}
