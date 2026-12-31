//! Whether a route's upstream runs a version the gate forwards to.
//!
//! A curator's route speaks `library.curate`, which its adapter answers for whatever the
//! curator runs. The media server is supported when the first number of its version is
//! one of the majors its route names. A route is asked on the first call that reaches it, and
//! again on the first call once its last answer is a minute old. An answer holds until the
//! route gives another or the core writes that route differently, so one that does not say its
//! version when asked again is taken at its last answer.

use std::collections::HashMap;
use std::time::Duration;

use crate::formats::gate::{Kind, Upstream};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::upstream::{Reach, Stop};
use crate::{jellyfin, plex};

/// How long after a route's upstream answered it is asked again.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// What a route's upstream answered when asked its version.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// A version the gate forwards to.
    Supported,
    /// The media server and its version, which is none of its route's majors.
    Unsupported(String),
}

/// What one route's upstream answered: the route as it was when asked, and when it answered.
#[derive(Debug, Clone)]
struct Found {
    upstream: Upstream,
    verdict: Verdict,
    answered: Instant,
}

/// What each route's upstream answered last.
#[derive(Debug, Default)]
pub(crate) struct Versions {
    found: Mutex<HashMap<String, Found>>,
}

impl Versions {
    /// Whether `reach`'s upstream runs a version the gate forwards to; where it does
    /// not, or cannot be asked, the answer the call gets instead.
    pub(crate) async fn supported(&self, reach: &Reach<'_>) -> Result<(), Response> {
        let upstream = reach.upstream;
        let known = self
            .found
            .lock()
            .await
            .get(&upstream.route)
            .filter(|found| found.upstream == *upstream)
            .cloned();
        let verdict = match known {
            Some(found) if found.answered.elapsed() < ASKED_AGAIN_AFTER => found.verdict,
            known => match (asked(reach).await, known) {
                (Ok(verdict), _) => {
                    let found = Found {
                        upstream: upstream.clone(),
                        verdict: verdict.clone(),
                        answered: Instant::now(),
                    };
                    self.found
                        .lock()
                        .await
                        .insert(upstream.route.clone(), found);
                    verdict
                }
                (Err(_), Some(last)) => last.verdict,
                (Err(stop), None) => return Err(unanswered(stop)),
            },
        };
        match verdict {
            Verdict::Supported => Ok(()),
            Verdict::Unsupported(version) => Err(unsupported(&version)),
        }
    }
}

/// Ask `reach`'s upstream its version.
async fn asked(reach: &Reach<'_>) -> Result<Verdict, Stop> {
    match reach.upstream.kind {
        Kind::Tv | Kind::Movies => Ok(Verdict::Supported),
        Kind::Plex if reach.upstream.majors.is_empty() => Ok(Verdict::Supported),
        Kind::Plex => {
            let status = reach.read(plex::status(reach)?).await?;
            let version = status
                .pointer("/MediaContainer/version")
                .and_then(Value::as_str)
                .ok_or(Stop::Unreachable)?;
            Ok(verdict("Plex", version, &reach.upstream.majors))
        }
        Kind::Jellyfin | Kind::Emby => {
            let info = reach.read(jellyfin::public_info()).await?;
            let version = info
                .get("Version")
                .and_then(Value::as_str)
                .ok_or(Stop::Unreachable)?;
            let named = if reach.upstream.kind == Kind::Emby {
                "Emby"
            } else {
                "Jellyfin"
            };
            Ok(verdict(named, version, &reach.upstream.majors))
        }
    }
}

/// Whether `version` of the media server `named` has a first number that is one of `majors`.
fn verdict(named: &str, version: &str, majors: &[u32]) -> Verdict {
    let major = version
        .split('.')
        .next()
        .and_then(|first| first.parse::<u32>().ok());
    if major.is_some_and(|major| majors.contains(&major)) {
        Verdict::Supported
    } else {
        Verdict::Unsupported(format!("{named} {version}"))
    }
}

/// The answer to a call whose upstream could not say its version: the status it
/// answered with, or `502` where it did not answer.
fn unanswered(stop: Stop) -> Response {
    match stop {
        Stop::Upstream(status) => status.into_response(),
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// The answer to every call on a route whose media server runs `version`, named with it.
fn unsupported(version: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )],
        format!("{version} is not a version this gate supports"),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
