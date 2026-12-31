//! What the gate answers, and the health check its image runs.

use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;

use crate::formats::gate::{Kind, Outcome, Upstream};
use crate::formats::Pins;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::arr::Curated;
use crate::asked::Asked;
use crate::curator::Curator;
use crate::files::{Files, Routes};
use crate::plextv::PlexTv;
use crate::settings::Settings;
use crate::upstream::{passed, Plan, Reach, Stop};
use crate::version::Versions;
use crate::{arr, jellyfin, plex, plextv};
use lemonfiber_ports::service::{HeldBack, PlexLink};

/// The path the image's health check asks.
pub(crate) const HEALTH: &str = "/health";

/// The most of a call's body the gate reads: far more than any write on the list
/// carries, and a bound on what one call can make it hold.
const BODY: usize = 1024 * 1024;

/// How long a media server is given to say its version before the core is answered.
pub(crate) const ASKED_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// What every call is answered with: the files, the client, the client pinned to the
/// media server's certificates, and what each upstream answered when asked its version.
pub(crate) struct Service {
    files: Files,
    client: reqwest::Client,
    pinned: tokio::sync::Mutex<Option<(Pins, reqwest::Client)>>,
    versions: Versions,
    plex_tv: PlexTv,
}

impl Service {
    /// A service over `settings`, sending every call to a curator's adapter with `client`,
    /// and every call to plex.tv with `through`.
    pub(crate) fn new(
        settings: Settings,
        client: reqwest::Client,
        through: reqwest::Client,
    ) -> Arc<Self> {
        Self::reaching(settings, client, through, plextv::BASE)
    }

    /// A service over `settings`, sending every call with `client`, that reaches plex.tv at
    /// `plex_tv` with `through`.
    pub(crate) fn reaching(
        settings: Settings,
        client: reqwest::Client,
        through: reqwest::Client,
        plex_tv: &str,
    ) -> Arc<Self> {
        Arc::new(Self {
            versions: Versions::kept_in(&settings.config),
            files: Files::new(settings.config),
            client,
            pinned: tokio::sync::Mutex::new(None),
            plex_tv: PlexTv::at(plex_tv, through),
        })
    }

    /// Every route nothing is forwarded on because its media server runs a version the route
    /// does not support, each server whose last answer is a minute old asked again first, all
    /// at once and each for at most [`ASKED_WITHIN`]; nothing where the routes cannot be read.
    pub(crate) async fn held_back(self: &Arc<Self>) -> Option<Vec<HeldBack>> {
        let upstreams = match self.files.upstreams().await {
            Routes::Unwritten => Vec::new(),
            Routes::Unreadable => return None,
            Routes::Written(routes) => routes.upstreams,
        };
        let mut asking = tokio::task::JoinSet::new();
        for upstream in upstreams
            .iter()
            .filter(|one| one.kind.media().is_none())
            .cloned()
        {
            let service = Arc::clone(self);
            asking.spawn(async move {
                if let Some(client) = service.client_for(&upstream).await {
                    let reach = Reach {
                        client: &client,
                        upstream: &upstream,
                    };
                    let asked = service.versions.supported(&reach);
                    let _ = tokio::time::timeout(ASKED_WITHIN, asked).await;
                }
            });
        }
        while asking.join_next().await.is_some() {}
        Some(self.versions.held_back(&upstreams).await)
    }

    /// The client a call to the media server `upstream` reaches is sent with: one that
    /// reaches it only over TLS to a certificate its route pins, made once for those pins;
    /// nothing where it pins none.
    async fn client_for(&self, upstream: &Upstream) -> Option<reqwest::Client> {
        let mut pinned = self.pinned.lock().await;
        if let Some((pins, client)) = pinned.as_ref() {
            if *pins == upstream.pins {
                return Some(client.clone());
            }
        }
        let client = lemonfiber_pinned::client(upstream.pins.listed(), None)?;
        *pinned = Some((upstream.pins.clone(), client.clone()));
        Some(client)
    }
}

/// The client every call is sent with. It goes only where the gate sends it: it
/// follows no redirect and goes through no proxy the environment names.
pub(crate) fn client() -> Result<reqwest::Client, reqwest::Error> {
    through(None)
}

/// The client every call to plex.tv is sent with: as [`client`], through the egress at
/// `egress` where one is named, which carries its TLS to plex.tv unread.
pub(crate) fn through(egress: Option<&str>) -> Result<reqwest::Client, reqwest::Error> {
    let built =
        lemonfiber_adapter_kit::web::client_builder().redirect(reqwest::redirect::Policy::none());
    match egress {
        Some(egress) => built.proxy(reqwest::Proxy::https(egress)?),
        None => built.no_proxy(),
    }
    .build()
}

/// The routes the gate answers: its health, and every call, which is matched against
/// the list of the route it names.
pub(crate) fn routes(service: Arc<Service>) -> Router {
    Router::new().fallback(answer).with_state(service)
}

/// The Plex route, answered on a port of its own with no path segment.
pub(crate) fn plex_routes(service: Arc<Service>) -> Router {
    Router::new().fallback(answer_plex).with_state(service)
}

/// plex.tv's front, answered in `fronted` mode.
pub(crate) fn front_routes(service: Arc<Service>) -> Router {
    Router::new().fallback(answer_front).with_state(service)
}

/// Serve `router` on `at` until `stopped` resolves.
pub(crate) async fn serve(
    at: SocketAddr,
    router: Router,
    stopped: impl std::future::Future<Output = ()> + Send + 'static,
) -> ExitCode {
    let listener = match TcpListener::bind(at).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("request-gate: could not listen on {at}: {error}");
            return ExitCode::FAILURE;
        }
    };
    axum::serve(listener, router)
        .with_graceful_shutdown(stopped)
        .await
        .map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS)
}

/// One call on a route, from the request service.
enum Listed {
    /// On a curator's route.
    Arr(arr::Call),
    /// On the media server's route.
    Served(Served),
}

/// One call on the media server's route.
enum Served {
    /// On the Jellyfin or the Emby route.
    Jellyfin(jellyfin::Call),
    /// On the Plex route.
    Plex(plex::Call),
}

/// The answer to one call.
///
/// Before the core has written the routes, every call is refused with `403`, sent
/// nowhere and not recorded; routes it cannot read answer `503`. A call not on its
/// route's list is refused with `403`, sent nowhere, and recorded.
/// One on the list without the route's token, in every form its upstream takes it, or
/// presenting two that differ, is answered `401`. One on a route whose
/// media server runs a version the gate does not forward to is answered `503`, and so is
/// one a curator answers it does not take requests by. Every other is built by the gate
/// and sent, or answered by it, and a removal is recorded before it is asked.
async fn answer(State(service): State<Arc<Service>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.method == Method::GET && parts.uri.path() == HEALTH {
        return StatusCode::OK.into_response();
    }
    let asked = Asked::new(
        parts.method,
        &parts.uri,
        &parts.headers,
        to_bytes(body, BODY).await.ok(),
    );

    let upstreams = match service.files.upstreams().await {
        Routes::Written(upstreams) => upstreams,
        Routes::Unwritten => return StatusCode::FORBIDDEN.into_response(),
        Routes::Unreadable => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(upstream) = upstreams.route(&asked.route) else {
        return refused(&service, &asked).await;
    };
    let listed = match (upstream.kind.media(), upstream.kind) {
        (Some(media), _) => arr::listed(media, &asked).map(Listed::Arr),
        (None, Kind::Jellyfin | Kind::Emby) => jellyfin::listed(upstream.kind, &asked)
            .map(|call| Listed::Served(Served::Jellyfin(call))),
        (None, _) => None,
    };
    let Some(listed) = listed else {
        return refused(&service, &asked).await;
    };

    let token = match &listed {
        Listed::Served(Served::Jellyfin(call)) => {
            call.needs_token().then(|| jellyfin::token(&asked))
        }
        _ => Some(arr::token(&asked)),
    };
    if let Some(token) = token {
        if !service.files.accepts(&upstream.route, token).await {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    match listed {
        Listed::Arr(call) => curated(&service, upstream, &asked, call).await,
        Listed::Served(call) => carried(&service, upstream, &asked, call).await,
    }
}

/// The answer to one call on the Plex route, made to its own port.
///
/// It is answered as every route's call is, save that the route is the Plex route
/// whatever the path, and the token it admits is the one its mode names: the request
/// service's own account's in `managed`, the gate token in `fronted`, and in `owner` one
/// plex.tv answers as the account that claimed Plex.
async fn answer_plex(State(service): State<Arc<Service>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.method == Method::GET && parts.uri.path() == HEALTH {
        return StatusCode::OK.into_response();
    }
    let upstreams = match service.files.upstreams().await {
        Routes::Written(upstreams) => upstreams,
        Routes::Unwritten => return StatusCode::FORBIDDEN.into_response(),
        Routes::Unreadable => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(upstream) = upstreams.plex() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let asked = Asked::on(
        &upstream.route,
        parts.method,
        &parts.uri,
        &parts.headers,
        to_bytes(body, BODY).await.ok(),
    );
    let Some(call) = plex::listed(&asked) else {
        return refused(&service, &asked).await;
    };
    if !admitted(&service, upstream, plex::token(&asked)).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    carried(&service, upstream, &asked, Served::Plex(call)).await
}

/// Whether the Plex route `upstream` admits `token`.
async fn admitted(service: &Service, upstream: &Upstream, token: Option<&str>) -> bool {
    let Some(token) = token else {
        return false;
    };
    match &upstream.link {
        Some(PlexLink::Owner { account }) => service
            .plex_tv
            .owner(token)
            .await
            .is_ok_and(|owner| owner.as_deref() == Some(account.as_str())),
        _ => service.files.accepts(&upstream.route, Some(token)).await,
    }
}

/// The answer to one call made of plex.tv, which reaches the gate in `fronted` mode.
///
/// A call the list names, asked with the gate token, is answered from what the core
/// applied on the Plex route. A member's own sign-in, asked with any other token, is
/// passed on to plex.tv. Every other call is refused, sent nowhere, and recorded.
async fn answer_front(State(service): State<Arc<Service>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let host = parts
        .headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| parts.uri.host())
        .map(str::to_owned);
    let asked = Asked::on(
        plextv::ROUTE,
        parts.method,
        &parts.uri,
        &parts.headers,
        to_bytes(body, BODY).await.ok(),
    );
    let Routes::Written(upstreams) = service.files.upstreams().await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let (Some(upstream), Some(call)) = (upstreams.plex(), plextv::listed(&asked, host.as_deref()))
    else {
        return refused(&service, &asked).await;
    };
    let Some(token) = plex::token(&asked) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let gate_token = service.files.accepts(&upstream.route, Some(token)).await;
    let answer = match (gate_token, call, &upstream.link) {
        (true, call, Some(link)) => plextv::answered(call, token, link),
        (false, plextv::Call::Account, Some(PlexLink::Fronted { .. })) => {
            Some(service.plex_tv.passed_on(token).await)
        }
        _ => None,
    };
    match answer {
        Some(answer) => answer,
        None => refused(&service, &asked).await,
    }
}

/// The answer to `call`, a call on a curator's route the gate admitted: asked of the
/// curator's adapter, a removal recorded first, or answered by the gate itself.
async fn curated(
    service: &Service,
    upstream: &Upstream,
    asked: &Asked,
    call: arr::Call,
) -> Response {
    let curator = Curator::of(&service.client, upstream, call.media);
    let answer = match call.answer(&curator, asked).await {
        Ok(Curated::Answered(response)) => Ok(response),
        Ok(Curated::Removal(id)) => {
            if !removal_recorded(service, asked).await {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            arr::removed(&curator, id).await
        }
        Err(stop) => Err(stop),
    };
    match answer {
        Ok(response) => response,
        Err(stop) => stopped(service, asked, stop).await,
    }
}

/// Whether the removal `asked` makes was recorded, which it must be before it is passed on.
async fn removal_recorded(service: &Service, asked: &Asked) -> bool {
    let recorded = service
        .files
        .record(
            &asked.route,
            asked.method.as_str(),
            &asked.path,
            Outcome::Removed,
        )
        .await;
    if !recorded {
        eprintln!("request-gate: a removal could not be recorded, so it was not passed on");
    }
    recorded
}

/// The answer to `call`, a call on the media server's route the gate admitted: built and
/// sent, or answered by the gate itself.
async fn carried(service: &Service, upstream: &Upstream, asked: &Asked, call: Served) -> Response {
    let Some(client) = service.client_for(upstream).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let reach = Reach {
        client: &client,
        upstream,
    };
    if let Err(answer) = service.versions.supported(&reach).await {
        return answer;
    }
    let plan = match call {
        Served::Jellyfin(call) => call.plan(&reach, asked).await,
        Served::Plex(call) => call.plan(&reach, asked).await,
    };
    match plan {
        Ok(Plan::Forward(built)) => sent(reach.send(built).await),
        Ok(Plan::Answer(response)) => response,
        Err(stop) => stopped(service, asked, stop).await,
    }
}

/// What the upstream answered a call the gate sent, or why it could not be sent.
fn sent(answer: Result<reqwest::Response, Stop>) -> Response {
    answer.map_or_else(|_| StatusCode::BAD_GATEWAY.into_response(), passed)
}

/// The answer to a call the gate stopped short of sending.
async fn stopped(service: &Service, asked: &Asked, stop: Stop) -> Response {
    match stop {
        Stop::Refused => refused(service, asked).await,
        Stop::Upstream(status) => status.into_response(),
        Stop::Unreachable => StatusCode::BAD_GATEWAY.into_response(),
        Stop::Untaken(media) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
            )],
            format!(
                "The curator filing {} does not take requests",
                media.media_type()
            ),
        )
            .into_response(),
    }
}

/// Refuse `asked`, and record it.
async fn refused(service: &Service, asked: &Asked) -> Response {
    let recorded = service
        .files
        .record(
            &asked.route,
            asked.method.as_str(),
            &asked.path,
            Outcome::Refused,
        )
        .await;
    if !recorded {
        eprintln!("request-gate: a refused call could not be recorded");
    }
    StatusCode::FORBIDDEN.into_response()
}

/// How the gate's answer to its health begins.
pub(crate) const UP: &[u8] = b"HTTP/1.1 200";

/// Whether the service on one of this container's `ports` answers `GET /health` as it does
/// when it is up, each port with how that answer begins: the gate's health, or the egress's
/// refusal where the image runs as the egress, which answers nothing but a tunnel.
///
/// The image is distroless, with no shell and no HTTP client, so its health check
/// is this binary asking itself over loopback.
pub(crate) async fn healthy(ports: &[(u16, &[u8])]) -> ExitCode {
    let mut answering = false;
    for (port, up) in ports {
        answering = answering || answers(SocketAddr::from((Ipv4Addr::LOCALHOST, *port)), up).await;
    }
    if answering {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Whether `at` answers `GET /health` with an answer beginning `up`.
async fn answers(at: SocketAddr, up: &[u8]) -> bool {
    health_answer(at)
        .await
        .is_some_and(|answer| answer.starts_with(up))
}

/// What `at` answers to `GET /health`, where it answers at all.
async fn health_answer(at: SocketAddr) -> Option<Vec<u8>> {
    let mut stream = TcpStream::connect(at).await.ok()?;
    let asked = format!("GET {HEALTH} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let written = stream.write_all(asked.as_bytes()).await;
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer).await;
    (written.is_ok() && read.is_ok()).then_some(answer)
}

#[cfg(test)]
mod tests;
