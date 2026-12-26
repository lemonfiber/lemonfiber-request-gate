# AGENTS.md — lemonfiber-request-gate

> **Start at the roadmap and board on [lemonfiber.app](https://lemonfiber.app),
> rendered from the report of where every unreleased version stands. Then the
> rules** every repository shares:
> [working in the repositories](https://github.com/lemonfiber/spec/blob/main/50-governance/working-in-the-repositories.md)
> and [the rules for agents](https://github.com/lemonfiber/spec/blob/main/50-governance/ai-contributors.md).
> This file holds only what is true of this repository.

## What this repo is

The request gate: the request service's one path to the curators that file series and films and to the media server, Jellyfin, Emby or Plex (ADR-0032, ADR-0057, ADR-0060). One Rust crate and one distroless image that publishes no port. See the spec:
[`30-repos/lemonfiber-request-gate.md`](https://github.com/lemonfiber/spec/blob/main/30-repos/lemonfiber-request-gate.md).

## The one rule you cannot break here

**Nothing is forwarded as it came.** Every call on the list is built by the gate itself from the parameters and body fields ADR-0032 names, and every other call is refused with 403 and recorded. A route that passes a request, a header or a token through is a defect however it is reached. A curator's route is asked over `library.curate`, of the curator's adapter, under the request key the core minted for the gate there; the gate never holds a curator's own key. The routes, their credentials and their tokens arrive over `request.gate`, under the plugin's key, on a port of its own that the request service never reaches. The media server is reached only over TLS, and only where the certificate it presents is one its route pins; a route that pins none reaches nothing. The one thing passed on as it came is a member's own Plex sign-in, `/users/account.json` with their own token, which the plex.tv front hands to plex.tv unchanged (C6-R28); plex.tv's account read is the gate's only egress (C6-R22).

## Code standards (enforced)

- `unsafe` is **forbidden**. No `unwrap`/`expect`/`panic`/`todo` in non-test code.
- **No lint suppressions in `src/`**: change the code or the rule, never `#[allow]`.
- The image stays distroless and non-root, with nothing in it but the binary.
- **`conformance/request.gate@1/` holds one recording per case of `request.gate@1`**, which the image `plugin.toml` pins answers itself (`ARCH-R344`), written by `lemonfiber plugin record .` at the core `targets.toml` names. Re-record whenever an answer or the pinned image changes; a credential minted for a run is recorded as `{minted:sha256}` where an answer holds its SHA-256. `tests/conformance.rs` holds them to the one judge the core reads recordings with, and what `src/lib.rs` says the service speaks to `plugin.toml` (`ARCH-R988`).
