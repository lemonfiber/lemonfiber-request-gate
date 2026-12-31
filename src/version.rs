//! Whether a route's upstream runs a version the gate forwards to.
//!
//! A curator's route speaks `library.curate`, which its adapter answers for whatever the
//! curator runs. The media server is supported when the first number of its version is
//! one of the majors its route names. A route is asked on the first call that reaches it, and
//! again on the first call once its last answer is a minute old. An answer holds until the
//! route gives another or the core writes that route differently, so one that does not say its
//! version when asked again is taken at its last answer.
//!
//! Each route held back is kept in the configuration directory with its version and since
//! when, so both outlast a restart of the gate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::formats::gate::{File, Kind, Upstream, Upstreams};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use lemonfiber_ports::service::HeldBack;
use serde_json::Value;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::upstream::{Reach, Stop};
use crate::{files, jellyfin, plex};

/// How long after a route's upstream answered it is asked again.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// What one route's upstream answered.
#[derive(Debug, Clone)]
struct Found {
    /// The fingerprint of the route as it was when asked.
    asked_as: String,
    /// The route held back, where its media server runs a version it does not support.
    held: Option<HeldBack>,
    /// When it answered; none for an answer an earlier run of the gate was given.
    answered: Option<Instant>,
}

impl Found {
    /// Whether the answer is young enough to hold without asking again.
    fn fresh(&self) -> bool {
        self.answered
            .is_some_and(|answered| answered.elapsed() < ASKED_AGAIN_AFTER)
    }
}

/// One route held back, as it is kept: the fingerprint of the route and what is answered of
/// it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Kept {
    asked_as: String,
    held: HeldBack,
}

/// What each route's upstream answered last, the routes held back kept in `config`.
#[derive(Debug)]
pub(crate) struct Versions {
    config: PathBuf,
    found: Mutex<BTreeMap<String, Found>>,
}

impl Versions {
    /// What is kept in `config`, each route asked again on its next call; nothing where
    /// nothing is there or it cannot be read.
    pub(crate) fn kept_in(config: &Path) -> Self {
        let kept: Vec<Kept> = std::fs::read_to_string(config.join(File::HeldBack.name()))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let found = kept
            .into_iter()
            .map(|one| {
                let route = one.held.route.clone();
                let found = Found {
                    asked_as: one.asked_as,
                    held: Some(one.held),
                    answered: None,
                };
                (route, found)
            })
            .collect();
        Self {
            config: config.to_path_buf(),
            found: Mutex::new(found),
        }
    }

    /// Whether `reach`'s upstream runs a version the gate forwards to; where it does
    /// not, or cannot be asked, the answer the call gets instead.
    pub(crate) async fn supported(&self, reach: &Reach<'_>) -> Result<(), Response> {
        let upstream = reach.upstream;
        let asked_as = fingerprint(upstream);
        let known = self
            .found
            .lock()
            .await
            .get(&upstream.route)
            .filter(|found| found.asked_as == asked_as)
            .cloned();
        let held = match known {
            Some(found) if found.fresh() => found.held,
            known => match (asked(reach).await, known) {
                (Ok(outside), _) => self.answered(&upstream.route, asked_as, outside).await,
                (Err(_), Some(last)) => last.held,
                (Err(stop), None) => return Err(unanswered(stop)),
            },
        };
        held.map_or(Ok(()), |held| {
            Err(unsupported(named(upstream.kind), &held.version))
        })
    }

    /// Note that the upstream of `route`, asked as `asked_as`, answered, with its version
    /// where that is `outside` what the route supports, and answer the route held back where
    /// it is.
    async fn answered(
        &self,
        route: &str,
        asked_as: String,
        outside: Option<String>,
    ) -> Option<HeldBack> {
        let mut found = self.found.lock().await;
        let before = kept(&found);
        let since = found
            .get(route)
            .filter(|found| found.asked_as == asked_as)
            .and_then(|found| found.held.as_ref())
            .map_or_else(
                || lemonfiber_ports::Instant::from_seconds(files::now()),
                |held| held.since,
            );
        let held = outside.map(|version| HeldBack::of(route, &version, since));
        let answer = Found {
            asked_as,
            held: held.clone(),
            answered: Some(Instant::now()),
        };
        found.insert(route.to_owned(), answer);
        self.keep(&before, &found).await;
        held
    }

    /// Each of `upstreams` held back by its last answer, in their order; what was answered of
    /// a route that is not one of them any more is forgotten.
    pub(crate) async fn held_back(&self, upstreams: &[Upstream]) -> Vec<HeldBack> {
        let mut found = self.found.lock().await;
        let before = kept(&found);
        found.retain(|route, found| {
            upstreams
                .iter()
                .any(|one| one.route == *route && fingerprint(one) == found.asked_as)
        });
        self.keep(&before, &found).await;
        upstreams
            .iter()
            .filter_map(|one| found.get(&one.route)?.held.clone())
            .collect()
    }

    /// Write the routes `found` holds back, where they are no longer those held `before`.
    async fn keep(&self, before: &[Kept], found: &BTreeMap<String, Found>) {
        let now = kept(found);
        if now == before {
            return;
        }
        let text = serde_json::to_string(&now).unwrap_or_default();
        if let Err(why) = files::replaced(&self.config, vec![(File::HeldBack, text)]).await {
            eprintln!("request-gate: the routes held back could not be kept: {why}");
        }
    }
}

/// The routes `found` holds back, as they are kept.
fn kept(found: &BTreeMap<String, Found>) -> Vec<Kept> {
    found
        .values()
        .filter_map(|one| {
            one.held.clone().map(|held| Kept {
                asked_as: one.asked_as.clone(),
                held,
            })
        })
        .collect()
}

/// The SHA-256 of `upstream` as the core wrote it.
fn fingerprint(upstream: &Upstream) -> String {
    lemonfiber_ports::digest::sha256(&Upstreams::of(vec![upstream.clone()]).written())
}

/// What the media server a route of `kind` reaches is called.
const fn named(kind: Kind) -> &'static str {
    match kind {
        Kind::Plex => "Plex",
        Kind::Emby => "Emby",
        Kind::Jellyfin | Kind::Tv | Kind::Movies => "Jellyfin",
    }
}

/// Ask `reach`'s upstream its version, and answer it where its route does not support it.
async fn asked(reach: &Reach<'_>) -> Result<Option<String>, Stop> {
    match reach.upstream.kind {
        Kind::Tv | Kind::Movies => Ok(None),
        Kind::Plex if reach.upstream.majors.is_empty() => Ok(None),
        Kind::Plex => {
            let status = reach.read(plex::status(reach)?).await?;
            let version = status
                .pointer("/MediaContainer/version")
                .and_then(Value::as_str)
                .ok_or(Stop::Unreachable)?;
            Ok(outside(version, &reach.upstream.majors))
        }
        Kind::Jellyfin | Kind::Emby => {
            let info = reach.read(jellyfin::public_info()).await?;
            let version = info
                .get("Version")
                .and_then(Value::as_str)
                .ok_or(Stop::Unreachable)?;
            Ok(outside(version, &reach.upstream.majors))
        }
    }
}

/// `version`, where its first number is none of `majors`.
fn outside(version: &str, majors: &[u32]) -> Option<String> {
    let supported = version
        .split('.')
        .next()
        .and_then(|first| first.parse::<u32>().ok())
        .is_some_and(|major| majors.contains(&major));
    (!supported).then(|| version.to_owned())
}

/// The answer to a call whose upstream could not say its version: the status it
/// answered with, or `502` where it did not answer.
fn unanswered(stop: Stop) -> Response {
    match stop {
        Stop::Upstream(status) => status.into_response(),
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// The answer to every call on a route whose media server, called `named`, runs `version`.
fn unsupported(named: &str, version: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )],
        format!("{named} {version} is not a version this gate supports"),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
