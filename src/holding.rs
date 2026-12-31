//! What the core hands the gate over `request.gate`, held in its configuration directory:
//! the routes it admits with the credential it presents on each, and the hashes of the
//! tokens it admits there; and the record of what the gate refused and what removals it
//! passed on, read back after the last entry the core holds.
//!
//! Each file is written whole, from a copy made afresh and renamed over it, so a call never
//! reads half of one, and readable by the gate's own user alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::files::replaced;
use crate::formats::gate::{
    Accepted, Credential, Entry, File, Kind, Outcome, Record, Tokens, Upstream, Upstreams,
};
use crate::formats::{Pins, TokenHash};
use crate::serving::Service;
use async_trait::async_trait;
use lemonfiber_adapter_kit::guarding::own;
use lemonfiber_ports::media;
use lemonfiber_ports::service::{
    Admitted, Failure, GateEntry, GateOutcome, GateRecord, Gated, Gating, HeldBack, PlexLink,
    Target,
};

/// The name the gate gives itself in a failure.
const SERVICE: &str = "request-gate";

/// How many lower-case hexadecimal digits a token's SHA-256 is written in.
const HASH_DIGITS: usize = 64;

/// The routes and the tokens, held in the configuration directory `config`, written one at
/// a time, and the `service` that answers the calls on them.
pub(crate) struct Holding {
    config: PathBuf,
    writing: tokio::sync::Mutex<()>,
    service: Arc<Service>,
}

impl Holding {
    /// What is held in `config`, where `service` answers the calls.
    pub(crate) fn in_directory(config: &Path, service: Arc<Service>) -> Self {
        Self {
            config: config.to_path_buf(),
            writing: tokio::sync::Mutex::new(()),
            service,
        }
    }

    /// The text of `file`, where it can be read.
    async fn read(&self, file: File) -> Option<String> {
        tokio::fs::read_to_string(self.config.join(file.name()))
            .await
            .ok()
    }

    /// Write each of `files` whole, one write at a time.
    async fn written(&self, files: Vec<(File, String)>) -> Result<(), Failure> {
        let _writing = self.writing.lock().await;
        self.replaced(files).await
    }

    /// Write each of `files` whole; the caller holds the write lock.
    async fn replaced(&self, files: Vec<(File, String)>) -> Result<(), Failure> {
        replaced(&self.config, files)
            .await
            .map_err(|_| refused("the routes could not be written"))
    }

    /// What `file` holds, none where it is not there, or why it cannot be read.
    async fn held(&self, file: File) -> Result<Option<String>, Failure> {
        match tokio::fs::read_to_string(self.config.join(file.name())).await {
            Ok(text) => Ok(Some(text)),
            Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(refused(match file {
                File::Upstreams => "the routes could not be read",
                File::Tokens => "the tokens could not be read",
                File::Record | File::HeldBack => "the record could not be read",
            })),
        }
    }
}

#[async_trait]
impl Gating for Holding {
    async fn admit(&self, routes: &[Gated]) -> Result<(), Failure> {
        let upstreams = Upstreams::of(routes.iter().map(upstream).collect::<Result<_, _>>()?);
        let tokens = Tokens::of(routes.iter().map(accepted).collect::<Result<_, _>>()?);
        self.written(vec![
            (File::Tokens, tokens.written()),
            (File::Upstreams, upstreams.written()),
        ])
        .await
    }

    async fn admitted(&self) -> Result<Vec<Admitted>, Failure> {
        let upstreams = self
            .read(File::Upstreams)
            .await
            .and_then(|text| Upstreams::read(&text).ok())
            .map(|read| read.upstreams)
            .unwrap_or_default();
        let tokens = self
            .read(File::Tokens)
            .await
            .and_then(|text| Tokens::read(&text).ok())
            .map(|read| read.routes)
            .unwrap_or_default();
        Ok(upstreams
            .iter()
            .map(|upstream| {
                let admits = tokens
                    .iter()
                    .find(|one| one.route == upstream.route)
                    .map(|one| {
                        one.tokens
                            .iter()
                            .map(|hash| hash.as_str().to_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                Admitted::of(&Gated {
                    target: target(upstream),
                    path: upstream.route.clone(),
                    address: upstream.address.clone(),
                    majors: upstream.majors.clone(),
                    credential: upstream.credential.reveal().to_owned(),
                    tokens: admits,
                })
            })
            .collect())
    }

    async fn admit_tokens(&self, route: &str, tokens: &[String]) -> Result<(), Failure> {
        if !tokens.iter().all(|token| hashed(token)) {
            return Err(refused(
                "a token is not a SHA-256 in lower-case hexadecimal",
            ));
        }
        let _writing = self.writing.lock().await;
        let upstreams = self
            .held(File::Upstreams)
            .await?
            .map(|text| Upstreams::read(&text))
            .transpose()
            .map_err(|_| refused("the routes could not be read"))?
            .unwrap_or_else(|| Upstreams::of(Vec::new()));
        if upstreams.route(route).is_none() {
            return Err(refused("it admits no route of the name it is given"));
        }
        let held = self
            .held(File::Tokens)
            .await?
            .map(|text| Tokens::read(&text))
            .transpose()
            .map_err(|_| refused("the tokens could not be read"))?
            .map(|read| read.routes)
            .unwrap_or_default();
        let mut routes: Vec<Accepted> = held
            .into_iter()
            .filter(|one| !one.route.eq_ignore_ascii_case(route))
            .collect();
        routes.push(Accepted {
            route: route.to_owned(),
            tokens: tokens.iter().map(|hash| TokenHash::written(hash)).collect(),
        });
        self.replaced(vec![(File::Tokens, Tokens::of(routes).written())])
            .await
    }

    async fn record(&self, after: u64) -> Result<GateRecord, Failure> {
        let record = self
            .held(File::Record)
            .await?
            .map(|text| Record::read(&text))
            .transpose()
            .map_err(|_| refused("the record could not be read"))?
            .unwrap_or_default();
        let (entries, lost) = record.since(after);
        Ok(GateRecord {
            entries: entries.into_iter().map(entry).collect(),
            lost,
        })
    }

    async fn held_back(&self) -> Result<Vec<HeldBack>, Failure> {
        self.service
            .held_back()
            .await
            .ok_or_else(|| refused("the routes could not be read"))
    }
}

/// `entry` as the contract carries it.
fn entry(entry: &Entry) -> GateEntry {
    GateEntry {
        seq: entry.seq,
        at: entry.at,
        route: entry.route.clone(),
        method: entry.method.clone(),
        path: entry.path.clone(),
        outcome: match entry.outcome {
            Outcome::Refused => GateOutcome::Refused,
            Outcome::Removed => GateOutcome::Removed,
        },
    }
}

/// The scheme alone a route to the media server may be reached by.
const ENCRYPTED: &str = "https://";

/// `route` as the routes file holds it, or why it is refused: a route to the media server
/// is reached only over TLS, accepting only a certificate it pins.
fn upstream(route: &Gated) -> Result<Upstream, Failure> {
    let (pins, link) = match &route.target {
        Target::MediaServer { pins } | Target::Emby { pins } => (encrypted(route, pins)?, None),
        Target::Plex { pins, link } => (encrypted(route, pins)?, Some(link.clone())),
        Target::Curator { .. } => (Pins::default(), None),
    };
    Ok(Upstream {
        route: route.path.clone(),
        kind: kind(&route.target)?,
        address: route.address.clone(),
        credential: Credential::new(route.credential.clone()),
        majors: route.majors.clone(),
        pins,
        link,
    })
}

/// The pins of a route to the media server, which it is reached by over TLS alone.
fn encrypted(route: &Gated, pins: &[String]) -> Result<Pins, Failure> {
    if !route.address.starts_with(ENCRYPTED) {
        return Err(refused("the media server is reached only over TLS"));
    }
    Pins::of(pins).map_err(|_| refused("a certificate to pin is not named by its SHA-256"))
}

/// The tokens `route` admits, as the tokens file holds them, or why one is refused.
fn accepted(route: &Gated) -> Result<Accepted, Failure> {
    if !route.tokens.iter().all(|token| hashed(token)) {
        return Err(refused(
            "a token is not a SHA-256 in lower-case hexadecimal",
        ));
    }
    Ok(Accepted {
        route: route.path.clone(),
        tokens: route
            .tokens
            .iter()
            .map(|hash| TokenHash::written(hash))
            .collect(),
    })
}

/// What the gate calls `target`: a curator by the media type it files, and the media
/// server by the API it is answered in.
fn kind(target: &Target) -> Result<Kind, Failure> {
    match target {
        Target::Curator { media_type } => match media::Kind::for_media_type(media_type) {
            Some(media::Kind::Tv) => Ok(Kind::Tv),
            Some(media::Kind::Movies) => Ok(Kind::Movies),
            None => Err(refused("it reaches no curator of this kind of media")),
        },
        Target::MediaServer { .. } => Ok(Kind::Jellyfin),
        Target::Emby { .. } => Ok(Kind::Emby),
        Target::Plex { .. } => Ok(Kind::Plex),
    }
}

/// What `upstream` reaches.
fn target(upstream: &Upstream) -> Target {
    let pins = &upstream.pins;
    match upstream.kind {
        Kind::Plex => Target::Plex {
            pins: pins.listed().to_vec(),
            link: upstream.link.clone().unwrap_or(PlexLink::Managed),
        },
        Kind::Tv => Target::Curator {
            media_type: media::Kind::Tv.media_type().to_owned(),
        },
        Kind::Movies => Target::Curator {
            media_type: media::Kind::Movies.media_type().to_owned(),
        },
        Kind::Jellyfin => Target::MediaServer {
            pins: pins.listed().to_vec(),
        },
        Kind::Emby => Target::Emby {
            pins: pins.listed().to_vec(),
        },
    }
}

/// Whether `token` is a SHA-256 in lower-case hexadecimal.
fn hashed(token: &str) -> bool {
    token.len() == HASH_DIGITS
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A refusal for `why`, a sentence of the gate's own.
fn refused(why: &'static str) -> Failure {
    Failure::Refused {
        service: SERVICE.to_owned(),
        detail: own(why),
    }
}

#[cfg(test)]
mod tests;
