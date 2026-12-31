use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use crate::formats::gate::{Credential, File, Upstreams};
use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::json;
use tokio::net::TcpListener;

use super::ASKED_AGAIN_AFTER;
use crate::fake::{ask, curated, json, upstream, Answered, Config, JELLYFIN_TOKEN, TV_TOKEN};
use crate::serving::Service;

/// Ask `service` for the quality profiles on the series route.
async fn profiles(service: &Arc<Service>) -> Answered {
    ask(
        Arc::clone(service),
        Method::GET,
        &format!("/tv/api/v3/qualityprofile?apikey={TV_TOKEN}"),
        &[],
        Body::empty(),
    )
    .await
}

/// Ask `service` for the media server's users.
async fn users(service: &Arc<Service>) -> Answered {
    users_on(service, "jellyfin").await
}

/// Ask `service` for the media server's users on `route`.
async fn users_on(service: &Arc<Service>, route: &str) -> Answered {
    let authorisation = format!("MediaBrowser Client=\"Seerr\", Token=\"{JELLYFIN_TOKEN}\"");
    ask(
        Arc::clone(service),
        Method::GET,
        &format!("/{route}/Users"),
        &[("authorization", authorisation.as_str())],
        Body::empty(),
    )
    .await
}

/// Rewrite `config`'s route `route` with `changed`.
fn rewrite(
    config: &Config,
    route: &str,
    changed: impl FnOnce(&mut crate::formats::gate::Upstream),
) {
    let mut upstreams = Upstreams::read(&config.read(File::Upstreams))
        .unwrap_or_else(|_| Upstreams::of(Vec::new()));
    if let Some(one) = upstreams
        .upstreams
        .iter_mut()
        .find(|one| one.route == route)
    {
        changed(one);
    }
    config.write(File::Upstreams, &upstreams.written());
}

#[tokio::test]
async fn a_curators_route_is_asked_no_version() {
    let fake = upstream(vec![curated("quality_profiles", &json!([]))]).await;
    let config = Config::new("curator-unversioned").with_upstream(&fake);
    let service = config.service();

    let first = profiles(&service).await;
    rewrite(&config, "tv", |one| {
        one.credential = Credential::new("a-new-key");
    });
    let second = profiles(&service).await;

    for answered in [first, second] {
        assert_eq!(answered.status, StatusCode::OK);
    }
    assert_eq!(
        fake.all()
            .iter()
            .map(|one| one.path.as_str())
            .collect::<Vec<_>>(),
        [crate::fake::curate("quality_profiles"); 2]
    );
}

#[tokio::test]
async fn emby_on_another_major_is_answered_503_naming_emby() {
    let fake = upstream(vec![
        json(
            Method::GET,
            "/System/Info/Public",
            &json!({ "Version": "4.8.10.0" }),
        ),
        json(Method::GET, "/Users", &json!([])),
    ])
    .await;
    let config = Config::new("emby-unsupported").with_emby(&fake);

    let answered = users_on(&config.service(), "emby").await;

    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answered.body,
        "Emby 4.8.10.0 is not a version this gate supports"
    );
    assert!(fake.sent("GET", "/Users").is_empty());
}

#[tokio::test]
async fn a_media_server_on_a_supported_major_is_asked_once() {
    let fake = upstream(vec![json(Method::GET, "/Users", &json!([]))]).await;
    let config = Config::new("jellyfin-supported").with_upstream(&fake);
    let service = config.service();

    let first = users(&service).await;
    let second = users(&service).await;

    assert_eq!(
        (first.status, second.status),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(fake.sent("GET", "/System/Info/Public").len(), 1);
    assert_eq!(fake.sent("GET", "/Users").len(), 2);
}

/// Let `time` pass at once.
async fn passes(time: std::time::Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_media_server_updated_to_an_unsupported_major_is_refused_after_a_minute() {
    let fake = upstream(vec![json(Method::GET, "/Users", &json!([]))]).await;
    let config = Config::new("jellyfin-updated").with_upstream(&fake);
    let service = config.service();
    let asked = || fake.sent("GET", "/System/Info/Public").len();

    assert_eq!(users(&service).await.status, StatusCode::OK);
    fake.answering(json(
        Method::GET,
        "/System/Info/Public",
        &json!({ "Version": "12.1.0" }),
    ));
    passes(ASKED_AGAIN_AFTER / 2).await;
    assert_eq!(users(&service).await.status, StatusCode::OK);
    assert_eq!(asked(), 1);

    passes(ASKED_AGAIN_AFTER / 2).await;
    let refused = users(&service).await;

    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        refused.body,
        "Jellyfin 12.1.0 is not a version this gate supports"
    );
    assert_eq!(asked(), 2);
    assert_eq!(fake.sent("GET", "/Users").len(), 2);
}

#[tokio::test]
async fn a_media_server_silent_when_asked_again_is_taken_at_its_last_answer_until_it_gives_another()
{
    let fake = upstream(vec![json(Method::GET, "/Users", &json!([]))]).await;
    let config = Config::new("jellyfin-went-silent").with_upstream(&fake);
    let service = config.service();

    assert_eq!(users(&service).await.status, StatusCode::OK);
    fake.answering(crate::fake::status(
        Method::GET,
        "/System/Info/Public",
        StatusCode::SERVICE_UNAVAILABLE,
    ));
    passes(ASKED_AGAIN_AFTER).await;
    assert_eq!(users(&service).await.status, StatusCode::OK);
    assert_eq!(fake.sent("GET", "/System/Info/Public").len(), 2);

    fake.answering(json(
        Method::GET,
        "/System/Info/Public",
        &json!({ "Version": "12.1.0" }),
    ));

    assert_eq!(
        users(&service).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn every_call_on_a_media_server_of_another_major_is_answered_503_naming_it() {
    let fake = upstream(vec![
        json(
            Method::GET,
            "/System/Info/Public",
            &json!({ "Version": "12.1.0" }),
        ),
        json(Method::GET, "/Users", &json!([])),
    ])
    .await;
    let config = Config::new("jellyfin-unsupported").with_upstream(&fake);
    let service = config.service();

    let first = users(&service).await;
    let second = users(&service).await;

    for answered in [&first, &second] {
        assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            answered.body,
            "Jellyfin 12.1.0 is not a version this gate supports"
        );
        assert_eq!(
            answered
                .headers
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
    }
    assert_eq!(fake.sent("GET", "/System/Info/Public").len(), 1);
    assert!(fake.sent("GET", "/Users").is_empty());
    assert!(config.recorded().is_empty());

    rewrite(&config, "jellyfin", |one| {
        one.majors = vec![10, 12];
    });
    assert_eq!(users(&service).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_media_server_route_naming_no_major_supports_none() {
    let fake = upstream(vec![json(Method::GET, "/Users", &json!([]))]).await;
    let config = Config::new("jellyfin-no-majors").with_upstream(&fake);
    rewrite(&config, "jellyfin", |one| {
        one.majors = Vec::new();
    });

    let answered = users(&config.service()).await;

    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answered.body,
        "Jellyfin 10.11.11 is not a version this gate supports"
    );
    assert!(fake.sent("GET", "/Users").is_empty());
}

#[tokio::test]
async fn a_version_that_does_not_start_with_a_number_is_not_supported() {
    let fake = upstream(vec![json(
        Method::GET,
        "/System/Info/Public",
        &json!({ "Version": "unstable" }),
    )])
    .await;
    let config = Config::new("jellyfin-unnumbered").with_upstream(&fake);

    let answered = users(&config.service()).await;

    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answered.body,
        "Jellyfin unstable is not a version this gate supports"
    );
}

#[tokio::test]
async fn a_media_server_that_does_not_say_its_version_is_a_bad_gateway() {
    let fake = upstream(vec![json(
        Method::GET,
        "/System/Info/Public",
        &json!({ "ServerName": "home" }),
    )])
    .await;
    let config = Config::new("jellyfin-silent").with_upstream(&fake);

    let silent = users(&config.service()).await;

    let Ok(listener) = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await else {
        return;
    };
    let address = listener
        .local_addr()
        .map(|at| format!("http://{at}"))
        .unwrap_or_default();
    drop(listener);
    let gone = Config::new("jellyfin-gone").with_routes(&address);
    let unreachable = users(&gone.service()).await;

    assert_eq!(silent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(unreachable.status, StatusCode::BAD_GATEWAY);
    assert!(fake.sent("GET", "/Users").is_empty());
}

#[tokio::test]
async fn a_curators_route_is_supported_without_being_asked() {
    let client = crate::serving::client().unwrap_or_default();
    for kind in [
        crate::formats::gate::Kind::Tv,
        crate::formats::gate::Kind::Movies,
    ] {
        let upstream = crate::formats::gate::Upstream {
            route: "curator".to_owned(),
            kind,
            address: "http://127.0.0.1:1".to_owned(),
            credential: Credential::new("key"),
            majors: Vec::new(),
            pins: crate::formats::Pins::default(),
            link: None,
        };
        let reach = crate::upstream::Reach {
            client: &client,
            upstream: &upstream,
        };

        assert!(
            super::Versions::default().supported(&reach).await.is_ok(),
            "{kind:?}"
        );
    }
}

#[tokio::test]
async fn a_media_server_refusing_its_version_hands_back_why() {
    let fake = upstream(vec![
        crate::fake::status(Method::GET, "/System/Info/Public", StatusCode::UNAUTHORIZED),
        json(Method::GET, "/Users", &json!([])),
    ])
    .await;
    let config = Config::new("jellyfin-refusing").with_upstream(&fake);

    let answered = users(&config.service()).await;

    assert_eq!(answered.status, StatusCode::UNAUTHORIZED);
    assert!(fake.sent("GET", "/Users").is_empty());
}

/// `fake` saying from now on that it runs `version`.
fn runs(fake: &crate::fake::Fake, version: &str) {
    fake.answering(json(
        Method::GET,
        "/System/Info/Public",
        &json!({ "Version": version }),
    ));
}

/// The version of each route `service` holds back, and since when.
async fn held(service: &Arc<Service>) -> Option<Vec<(String, String, u64)>> {
    service.held_back().await.map(|held| {
        held.into_iter()
            .map(|one| (one.route, one.version, one.since.seconds()))
            .collect()
    })
}

/// Say in `config` that every route held back was first found so at `since`.
fn found_at(config: &Config, since: u64) {
    let mut kept: serde_json::Value =
        serde_json::from_str(&config.read(File::HeldBack)).unwrap_or_default();
    for one in kept.as_array_mut().into_iter().flatten() {
        if let Some(held) = one.pointer_mut("/held/since") {
            *held = json!(since);
        }
    }
    config.write(File::HeldBack, &kept.to_string());
}

#[tokio::test]
async fn a_route_is_held_back_with_its_version_each_time_until_its_server_is_supported() {
    let fake = upstream(Vec::new()).await;
    let config = Config::new("held-back").with_upstream(&fake);
    let service = config.service();

    assert_eq!(held(&service).await, Some(Vec::new()));
    runs(&fake, "12.1.0");
    assert_eq!(held(&service).await, Some(Vec::new()));

    passes(ASKED_AGAIN_AFTER).await;
    let found = held(&service).await.unwrap_or_default();
    assert_eq!(
        found
            .iter()
            .map(|(route, version, _)| (route.as_str(), version.as_str()))
            .collect::<Vec<_>>(),
        [("jellyfin", "12.1.0")]
    );
    assert_eq!(held(&service).await, Some(found));

    runs(&fake, "10.11.12");
    passes(ASKED_AGAIN_AFTER).await;
    assert_eq!(held(&service).await, Some(Vec::new()));
    assert_eq!(config.read(File::HeldBack), "[]");
}

#[tokio::test]
async fn since_when_a_route_is_held_back_outlasts_a_restart_and_another_unsupported_version() {
    let fake = upstream(Vec::new()).await;
    let config = Config::new("held-back-restarted").with_upstream(&fake);
    runs(&fake, "12.1.0");
    assert_eq!(
        held(&config.service()).await.map(|held| held.len()),
        Some(1)
    );
    found_at(&config, 7);

    fake.answering(crate::fake::status(
        Method::GET,
        "/System/Info/Public",
        StatusCode::SERVICE_UNAVAILABLE,
    ));
    let silent = config.service();
    assert_eq!(
        held(&silent).await,
        Some(vec![("jellyfin".to_owned(), "12.1.0".to_owned(), 7)])
    );
    assert_eq!(users(&silent).await.status, StatusCode::SERVICE_UNAVAILABLE);

    runs(&fake, "12.2.0");
    assert_eq!(
        held(&config.service()).await,
        Some(vec![("jellyfin".to_owned(), "12.2.0".to_owned(), 7)])
    );
}

#[tokio::test]
async fn a_route_written_differently_is_no_longer_held_back_and_nothing_of_its_key_is_kept() {
    let fake = upstream(Vec::new()).await;
    let config = Config::new("held-back-rewritten").with_upstream(&fake);
    let service = config.service();
    runs(&fake, "12.1.0");
    assert_eq!(held(&service).await.map(|held| held.len()), Some(1));
    assert!(!config.read(File::HeldBack).contains(crate::fake::KEY));

    rewrite(&config, "jellyfin", |one| one.majors = vec![10, 12]);

    assert_eq!(held(&service).await, Some(Vec::new()));
    assert_eq!(config.read(File::HeldBack), "[]");
}

#[tokio::test]
async fn a_route_is_held_back_though_it_cannot_be_kept() {
    let fake = upstream(Vec::new()).await;
    let config = Config::new("held-back-unkept").with_upstream(&fake);
    runs(&fake, "12.1.0");
    let in_the_way = config.path().join("held-back.json.writing");
    assert!(std::fs::create_dir_all(in_the_way).is_ok());

    assert_eq!(
        held(&config.service()).await.map(|held| held.len()),
        Some(1)
    );
    assert_eq!(config.read(File::HeldBack), "");
}

#[tokio::test]
async fn routes_not_written_hold_nothing_back_and_unreadable_ones_are_not_answered() {
    let config = Config::new("held-back-unwritten");
    assert_eq!(held(&config.service()).await, Some(Vec::new()));

    config.write(File::Upstreams, "{");
    assert_eq!(held(&config.service()).await, None);
}

#[tokio::test(start_paused = true)]
async fn servers_that_never_answer_are_waited_for_together_and_not_for_long() {
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
    let at = silent.as_ref().ok().and_then(|one| one.local_addr().ok());
    let address = at.map(|at| format!("https://{at}")).unwrap_or_default();
    let config = Config::new("held-back-silent").with_routes(&address);
    let mut upstreams = Upstreams::read(&config.read(File::Upstreams))
        .unwrap_or_else(|_| Upstreams::of(Vec::new()));
    let second = upstreams.route("jellyfin").cloned().map(|mut one| {
        "emby".clone_into(&mut one.route);
        one.kind = crate::formats::gate::Kind::Emby;
        one
    });
    assert!(second.is_some());
    upstreams.upstreams.extend(second);
    config.write(File::Upstreams, &upstreams.written());
    let started = tokio::time::Instant::now();

    assert_eq!(held(&config.service()).await, Some(Vec::new()));

    assert!(started.elapsed() < crate::serving::ASKED_WITHIN * 2);
}
