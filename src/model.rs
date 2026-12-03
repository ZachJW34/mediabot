use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Movie,
    Tv,
}

impl Kind {
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Tv => "tv",
        }
    }
}

#[derive(Default)]
pub struct Hints {
    pub kind: Option<Kind>,
    pub title: Option<String>,
    pub year: Option<u16>,
    pub season: Option<u32>,
    pub tmdb_id: Option<u64>,
    pub split_seasons: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResolvedMedia {
    Movie {
        tmdb_id: u64,
        title: String,
        year: Option<u16>,
        poster_url: Option<String>,
    },
    Episode {
        show_tmdb_id: u64,
        episode_tmdb_id: u64,
        show_title: String,
        show_year: Option<u16>,
        season: u32,
        episode: u32,
        episode_title: Option<String>,
        poster_url: Option<String>,
        episode_still_url: Option<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    #[serde(rename = "type")]
    pub kind: Kind,
    pub tmdb_id: u64,
    pub title: String,
    pub year: Option<u16>,
    pub score: u16,
    pub reasons: Vec<&'static str>,
    pub eligible: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Matched,
    Ambiguous,
    Unmatched,
    Unsupported,
    Error,
}

#[derive(Debug, Serialize)]
pub struct Item {
    pub source_path: String,
    pub destination_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_of: Option<String>,
    pub status: Status,
    pub metadata: Option<ResolvedMedia>,
    pub score: Option<u16>,
    pub candidates: Vec<Candidate>,
    pub issues: Vec<Issue>,
}

impl Item {
    pub fn new(source_path: String) -> Self {
        Self {
            source_path,
            destination_path: None,
            sidecar_of: None,
            status: Status::Unmatched,
            metadata: None,
            score: None,
            candidates: Vec::new(),
            issues: Vec::new(),
        }
    }

    pub fn fail(&mut self, status: Status, issue: Issue) {
        self.status = status;
        self.issues.push(issue);
    }

    pub fn resolve(&mut self, media: ResolvedMedia, score: Option<u16>) {
        self.status = Status::Matched;
        self.metadata = Some(media);
        self.score = score;
    }
}

#[derive(Serialize)]
pub struct PlanReport {
    pub schema_version: u8,
    pub items: Vec<Item>,
}
