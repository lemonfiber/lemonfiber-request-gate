//! What the request service sent, read into the parts the list is matched against.
//!
//! Nothing here is passed upstream. The list reads the method, the path's segments,
//! the query parameters it names and the body fields it names, and builds its own
//! request from them.

use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderName, Method, Uri};

/// One call, as the request service made it.
#[derive(Clone)]
pub(crate) struct Asked {
    /// Its method.
    pub(crate) method: Method,
    /// Its path, as sent, without the query string: what the record holds.
    pub(crate) path: String,
    /// The path's first segment, which names the route.
    pub(crate) route: String,
    /// The segments after the route, in lower case: the upstreams match a path
    /// without regard to case, and so does the list.
    pub(crate) segments: Vec<String>,
    /// Its query parameters.
    pub(crate) query: Query,
    /// The fields of its `Authorization: MediaBrowser …` header.
    pub(crate) authorisation: Fields,
    /// Its headers, of which the list reads only those it names.
    pub(crate) headers: HeaderMap,
    /// Its body, where it was no larger than the gate reads.
    pub(crate) body: Option<Bytes>,
}

/// Debugged without its headers and its body, and with its query and authorisation by
/// their names, since any of them can carry the token the call presents.
impl std::fmt::Debug for Asked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Asked")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("route", &self.route)
            .field("segments", &self.segments)
            .field("query", &self.query)
            .field("authorisation", &self.authorisation)
            .finish_non_exhaustive()
    }
}

impl Asked {
    /// The call `method` made to `uri` with `headers` and `body`.
    pub(crate) fn new(method: Method, uri: &Uri, headers: &HeaderMap, body: Option<Bytes>) -> Self {
        let mut segments = uri.path().split('/').skip(1);
        let route = segments.next().unwrap_or_default().to_owned();
        let rest: Vec<&str> = segments.collect();
        Self::made(method, uri, headers, body, route, &rest)
    }

    /// The call `method` made to `uri` with `headers` and `body` on a route that answers
    /// on a port of its own, `route`, so that every segment of its path is the call's.
    pub(crate) fn on(
        route: &str,
        method: Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: Option<Bytes>,
    ) -> Self {
        let segments: Vec<&str> = uri.path().split('/').skip(1).collect();
        Self::made(method, uri, headers, body, route.to_owned(), &segments)
    }

    fn made(
        method: Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: Option<Bytes>,
        route: String,
        segments: &[&str],
    ) -> Self {
        let path = uri.path().to_owned();
        Self {
            method,
            route,
            segments: segments
                .iter()
                .map(|one| one.to_ascii_lowercase())
                .collect(),
            query: Query::parse(uri.query()),
            authorisation: Fields::of(
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok()),
            ),
            headers: headers.clone(),
            body,
            path,
        }
    }

    /// The one token the call presents as `first` and in each of `headers`: nothing where
    /// it presents none, sends one of those headers twice, or presents two that differ.
    pub(crate) fn presented<'a>(
        &'a self,
        first: Option<&'a str>,
        headers: &[HeaderName],
    ) -> Option<&'a str> {
        let mut tokens = Vec::from_iter(first);
        for name in headers {
            let mut sent = self.headers.get_all(name).iter();
            match (sent.next(), sent.next()) {
                (Some(one), None) => tokens.push(one.to_str().ok()?),
                (Some(_), Some(_)) => return None,
                (None, _) => {}
            }
        }
        let (token, others) = tokens.split_first()?;
        others.iter().all(|other| other == token).then_some(*token)
    }

    /// The segments after the route, as the list matches them.
    pub(crate) fn segments(&self) -> Vec<&str> {
        self.segments.iter().map(String::as_str).collect()
    }
}

/// A call's query parameters, in the order sent.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Query(Vec<(String, String)>);

/// Debugged by the parameters' names alone.
impl std::fmt::Debug for Query {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("Query")
            .field(&named(&self.0))
            .finish()
    }
}

/// A parameter was sent twice, so which one is meant cannot be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Twice;

impl Query {
    /// The parameters in `query`.
    fn parse(query: Option<&str>) -> Self {
        Self(
            url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
                .into_owned()
                .collect(),
        )
    }

    /// The one value of the parameter `name`, matched without regard to case, as the
    /// upstreams match it; nothing where it was not sent.
    pub(crate) fn one(&self, name: &str) -> Result<Option<&str>, Twice> {
        let mut named = self
            .0
            .iter()
            .filter(|(sent, _)| sent.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str());
        let first = named.next();
        match named.next() {
            Some(_) => Err(Twice),
            None => Ok(first),
        }
    }
}

/// The `key="value"` fields of a `MediaBrowser` authorisation header.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Fields(Vec<(String, String)>);

/// Debugged by the fields' names alone.
impl std::fmt::Debug for Fields {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("Fields")
            .field(&named(&self.0))
            .finish()
    }
}

/// The names of `pairs`, without their values.
fn named(pairs: &[(String, String)]) -> Vec<&str> {
    pairs.iter().map(|(name, _)| name.as_str()).collect()
}

/// How the header's scheme is spelled.
pub(crate) const SCHEME: &str = "MediaBrowser ";

impl Fields {
    /// The fields of `header`, where it is in the `MediaBrowser` scheme.
    fn of(header: Option<&str>) -> Self {
        let fields = header
            .and_then(|value| {
                value
                    .get(..SCHEME.len())
                    .filter(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
                    .and_then(|_| value.get(SCHEME.len()..))
            })
            .unwrap_or_default()
            .split(',')
            .filter_map(|field| {
                let (key, value) = field.split_once('=')?;
                Some((
                    key.trim().to_owned(),
                    value.trim().trim_matches('"').to_owned(),
                ))
            })
            .collect();
        Self(fields)
    }

    /// The field `name`, matched without regard to case.
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[cfg(test)]
mod tests;
