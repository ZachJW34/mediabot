mod format;
mod matching;
mod model;
mod parse;
mod sidecar;
#[cfg(test)]
mod tests;
mod tmdb;

use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::{
    format::{MOVIE_DEFAULT, TV_DEFAULT, Template},
    model::{Hints, Kind, Status},
    tmdb::Tmdb,
};

#[derive(Parser)]
#[command(version, about = "Propose media paths without touching media files")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Match paths against TMDB and emit one JSON plan.
    Plan(PlanArgs),
    /// Display metadata provider credits.
    Credits,
}

#[derive(Clone, Copy, ValueEnum)]
enum MediaType {
    Movie,
    Tv,
}

impl From<MediaType> for Kind {
    fn from(value: MediaType) -> Self {
        match value {
            MediaType::Movie => Self::Movie,
            MediaType::Tv => Self::Tv,
        }
    }
}

#[derive(Args)]
struct PlanArgs {
    /// Source paths (need not exist).
    #[arg(value_name = "PATH", required_unless_present = "stdin_json")]
    paths: Vec<String>,
    /// Read a JSON array of paths on stdin.
    #[arg(long, conflicts_with = "paths")]
    stdin_json: bool,
    /// Constrain media type for this invocation.
    #[arg(long = "type", value_enum)]
    kind: Option<MediaType>,
    /// Use this title when searching.
    #[arg(long)]
    title: Option<String>,
    /// Movie release year or show premiere year.
    #[arg(long, value_parser = clap::value_parser!(u16).range(1870..=2199))]
    year: Option<u16>,
    /// Supply a TV season for E02 or Title - 02 filenames (0 for specials).
    #[arg(long)]
    season: Option<u32>,
    /// TMDB movie or show ID; bypass title search.
    #[arg(long, requires = "kind", value_parser = clap::value_parser!(u64).range(1..))]
    tmdb_id: Option<u64>,
    /// Use TMDB's Seasons episode groups instead of its default episode order.
    #[arg(long)]
    split_seasons: bool,
    /// Relative output template for movies.
    #[arg(long, default_value = MOVIE_DEFAULT)]
    movie_template: String,
    /// Relative output template for TV episodes.
    #[arg(long, default_value = TV_DEFAULT)]
    tv_template: String,
    /// Override the OS metadata cache directory.
    #[arg(long, conflicts_with = "no_cache")]
    cache_dir: Option<PathBuf>,
    /// Read cached TMDB responses only, including stale responses.
    #[arg(long, conflicts_with = "no_cache")]
    offline: bool,
    /// Disable all disk cache reads and writes.
    #[arg(long)]
    no_cache: bool,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Credits => {
            println!(
                "Metadata from TMDB (https://www.themoviedb.org).\n\
                 This product uses the TMDB API but is not endorsed or certified by TMDB.\n\
                 See CREDITS.md and assets/tmdb-logo.svg in the release archive."
            );
            ExitCode::SUCCESS
        }
        Command::Plan(args) => match run_plan(args) {
            Ok(code) => code,
            Err(message) => {
                eprintln!("mediabot: {message}");
                ExitCode::from(2)
            }
        },
    }
}

fn run_plan(args: PlanArgs) -> Result<ExitCode, String> {
    let movie = Template::parse(&args.movie_template, false)
        .map_err(|e| format!("invalid --movie-template: {e}"))?;
    let tv = Template::parse(&args.tv_template, true)
        .map_err(|e| format!("invalid --tv-template: {e}"))?;
    let kind = args.kind.map(Kind::from);
    if kind == Some(Kind::Movie) && args.season.is_some() {
        return Err("--season conflicts with --type movie".into());
    }
    if kind == Some(Kind::Movie) && args.split_seasons {
        return Err("--split-seasons conflicts with --type movie".into());
    }
    if args
        .title
        .as_ref()
        .is_some_and(|s| parse::normalize(s).is_empty())
    {
        return Err("--title must contain usable title text".into());
    }
    let hints = Hints {
        kind,
        title: args.title.map(|s| s.trim().to_owned()),
        year: args.year,
        season: args.season,
        tmdb_id: args.tmdb_id,
        split_seasons: args.split_seasons,
    };
    let paths: Vec<String> = if args.stdin_json {
        serde_json::from_reader(io::BufReader::new(io::stdin().lock()))
            .map_err(|e| format!("stdin must contain a JSON array of path strings: {e}"))?
    } else {
        args.paths
    };
    let cache = if args.no_cache {
        None
    } else {
        args.cache_dir
            .or_else(|| dirs::cache_dir().map(|dir| dir.join("mediabot")))
    };
    if !args.no_cache && cache.is_none() {
        if args.offline {
            return Err("cannot determine cache directory; supply --cache-dir".into());
        }
        eprintln!("mediabot: no OS cache directory; continuing without a disk cache");
    }
    let token = if args.offline {
        None
    } else {
        env::var("TMDB_READ_TOKEN").ok()
    };
    let mut tmdb = Tmdb::new(cache, args.offline, token);
    let report = matching::plan(paths, &hints, &movie, &tv, &mut tmdb);
    for issue in tmdb.diagnostics {
        eprintln!("mediabot: {}: {}", issue.code, issue.message);
    }
    let unresolved = report
        .items
        .iter()
        .any(|item| item.status != Status::Matched);
    let stdout = io::stdout().lock();
    let mut stdout = io::BufWriter::new(stdout);
    serde_json::to_writer(&mut stdout, &report).map_err(|e| format!("cannot write plan: {e}"))?;
    stdout
        .write_all(b"\n")
        .and_then(|()| stdout.flush())
        .map_err(|e| format!("cannot write plan: {e}"))?;
    Ok(ExitCode::from(u8::from(unresolved)))
}
