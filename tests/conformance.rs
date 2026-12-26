//! Every conformance recording, held to the one judge the core reads recordings with, and the
//! contract the service says it speaks, held to the one its manifest names.

use std::path::Path;

use lemonfiber_plugin::conformance::{unpassed, unsaid};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn every_case_the_manifest_declares_passes_the_judge_the_core_reads_recordings_with() {
    assert_eq!(unpassed(root()), Vec::<String>::new());
}

#[test]
fn the_adapter_says_it_speaks_each_contract_exactly_as_the_manifest_names_it() {
    assert_eq!(
        unsaid(
            root(),
            "request-gate",
            &lemonfiber_request_gate::about().speaks
        ),
        Vec::<String>::new()
    );
}
