//! The manifest, its asks held to the media the gate routes and its services to the
//! containment the gate runs under.

use lemonfiber_ports::media::{Kind, MEDIA};
use serde::Deserialize;

/// The manifest the image is published with.
const MANIFEST: &str = include_str!("../plugin.toml");

/// The part of a manifest its asks are.
#[derive(Deserialize)]
struct Manifest {
    /// Each `[[ask]]`.
    #[serde(default, rename = "ask")]
    asks: Vec<Ask>,
}

/// One `[[ask]]`.
#[derive(Deserialize)]
struct Ask {
    /// The capability asked for.
    capability: String,
    /// The media it asks a filler of.
    media_types: Option<Vec<String>>,
}

/// What is wrong with the asks of `manifest`: each ask that names no media, names one
/// outside the stack's vocabulary, or names other media than the gate routes.
fn faults(manifest: &str) -> Vec<String> {
    let Ok(read) = toml::from_str::<Manifest>(manifest) else {
        return vec!["the manifest is not TOML".to_owned()];
    };
    let routed: Vec<&str> = Kind::ALL.into_iter().map(Kind::media_type).collect();
    read.asks
        .iter()
        .filter_map(|ask| {
            let Some(media) = &ask.media_types else {
                return Some(format!("{} names no media", ask.capability));
            };
            if let Some(outside) = media.iter().find(|one| !MEDIA.contains(&one.as_str())) {
                return Some(format!(
                    "{} names {outside}, outside the vocabulary",
                    ask.capability
                ));
            }
            (media.as_slice() != routed.as_slice()).then(|| {
                format!(
                    "{} names {media:?} where the gate routes {routed:?}",
                    ask.capability
                )
            })
        })
        .collect()
}

#[test]
fn each_ask_names_the_media_the_gate_routes() {
    assert_eq!(faults(MANIFEST), Vec::<String>::new());
}

#[test]
fn an_ask_naming_no_media_is_a_fault() {
    assert_eq!(
        faults("[[ask]]\ncapability = \"library.curate\"\n"),
        ["library.curate names no media"]
    );
}

#[test]
fn an_ask_naming_a_medium_outside_the_vocabulary_is_a_fault() {
    assert_eq!(
        faults("[[ask]]\ncapability = \"library.curate\"\nmedia_types = [\"tv\", \"films\"]\n"),
        ["library.curate names films, outside the vocabulary"]
    );
}

#[test]
fn an_ask_naming_other_media_than_the_gate_routes_is_a_fault() {
    assert_eq!(
        faults("[[ask]]\ncapability = \"identity.source\"\nmedia_types = [\"tv\", \"music\"]\n"),
        ["identity.source names [\"tv\", \"music\"] where the gate routes [\"tv\", \"movies\"]"]
    );
}

#[test]
fn a_manifest_that_is_not_toml_is_a_fault() {
    assert_eq!(faults("[[ask"), ["the manifest is not TOML"]);
}

/// Each `[[service]]` of `manifest`.
fn declared(manifest: &str) -> Vec<toml::Table> {
    toml::from_str::<toml::Table>(manifest)
        .ok()
        .and_then(|read| read.get("service").and_then(toml::Value::as_array).cloned())
        .into_iter()
        .flatten()
        .filter_map(|service| service.as_table().cloned())
        .collect()
}

/// What would publish a port, take the data root or a mount, or loosen a service's hold.
const LOOSENING: [&str; 6] = ["port", "bind", "publish", "takes_data", "mount", "shape"];

/// Each `[[service]]` of `manifest` by its id, with what it declares of [`LOOSENING`] and
/// whether its posture is other than `confined`, and the service it carries out of the
/// machine where it is an egress.
fn services(manifest: &str) -> Vec<(String, Vec<String>, Option<String>)> {
    declared(manifest)
        .iter()
        .map(|service| {
            let text = |key: &str| service.get(key).and_then(toml::Value::as_str);
            let mut loosened: Vec<String> = LOOSENING
                .into_iter()
                .filter(|key| service.contains_key(*key))
                .map(str::to_owned)
                .collect();
            if text("posture") != Some("confined") {
                loosened.push("posture".to_owned());
            }
            let carries = service
                .get("network")
                .and_then(|network| network.get("egress_for"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned);
            (text("id").unwrap_or_default().to_owned(), loosened, carries)
        })
        .collect()
}

#[test]
fn the_gate_and_its_egress_are_confined_and_publish_take_and_mount_nothing() {
    assert_eq!(
        services(MANIFEST),
        [
            ("request-gate".to_owned(), Vec::new(), None),
            (
                "request-gate-egress".to_owned(),
                Vec::new(),
                Some("request-gate".to_owned())
            ),
        ]
    );
    assert_eq!(
        services("[[service]]\nid = \"loose\"\nport = 80\nposture = \"standard\"\n"),
        [(
            "loose".to_owned(),
            vec!["port".to_owned(), "posture".to_owned()],
            None
        )]
    );
}

#[test]
fn the_gate_reaches_plex_tv_through_its_egress_on_the_port_the_egress_listens_on() {
    let declared = declared(MANIFEST);
    let of = |id: &str| {
        declared
            .iter()
            .find(|service| service.get("id").and_then(toml::Value::as_str) == Some(id))
    };
    let through = of("request-gate")
        .and_then(|gate| gate.get("env"))
        .and_then(|env| env.get("LEMONFIBER_REQUEST_GATE_PLEX_TV_THROUGH"))
        .and_then(toml::Value::as_str);
    let listens = of("request-gate-egress")
        .and_then(|egress| egress.get("listens"))
        .and_then(toml::Value::as_integer);

    assert_eq!(
        through.map(str::to_owned),
        Some(format!(
            "http://request-gate-egress:{}",
            crate::egress::PORT
        ))
    );
    assert_eq!(listens, Some(i64::from(crate::egress::PORT)));
}
