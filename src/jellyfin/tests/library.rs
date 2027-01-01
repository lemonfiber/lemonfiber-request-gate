use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::json;

use super::gate;
use crate::fake::{Answered, Config, JELLYFIN_TOKEN, KEY, MOVIES_TOKEN, ask, json};

/// The account whose library Ombi lists: its administrator.
const ACCOUNT: &str = "/jellyfin/Users/4F2A-9b/Items";

/// The films Ombi's content sync lists, a page at a time.
const FILMS: &str = "Recursive=True&IncludeItemTypes=Movie&Fields=ProviderIds%2CMediaStreams%20Overview%2CParentId&startIndex=0&limit=200&SortBy=SortName&SortOrder=Ascending&isMissing=False";

/// The episodes Ombi's episode sync lists, a page at a time.
const EPISODES: &str = "Recursive=True&IncludeItemTypes=Episode&Fields=ProviderIds%2CParentId%2CMediaStreams&startIndex=200&limit=200&SortBy=SortName&SortOrder=Ascending&isMissing=False";

/// Ask `config`'s gate for `ACCOUNT` with `query`, presenting `token` as Ombi does.
async fn listed(config: &Config, query: &str, token: &str) -> Answered {
    ask(
        config.service(),
        Method::GET,
        &format!("{ACCOUNT}?{query}"),
        &[("x-mediabrowser-token", token)],
        Body::empty(),
    )
    .await
}

#[tokio::test]
async fn an_accounts_library_goes_upstream_with_ombis_parameters_alone_and_no_play_state() {
    let reads = [
        (
            FILMS.to_owned(),
            "IncludeItemTypes=Movie&Recursive=true&isMissing=false&SortBy=SortName&SortOrder=Ascending&Fields=ProviderIds%2CMediaStreams+Overview%2CParentId&startIndex=0&limit=200&EnableUserData=false",
        ),
        (
            format!("{EPISODES}&api_key=x&userId=other&EnableUserData=true"),
            "IncludeItemTypes=Episode&Recursive=true&isMissing=false&SortBy=SortName&SortOrder=Ascending&Fields=ProviderIds%2CParentId%2CMediaStreams&startIndex=200&limit=200&EnableUserData=false",
        ),
        (
            "includeitemtypes=series&ParentId=f1-c2".to_owned(),
            "IncludeItemTypes=Series&ParentId=f1-c2&EnableUserData=false",
        ),
    ];
    let answers = reads
        .iter()
        .map(|_| json(Method::GET, "/Users/4f2a-9b/Items", &json!({ "Items": [] })))
        .collect();
    let (config, fake) = gate("user-items", answers).await;
    let gates = format!(
        "MediaBrowser Client=\"lemonfiber-request-gate\", Device=\"lemonfiber-request-gate\", DeviceId=\"lemonfiber-request-gate\", Version=\"{}\", Token=\"{KEY}\"",
        env!("CARGO_PKG_VERSION")
    );

    for (query, upstream) in reads {
        let answered = listed(&config, &query, JELLYFIN_TOKEN).await;
        assert_eq!(answered.status, StatusCode::OK, "{query}");
        let seen = fake.seen().pop();
        assert_eq!(
            seen.as_ref().map(|one| one.path.as_str()),
            Some("/Users/4f2a-9b/Items")
        );
        assert_eq!(
            seen.as_ref().and_then(|one| one.query.as_deref()),
            Some(upstream)
        );
        assert_eq!(
            seen.as_ref().and_then(|one| one.header("authorization")),
            Some(gates.as_str())
        );
        assert_eq!(
            seen.as_ref()
                .and_then(|one| one.header("x-mediabrowser-token")),
            None
        );
    }
    assert_eq!(config.recorded(), [] as [String; 0]);
}

#[tokio::test]
async fn an_accounts_library_asked_any_other_way_is_refused_and_recorded() {
    let (config, fake) = gate("user-items-refused", Vec::new()).await;
    let refused = [
        String::new(),
        FILMS.replace("IncludeItemTypes=Movie&", ""),
        FILMS.replace("IncludeItemTypes=Movie", "IncludeItemTypes=Audio"),
        FILMS.replace("IncludeItemTypes=Movie", "IncludeItemTypes=Movie%2CSeries"),
        format!("{FILMS}&IncludeItemTypes=Series"),
        FILMS.replace("Recursive=True", "Recursive=False"),
        FILMS.replace("isMissing=False", "isMissing=True"),
        FILMS.replace("SortBy=SortName", "SortBy=DateCreated"),
        FILMS.replace("SortOrder=Ascending", "SortOrder=Descending"),
        FILMS.replace(
            "Fields=ProviderIds%2CMediaStreams%20Overview%2CParentId",
            "Fields=Path",
        ),
        FILMS.replace("startIndex=0", "startIndex=-1"),
        FILMS.replace("limit=200", "limit=all"),
        format!("{FILMS}&ParentId=a.b"),
    ];

    for query in &refused {
        let answered = listed(&config, query, JELLYFIN_TOKEN).await;
        assert_eq!(answered.status, StatusCode::FORBIDDEN, "{query}");
    }
    for path in ["/jellyfin/Users/a.b/Items", "/jellyfin/Users/u1/Items/i1"] {
        let answered = ask(
            config.service(),
            Method::GET,
            &format!("{path}?{FILMS}"),
            &[("x-mediabrowser-token", JELLYFIN_TOKEN)],
            Body::empty(),
        )
        .await;
        assert_eq!(answered.status, StatusCode::FORBIDDEN, "{path}");
    }
    let unauthorised = listed(&config, FILMS, MOVIES_TOKEN).await;

    assert_eq!(unauthorised.status, StatusCode::UNAUTHORIZED);
    assert_eq!(fake.seen(), [] as [crate::fake::Seen; 0]);
    assert_eq!(config.recorded().len(), refused.len() + 2);
}
