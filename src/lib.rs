//! What the request gate says of itself to the core, which its program answers and its
//! tests hold to `plugin.toml`.

use lemonfiber_contract::adapter::{About, Statement};
use lemonfiber_contract::capabilities::request::gate;
use lemonfiber_contract::Spoken;

/// What it calls itself as the upstream it answers for.
pub const UPSTREAM: &str = "lemonfiber request gate";

/// The minor of `request.gate` it knows every operation and field up to.
const REQUEST_GATE_MINOR: u32 = 0;

/// The one contract it speaks, offering every operation of it.
const SPEAKS: &[Spoken] = &[gate::speaking(REQUEST_GATE_MINOR)];

/// What it states of itself: what it speaks and offers, for itself.
#[must_use]
pub fn statement() -> Statement {
    Statement {
        speaks: SPEAKS,
        upstream: UPSTREAM,
        releases: Vec::new(),
    }
}

/// What it says it is.
#[must_use]
pub fn about() -> About {
    statement().about()
}
