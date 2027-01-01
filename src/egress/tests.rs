use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lemonfiber_outward::Inward;
use lemonfiber_ports::resolve::Resolver;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{
    Accepting, Asked, Carrying, Connecting, Direct, OPENED, asked, declined, reached, serve,
    serve_at,
};

#[test]
fn only_a_tunnel_to_plex_tvs_port_443_named_exactly_is_carried() {
    for head in [
        "CONNECT plex.tv:443 HTTP/1.1\r\nHost: plex.tv:443\r\n\r\n",
        "CONNECT PLEX.TV:443 HTTP/1.0\r\n\r\n",
    ] {
        assert_eq!(asked(head), Asked::Tunnel, "{head}");
    }
    for head in [
        "CONNECT discover.provider.plex.tv:443 HTTP/1.1\r\n\r\n",
        "CONNECT plex.tv:80 HTTP/1.1\r\n\r\n",
        "CONNECT plex.tv HTTP/1.1\r\n\r\n",
        "CONNECT plex.tv:443.example.org:443 HTTP/1.1\r\n\r\n",
        "CONNECT example.org:443 HTTP/1.1\r\n\r\n",
        "CONNECT plex.tv:443 HTTP/1.1 extra\r\n\r\n",
        "CONNECT plex.tv:443 SPDY/3\r\n\r\n",
        "GET https://plex.tv/users/account.json HTTP/1.1\r\n\r\n",
        "POST /health HTTP/1.1\r\n\r\n",
        "GET /health HTTP/1.1\r\n\r\n",
        "",
    ] {
        assert_eq!(asked(head), Asked::Other, "{head:?}");
    }
}

/// plex.tv standing for the same addresses every time, or for none for the reason given,
/// and each name it was asked kept.
struct Answering {
    answer: Result<Vec<IpAddr>, String>,
    asked: Mutex<Vec<(String, u16)>>,
}

impl Answering {
    fn standing_for(addresses: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answer: Ok(addresses
                .iter()
                .filter_map(|address| address.parse().ok())
                .collect()),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn failing(why: &str) -> Arc<Self> {
        Arc::new(Self {
            answer: Err(why.to_owned()),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<(String, u16)> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl Resolver for Answering {
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((host.to_owned(), port));
        }
        self.answer.clone()
    }
}

/// Every tunnel connected to one address, each list of addresses it was handed kept.
struct Standing {
    at: SocketAddr,
    handed: Mutex<Vec<Vec<SocketAddr>>>,
}

impl Standing {
    fn at(at: SocketAddr) -> Arc<Self> {
        Arc::new(Self {
            at,
            handed: Mutex::new(Vec::new()),
        })
    }

    fn handed(&self) -> Vec<Vec<SocketAddr>> {
        self.handed
            .lock()
            .map(|handed| handed.clone())
            .unwrap_or_default()
    }
}

impl Connecting for Standing {
    fn connected<'a>(
        &'a self,
        to: &'a [SocketAddr],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + 'a>> {
        if let Ok(mut handed) = self.handed.lock() {
            handed.push(to.to_vec());
        }
        Box::pin(TcpStream::connect(self.at))
    }
}

fn addresses(written: &[&str]) -> Vec<SocketAddr> {
    written
        .iter()
        .filter_map(|address| address.parse().ok())
        .collect()
}

#[tokio::test]
async fn plex_tv_standing_for_addresses_out_on_the_internet_is_reached_at_each_on_port_443() {
    let resolver = Answering::standing_for(&["1.1.1.1", "2606:4700:4700::1111"]);

    assert_eq!(
        reached(resolver.as_ref()).await,
        Ok(addresses(&["1.1.1.1:443", "[2606:4700:4700::1111]:443"]))
    );
    assert_eq!(resolver.asked(), [("plex.tv".to_owned(), 443)]);
}

#[tokio::test]
async fn plex_tv_standing_for_an_address_inside_the_machine_or_its_network_is_refused() {
    for (class, address) in [
        ("loopback", "127.0.0.1"),
        ("loopback", "::1"),
        ("private", "10.1.2.3"),
        ("private", "172.16.0.1"),
        ("private, the engine's host gateway", "172.17.0.1"),
        ("private", "192.168.1.1"),
        ("shared, a carrier's NAT", "100.64.0.1"),
        ("link-local, cloud metadata", "169.254.169.254"),
        ("link-local", "fe80::1"),
        ("unique-local", "fc00::1"),
        ("unique-local", "fd12:3456::1"),
        ("unspecified", "0.0.0.0"),
        ("unspecified", "::"),
        ("multicast", "224.0.0.1"),
        ("multicast", "ff02::1"),
        ("broadcast", "255.255.255.255"),
        ("mapped loopback", "::ffff:127.0.0.1"),
        ("mapped private", "::ffff:10.0.0.1"),
        ("mapped link-local", "::ffff:169.254.169.254"),
        ("compatible loopback", "::127.0.0.1"),
        ("NAT64 private", "64:ff9b::a00:1"),
        ("6to4 private", "2002:c0a8:101::1"),
    ] {
        let resolver = Answering::standing_for(&[address]);
        let Ok(inside) = address.parse::<IpAddr>() else {
            unreachable!("{address} is an address")
        };

        assert_eq!(
            reached(resolver.as_ref()).await,
            Err(Inward::Internal(inside)),
            "{class}: {address}"
        );
    }
}

#[tokio::test]
async fn plex_tv_standing_for_an_address_inside_beside_one_outside_is_refused_whichever_comes_first()
 {
    let inside = IpAddr::from([10, 0, 0, 1]);
    for answer in [["1.1.1.1", "10.0.0.1"], ["10.0.0.1", "1.1.1.1"]] {
        let resolver = Answering::standing_for(&answer);

        assert_eq!(
            reached(resolver.as_ref()).await,
            Err(Inward::Internal(inside)),
            "{answer:?}"
        );
    }
}

#[tokio::test]
async fn plex_tv_standing_for_nothing_or_that_cannot_be_resolved_is_not_reached() {
    assert_eq!(
        reached(Answering::standing_for(&[]).as_ref()).await,
        Err(Inward::Nowhere)
    );
    assert_eq!(
        reached(Answering::failing("no such host").as_ref()).await,
        Err(Inward::Unresolved("no such host".to_owned()))
    );
}

#[test]
fn a_tunnel_not_opened_is_answered_with_why() {
    let inside = IpAddr::from([10, 0, 0, 1]);
    for (why, answer) in [
        (
            Inward::Internal(inside),
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 61\r\nConnection: close\r\n\r\nplex.tv stands for 10.0.0.1, which is not out on the internet",
        ),
        (
            Inward::Unresolved("no such host".to_owned()),
            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 43\r\nConnection: close\r\n\r\nplex.tv could not be resolved: no such host",
        ),
        (
            Inward::Nowhere,
            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 29\r\nConnection: close\r\n\r\nplex.tv stands for no address",
        ),
        (
            Inward::Nameless,
            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 29\r\nConnection: close\r\n\r\nplex.tv stands for no address",
        ),
    ] {
        assert_eq!(
            String::from_utf8(declined(&why)).unwrap_or_default(),
            answer,
            "{why:?}"
        );
    }
}

/// An upstream standing in for plex.tv, the egress in front of it resolving plex.tv as
/// `resolver` does, and what the egress handed its connections.
async fn egress_resolving(
    resolver: Arc<Answering>,
) -> Option<(SocketAddr, TcpListener, Arc<Standing>)> {
    let upstream = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let egress = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let standing = Standing::at(upstream.local_addr().ok()?);
    let at = egress.local_addr().ok()?;
    let carrying = Carrying {
        resolver,
        connecting: standing.clone(),
    };
    tokio::spawn(async move { serve(&egress, carrying, Box::pin(std::future::pending())).await });
    Some((at, upstream, standing))
}

/// The egress, plex.tv standing for one address out on the internet.
async fn egress() -> Option<(SocketAddr, TcpListener, Arc<Standing>)> {
    egress_resolving(Answering::standing_for(&["1.1.1.1"])).await
}

/// Everything `at` answers to `asked`, once it closes.
async fn answer_to(at: SocketAddr, asked: &[u8]) -> Vec<u8> {
    let Ok(mut stream) = TcpStream::connect(at).await else {
        return Vec::new();
    };
    let _ = stream.write_all(asked).await;
    let mut answered = Vec::new();
    let _ = stream.read_to_end(&mut answered).await;
    answered
}

#[tokio::test]
async fn a_tunnel_to_plex_tv_standing_for_an_address_inside_is_refused_saying_why_and_carried_nowhere()
 {
    for answer in [
        &["10.0.0.1"][..],
        &["1.1.1.1", "10.0.0.1"],
        &["::ffff:127.0.0.1"],
    ] {
        let resolver = Answering::standing_for(answer);
        let served = egress_resolving(resolver.clone()).await;
        assert!(served.is_some());
        let Some((at, upstream, standing)) = served else {
            return;
        };

        let answered = answer_to(at, b"CONNECT plex.tv:443 HTTP/1.1\r\n\r\n").await;

        assert!(answered.starts_with(b"HTTP/1.1 403"), "{answer:?}");
        assert!(
            String::from_utf8_lossy(&answered).ends_with("which is not out on the internet"),
            "{answer:?}"
        );
        let accepted =
            tokio::time::timeout(std::time::Duration::from_millis(200), upstream.accept()).await;
        assert!(accepted.is_err(), "{answer:?}");
        assert!(standing.handed().is_empty(), "{answer:?}");
        assert_eq!(resolver.asked(), [("plex.tv".to_owned(), 443)]);
    }
}

#[tokio::test]
async fn a_tunnel_to_plex_tv_that_cannot_be_resolved_is_answered_bad_gateway_saying_why() {
    let served = egress_resolving(Answering::failing("no such host")).await;
    assert!(served.is_some());
    let Some((at, _upstream, standing)) = served else {
        return;
    };

    let answered = answer_to(at, b"CONNECT plex.tv:443 HTTP/1.1\r\n\r\n").await;

    assert!(answered.starts_with(b"HTTP/1.1 502"));
    assert!(
        String::from_utf8_lossy(&answered).ends_with("plex.tv could not be resolved: no such host")
    );
    assert_eq!(standing.handed(), [] as [Vec<std::net::SocketAddr>; 0]);
}

#[tokio::test]
async fn directly_a_tunnel_connects_to_the_first_address_handed_that_answers() {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
        return;
    };
    let Ok(at) = listener.local_addr() else {
        return;
    };

    let connected = Direct.connected(&[at]).await;

    assert_eq!(
        connected.and_then(|stream| stream.peer_addr()).ok(),
        Some(at)
    );
}

/// Everything `at` answers to `asked`, once it closes or `read` bytes have come.
async fn answer(at: SocketAddr, asked: &[u8], read: usize) -> Vec<u8> {
    let Ok(mut stream) = TcpStream::connect(at).await else {
        return Vec::new();
    };
    let _ = stream.write_all(asked).await;
    let mut answer = vec![0_u8; read];
    let mut got = 0;
    while got < read {
        match stream.read(answer.get_mut(got..).unwrap_or_default()).await {
            Ok(0) | Err(_) => break,
            Ok(count) => got += count,
        }
    }
    answer.truncate(got);
    answer
}

#[tokio::test]
async fn a_tunnel_to_plex_tv_carries_what_is_sent_both_ways_and_reads_none_of_it() {
    let served = egress().await;
    assert!(served.is_some());
    let Some((at, upstream, standing)) = served else {
        return;
    };
    let echoing = tokio::spawn(async move {
        if let Ok((mut stream, _)) = upstream.accept().await {
            let mut sent = [0_u8; 5];
            if stream.read_exact(&mut sent).await.is_ok() {
                let _ = stream.write_all(&sent).await;
            }
            let mut after = Vec::new();
            let _ = stream.read_to_end(&mut after).await;
        }
    });

    let answered = answer(
        at,
        b"CONNECT plex.tv:443 HTTP/1.1\r\nHost: plex.tv:443\r\n\r\nhello",
        OPENED.len() + 5,
    )
    .await;

    assert_eq!(answered, [OPENED, b"hello"].concat());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), echoing)
            .await
            .is_ok(),
        "the tunnel was never closed upstream once the gate closed its side"
    );
    assert_eq!(standing.handed(), [addresses(&["1.1.1.1:443"])]);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
}

#[tokio::test]
async fn the_gates_account_read_runs_its_own_tls_to_plex_tv_through_the_tunnel() {
    let served = egress().await;
    assert!(served.is_some());
    let Some((at, upstream, standing)) = served else {
        return;
    };
    let through = crate::serving::through(Some(&format!("http://{at}")));
    assert!(through.is_ok());
    let Ok(through) = through else {
        return;
    };
    let asking = tokio::spawn(async move {
        crate::plextv::PlexTv::at(crate::plextv::BASE, through)
            .owner("a-token")
            .await
    });

    let carried = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (mut stream, _) = upstream.accept().await.ok()?;
        let mut header = [0_u8; 5];
        stream.read_exact(&mut header).await.ok()?;
        let [_, _, _, high, low] = header;
        let mut hello = vec![0_u8; usize::from(u16::from_be_bytes([high, low]))];
        stream.read_exact(&mut hello).await.ok()?;
        Some([header.as_slice(), &hello].concat())
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();

    assert_eq!(
        carried.first(),
        Some(&0x16),
        "a TLS handshake, not plain text"
    );
    assert!(carried.windows(7).any(|seen| seen == b"plex.tv"));
    assert!(!carried.windows(4).any(|seen| seen == b"GET "));
    assert_eq!(standing.handed(), [addresses(&["1.1.1.1:443"])]);
    asking.abort();
}

#[tokio::test]
async fn a_tunnel_anywhere_else_or_any_other_request_is_refused_and_carried_nowhere() {
    let served = egress().await;
    assert!(served.is_some());
    let Some((at, upstream, standing)) = served else {
        return;
    };

    for asked in [
        b"CONNECT example.org:443 HTTP/1.1\r\n\r\n".as_slice(),
        b"CONNECT discover.provider.plex.tv:443 HTTP/1.1\r\n\r\n",
        b"GET http://plex.tv/ HTTP/1.1\r\nHost: plex.tv\r\n\r\n",
        b"GET /health HTTP/1.1\r\nHost: egress\r\n\r\n",
        b"no request at all",
    ] {
        let answered = answer(at, asked, 64).await;
        assert!(
            answered.starts_with(b"HTTP/1.1 403"),
            "{}",
            String::from_utf8_lossy(asked)
        );
    }
    let accepted =
        tokio::time::timeout(std::time::Duration::from_millis(200), upstream.accept()).await;
    assert!(accepted.is_err());
    assert_eq!(standing.handed(), [] as [Vec<std::net::SocketAddr>; 0]);
}

#[tokio::test]
async fn a_tunnel_to_a_plex_tv_that_does_not_answer_is_answered_bad_gateway() {
    let Some(nobody) = std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|listener| listener.local_addr().ok())
    else {
        return;
    };
    let Ok(egress) = TcpListener::bind("127.0.0.1:0").await else {
        return;
    };
    let Ok(at) = egress.local_addr() else {
        return;
    };
    let carrying = Carrying {
        resolver: Answering::standing_for(&["1.1.1.1"]),
        connecting: Standing::at(nobody),
    };
    tokio::spawn(async move { serve(&egress, carrying, Box::pin(std::future::pending())).await });

    let answered = answer(at, b"CONNECT plex.tv:443 HTTP/1.1\r\n\r\n", 64).await;

    assert!(answered.starts_with(b"HTTP/1.1 502"));
}

#[tokio::test]
async fn a_head_too_long_or_cut_short_is_refused_and_carried_nowhere() {
    let served = egress().await;
    assert!(served.is_some());
    let Some((at, _upstream, _standing)) = served else {
        return;
    };
    let long = [b"GET /".as_slice(), &[b'a'; 9 * 1024]].concat();
    assert!(answer(at, &long, 64).await.starts_with(b"HTTP/1.1 403"));

    let Ok(mut stream) = TcpStream::connect(at).await else {
        return;
    };
    let _ = stream.write_all(b"GET /hea").await;
    let _ = stream.shutdown().await;
    let mut answered = Vec::new();
    let _ = stream.read_to_end(&mut answered).await;
    assert!(answered.starts_with(b"HTTP/1.1 403"));
}

/// What hands over no connection, only why.
struct Failing;

impl Accepting for Failing {
    fn accepted(&self) -> Pin<Box<dyn Future<Output = std::io::Result<TcpStream>> + Send + '_>> {
        Box::pin(std::future::ready(Err(std::io::Error::other(
            "no connection to take",
        ))))
    }
}

#[tokio::test]
async fn a_connection_that_cannot_be_taken_stops_it_saying_why() {
    let stopped = serve(
        &Failing,
        carrying_outside(),
        Box::pin(std::future::pending()),
    )
    .await;

    assert_eq!(
        stopped.map(|why| why.to_string()),
        Some("no connection to take".to_owned())
    );
}

#[tokio::test]
async fn told_to_stop_it_stops_with_nothing_wrong() {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
        return;
    };

    assert!(
        serve(
            &listener,
            carrying_outside(),
            Box::pin(std::future::ready(()))
        )
        .await
        .is_none()
    );
}

#[tokio::test]
async fn an_address_already_taken_is_named_as_why_it_cannot_serve() {
    let Ok(taken) = TcpListener::bind("127.0.0.1:0").await else {
        return;
    };
    let Ok(at) = taken.local_addr() else {
        return;
    };

    assert!(
        serve_at(at, carrying_outside(), Box::pin(std::future::pending()))
            .await
            .is_some()
    );
    assert!(
        serve_at(
            "127.0.0.1:0".parse().unwrap_or(at),
            carrying_outside(),
            Box::pin(std::future::ready(()))
        )
        .await
        .is_none()
    );
}

fn carrying_outside() -> Carrying {
    Carrying {
        resolver: Answering::standing_for(&["1.1.1.1"]),
        connecting: Arc::new(Direct),
    }
}
