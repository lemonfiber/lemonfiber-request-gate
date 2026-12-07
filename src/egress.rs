//! The gate's egress: a second service from the same image, holding nothing, that carries
//! the gate's one call to plex.tv out of the machine.
//!
//! The gate keeps no route off the host. It reaches plex.tv only through this service,
//! over a network the two share alone, as an HTTPS proxy: the gate asks for a tunnel to
//! plex.tv's port 443 and runs its own TLS to plex.tv through it, so nothing here reads what
//! it carries. A tunnel to anywhere else, and every other request, is refused and carried
//! nowhere, its health asked for included: the image's health check reads that refusal as
//! the egress being up.
//!
//! plex.tv is resolved before a tunnel to it is opened, and refused where any address it
//! stands for is not out on the internet, as the core's `lemonfiber-outward` classes
//! addresses: an answer naming this machine or the network it sits on would carry the gate
//! inside. The tunnel connects to the addresses that check passed, never to the name, so
//! the name is not asked again.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use lemonfiber_outward::{outward, Inward};
use lemonfiber_ports::resolve::Resolver;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Where the egress listens inside its container, which only the gate reaches.
pub(crate) const PORT: u16 = 3128;

/// The one place it carries anything to, as a tunnel names it.
const PLEX_TV: &str = "plex.tv:443";

/// The one host it carries anything to.
const HOST: &str = "plex.tv";

/// The port it reaches that host on.
const REACHED: u16 = 443;

/// The most of a request's head it reads before it refuses it.
const HEAD: usize = 8 * 1024;

/// How long a request's head may take to arrive.
const PATIENCE: Duration = Duration::from_secs(10);

/// What a tunnel opened is answered with.
const OPENED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

/// What every request but a tunnel to plex.tv is answered with.
pub(crate) const REFUSED: &[u8] =
    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// What a tunnel to plex.tv that could not be opened is answered with.
const UNREACHED: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// What one request asks of the egress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// A tunnel to plex.tv's port 443.
    Tunnel,
    /// Anything else.
    Other,
}

/// What the request whose head is `head` asks: a tunnel to plex.tv's port 443 named exactly,
/// or anything else.
pub(crate) fn asked(head: &str) -> Asked {
    let mut words = head.lines().next().unwrap_or_default().split(' ');
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("CONNECT"), Some(authority), Some(version), None)
            if authority.eq_ignore_ascii_case(PLEX_TV) && version.starts_with("HTTP/1.") =>
        {
            Asked::Tunnel
        }
        _ => Asked::Other,
    }
}

/// Every address plex.tv stands for at its port 443, each out on the internet, as
/// `resolver` answers it.
///
/// # Errors
///
/// Where `resolver` cannot say what the name stands for, it stands for nothing, or any
/// address it stands for is not out on the internet, even beside one that is.
pub(crate) async fn reached(resolver: &dyn Resolver) -> Result<Vec<SocketAddr>, Inward> {
    let addresses = outward(resolver, HOST, REACHED).await?;
    Ok(addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, REACHED))
        .collect())
}

/// What opens a tunnel's connection to the addresses plex.tv was just checked against.
pub(crate) trait Connecting: Send + Sync {
    /// A connection to the first of `to` that takes one, or why none did.
    fn connected<'a>(
        &'a self,
        to: &'a [SocketAddr],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + 'a>>;
}

/// Straight to the addresses, over the container's own network.
pub(crate) struct Direct;

impl Connecting for Direct {
    fn connected<'a>(
        &'a self,
        to: &'a [SocketAddr],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + 'a>> {
        Box::pin(TcpStream::connect(to))
    }
}

/// What a tunnel to plex.tv is answered with where it is not opened, and why, said in the
/// answer's body.
pub(crate) fn declined(why: &Inward) -> Vec<u8> {
    let (status, said) = match why {
        Inward::Internal(address) => (
            "403 Forbidden",
            format!("{HOST} stands for {address}, which is not out on the internet"),
        ),
        Inward::Unresolved(said) => (
            "502 Bad Gateway",
            format!("{HOST} could not be resolved: {said}"),
        ),
        Inward::Nowhere | Inward::Nameless => {
            ("502 Bad Gateway", format!("{HOST} stands for no address"))
        }
    };
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
        said.len()
    )
    .into_bytes()
}

/// What tells the egress where plex.tv is and what opens each tunnel to it.
#[derive(Clone)]
pub(crate) struct Carrying {
    /// What says which addresses plex.tv stands for.
    pub(crate) resolver: Arc<dyn Resolver>,
    /// What connects a tunnel to the addresses plex.tv was checked against.
    pub(crate) connecting: Arc<dyn Connecting>,
}

/// What tells the egress to stop.
pub(crate) type Stopping = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What hands the egress each connection to carry.
pub(crate) trait Accepting: Sync {
    /// The next connection, or why none can be taken.
    fn accepted(&self) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + '_>>;
}

impl Accepting for TcpListener {
    fn accepted(&self) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + '_>> {
        Box::pin(async move { self.accept().await.map(|(stream, _)| stream) })
    }
}

/// Carry tunnels to plex.tv, as `carrying` reaches it, for each connection on `at`, until
/// one cannot be taken or `stopped` resolves; why it stopped, or nothing where it was told
/// to.
pub(crate) async fn serve_at(
    at: SocketAddr,
    carrying: Carrying,
    stopped: Stopping,
) -> Option<std::io::Error> {
    match TcpListener::bind(at).await {
        Ok(listener) => serve(&listener, carrying, stopped).await,
        Err(error) => Some(error),
    }
}

/// Carry tunnels to plex.tv, as `carrying` reaches it, for each connection `accepting`
/// hands over, until one cannot be taken or `stopped` resolves; why it stopped, or nothing
/// where it was told to.
pub(crate) async fn serve(
    accepting: &dyn Accepting,
    carrying: Carrying,
    mut stopped: Stopping,
) -> Option<std::io::Error> {
    loop {
        tokio::select! {
            () = &mut stopped => return None,
            accepted = accepting.accepted() => match accepted {
                Ok(stream) => spawned(stream, &carrying),
                Err(error) => return Some(error),
            },
        }
    }
}

/// Carry the connection `stream` on a task of its own, to plex.tv as `carrying` reaches it.
fn spawned(stream: TcpStream, carrying: &Carrying) {
    let carrying = carrying.clone();
    tokio::spawn(async move { carried(stream, &carrying).await });
}

/// Answer the one request `stream` makes, carrying it to plex.tv as `carrying` reaches it
/// where it asks for a tunnel there.
async fn carried(mut stream: TcpStream, carrying: &Carrying) {
    let Ok(Some((head, rest))) = tokio::time::timeout(PATIENCE, head_of(&mut stream))
        .await
        .unwrap_or(Ok(None))
    else {
        let _ = stream.write_all(REFUSED).await;
        return;
    };
    match asked(&head) {
        Asked::Other => {
            let _ = stream.write_all(REFUSED).await;
        }
        Asked::Tunnel => {
            let addresses = match reached(carrying.resolver.as_ref()).await {
                Ok(addresses) => addresses,
                Err(why) => {
                    if let Inward::Internal(address) = &why {
                        eprintln!("request-gate: refused {HOST}, which stands for {address}");
                    }
                    let _ = stream.write_all(&declined(&why)).await;
                    return;
                }
            };
            let Ok(mut upstream) = carrying.connecting.connected(&addresses).await else {
                let _ = stream.write_all(UNREACHED).await;
                return;
            };
            let _ = tunnelled(&mut stream, &mut upstream, &rest).await;
        }
    }
}

/// Open the tunnel on `stream`, hand `upstream` what came after the request's head, then
/// carry each side to the other until either closes.
async fn tunnelled(
    stream: &mut TcpStream,
    upstream: &mut TcpStream,
    rest: &[u8],
) -> std::io::Result<(u64, u64)> {
    stream.write_all(OPENED).await?;
    upstream.write_all(rest).await?;
    tokio::io::copy_bidirectional(stream, upstream).await
}

/// The head of the request `stream` makes, and whatever came after it, or none where it
/// does not end within [`HEAD`] bytes.
async fn head_of(stream: &mut TcpStream) -> std::io::Result<Option<(String, Vec<u8>)>> {
    let mut read = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        if let Some(end) = read.windows(4).position(|window| window == b"\r\n\r\n") {
            let rest = read.split_off(end + 4);
            return Ok(String::from_utf8(read).ok().map(|head| (head, rest)));
        }
        if read.len() > HEAD {
            return Ok(None);
        }
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            return Ok(None);
        }
        read.extend_from_slice(chunk.get(..count).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests;
