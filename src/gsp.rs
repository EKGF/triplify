//! Loading the output into an RDF store over the SPARQL 1.1 Graph Store
//! HTTP Protocol: one `POST` of the whole output.
//!
//! Without a graph, the body is N-Quads, posted to the store's dataset
//! endpoint (Oxigraph `/store`, Fuseki `/<ds>`, GraphDB
//! `/repositories/<r>/statements`), which keeps every named graph. With a
//! graph (`--gsp-graph`), the body is N-Triples posted to `?graph=<IRI>`.
//!
//! By default the output is buffered in a temporary file and posted only
//! once the run has succeeded, so a failed run never touches the store.
//! [`GspDelivery::Streamed`] posts while the run is writing, in bounded
//! memory and without disk, but a failed run then aborts a request that the
//! store may already have partly applied.
//!
//! Aborting cancels the request and drops its connection at once, without
//! waiting for the store to take what is left of the body. The body is sent
//! as chunks without a final chunk, so the store sees a request that was
//! cut off, never one that looks complete. Dropping a commit does the same.

use {
    crate::{term::Node, writer::Sink},
    anyhow::Context as _,
    async_fs_io::AsyncFile,
    bytes::Bytes,
    futures::{StreamExt, TryStreamExt},
    http_body_util::{BodyExt, StreamBody, combinators::UnsyncBoxBody},
    hyper::body::Frame,
    std::{
        fmt,
        io::SeekFrom,
        pin::Pin,
        str::FromStr,
        task::{Context, Poll},
    },
    tokio::io::{AsyncWrite, BufWriter},
    tokio_util::io::ReaderStream,
};

/// The environment variable holding a bearer token for the store.
pub const TOKEN_VAR: &str = "TRIPLIFY_GSP_TOKEN";

/// How much of an error response body is reported.
const ERROR_BODY_LIMIT: usize = 1024;

/// An `http://` or `https://` store endpoint, without its credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct GspEndpoint {
    url:   url::Url,
    basic: Option<BasicCredentials>,
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidGspEndpoint {
    #[error("`{0}` is not an http:// or https:// URL: {1}")]
    Url(String, url::ParseError),
    #[error("`{0}` is not an http:// or https:// URL")]
    Scheme(String),
    #[error("the user name or password in `{0}` is not valid UTF-8")]
    Credentials(String),
}

impl GspEndpoint {
    /// Whether an output argument names a store rather than a file.
    pub fn looks_like(s: &str) -> bool {
        let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    }

    /// The endpoint, as described in the run graph (`dcat:accessURL`). A URL
    /// may hold characters, such as `|`, that no IRI can.
    pub fn access_url(&self) -> Option<Node> {
        Node::parse(self.url.as_str()).ok()
    }

    fn request_url(&self, graph: Option<&GspGraph>) -> url::Url {
        let mut url = self.url.clone();
        if let Some(graph) = graph {
            url.query_pairs_mut().append_pair("graph", graph.0.as_str());
        }
        url
    }

    fn names_graph(&self) -> bool {
        self.url
            .query_pairs()
            .any(|(k, _)| k == "graph" || k == "default")
    }
}

impl FromStr for GspEndpoint {
    type Err = InvalidGspEndpoint;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut url = url::Url::parse(s)
            .map_err(|e| InvalidGspEndpoint::Url(redact(s), e))?;
        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return Err(InvalidGspEndpoint::Scheme(redact(s)));
        }
        let basic = BasicCredentials::take(&mut url)
            .map_err(|()| InvalidGspEndpoint::Credentials(redact(s)))?;
        Ok(Self { url, basic })
    }
}

/// The URL text with any `user:password@` removed, for error messages.
fn redact(s: &str) -> String {
    match url::Url::parse(s) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.into()
        },
        Err(_) => "<invalid URL>".into(),
    }
}

impl fmt::Display for GspEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.url.as_str())
    }
}

impl fmt::Debug for GspEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GspEndpoint")
            .field("url", &self.url.as_str())
            .field("basic", &self.basic)
            .finish()
    }
}

/// A secret that never appears in `Debug` output or logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// `user:password@` from the endpoint URL: HTTP Basic authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BasicCredentials {
    user:     String,
    password: Secret,
}

impl BasicCredentials {
    /// Remove the credentials from `url`, percent-decoded.
    fn take(url: &mut url::Url) -> Result<Option<Self>, ()> {
        if url.username().is_empty() && url.password().is_none() {
            return Ok(None);
        }
        let decode = |s: &str| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .map(|s| s.into_owned())
                .map_err(|_| ())
        };
        let user = decode(url.username())?;
        let password = decode(url.password().unwrap_or(""))?;
        url.set_username("")?;
        url.set_password(None)?;
        Ok(Some(Self { user, password: Secret(password) }))
    }

    fn header(&self) -> String {
        use base64::Engine as _;
        let pair = format!("{}:{}", self.user, self.password.0);
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(pair)
        )
    }
}

/// A bearer token for the store, from `TRIPLIFY_GSP_TOKEN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BearerToken(Secret);

impl BearerToken {
    pub fn new(token: impl Into<String>) -> anyhow::Result<Self> {
        let token = token.into();
        anyhow::ensure!(
            !token.trim().is_empty() &&
                token.bytes().all(|b| b.is_ascii_graphic()),
            "the store token must be non-empty printable ASCII"
        );
        Ok(Self(Secret(token)))
    }

    /// The token in `TRIPLIFY_GSP_TOKEN`, if set.
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        match std::env::var(TOKEN_VAR) {
            Ok(token) => Self::new(token).context(TOKEN_VAR).map(Some),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                anyhow::bail!("{TOKEN_VAR} is not valid UTF-8")
            },
        }
    }
}

/// The named graph that receives all triples (`--gsp-graph`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GspGraph(Node);

impl FromStr for GspGraph {
    type Err = iri_rfc3987::IriParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> { Node::parse(s).map(Self) }
}

/// When the output is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GspDelivery {
    /// Spool to a temporary file; post only after the run succeeded.
    #[default]
    Buffered,
    /// Post while the run writes; a failed run aborts the request.
    Streamed,
}

/// Where and how the output is loaded into a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GspTarget {
    endpoint: GspEndpoint,
    graph:    Option<GspGraph>,
    delivery: GspDelivery,
    auth:     Option<Authorization>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Authorization {
    Basic(BasicCredentials),
    Bearer(BearerToken),
}

impl Authorization {
    fn header(&self) -> String {
        match self {
            Self::Basic(b) => b.header(),
            Self::Bearer(t) => format!("Bearer {}", t.0.0),
        }
    }
}

impl GspTarget {
    /// Credentials come from the URL's `user:password@` (Basic) or from
    /// `token` (Bearer); giving both is an error.
    pub fn new(
        endpoint: GspEndpoint,
        graph: Option<GspGraph>,
        delivery: GspDelivery,
        token: Option<BearerToken>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            graph.is_none() || !endpoint.names_graph(),
            "{endpoint} already names a graph; drop its `graph` or `default` \
             parameter or --gsp-graph"
        );
        let auth = match (endpoint.basic.clone(), token) {
            (Some(_), Some(_)) => {
                anyhow::bail!(
                    "credentials in the store URL and in {TOKEN_VAR}: give \
                     only one"
                )
            },
            (Some(basic), None) => Some(Authorization::Basic(basic)),
            (None, Some(token)) => Some(Authorization::Bearer(token)),
            (None, None) => None,
        };
        Ok(Self { endpoint, graph, delivery, auth })
    }

    /// Whether every triple goes into one named graph (N-Triples body).
    pub fn has_graph(&self) -> bool { self.graph.is_some() }

    pub fn endpoint(&self) -> &GspEndpoint { &self.endpoint }

    fn request(
        &self,
        content_type: &'static str,
        length: Option<u64>,
        body: Body,
    ) -> anyhow::Result<hyper::Request<Body>> {
        let uri = self.endpoint.request_url(self.graph.as_ref());
        let mut req = hyper::Request::post(uri.as_str())
            .header(hyper::header::CONTENT_TYPE, content_type);
        if let Some(length) = length {
            req = req.header(hyper::header::CONTENT_LENGTH, length);
        }
        if let Some(auth) = &self.auth {
            let mut value =
                hyper::header::HeaderValue::from_str(&auth.header())
                    .context("credentials are not a valid header value")?;
            value.set_sensitive(true);
            req = req.header(hyper::header::AUTHORIZATION, value);
        }
        Ok(req.body(body)?)
    }

    /// Send one request and fail on any non-2xx response.
    async fn post(
        &self,
        content_type: &'static str,
        length: Option<u64>,
        body: Body,
    ) -> anyhow::Result<()> {
        let request = self.request(content_type, length, body)?;
        let connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(
                rustls::crypto::aws_lc_rs::default_provider(),
            )
            .context("cannot load the system's root certificates")?
            .https_or_http()
            .enable_http1()
            .build();
        let client = hyper_util::client::legacy::Client::builder(
            hyper_util::rt::TokioExecutor::new(),
        )
        .build(connector);
        let response = client
            .request(request)
            .await
            .with_context(|| format!("POST {} failed", self.endpoint))?;
        let status = response.status();
        if status.is_success() {
            tracing::info!("{}: loaded ({status})", self.endpoint);
            return Ok(());
        }
        let mut body = response.into_body();
        let mut text = Vec::new();
        while text.len() < ERROR_BODY_LIMIT {
            match body.frame().await {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        text.extend_from_slice(&data);
                    }
                },
                _ => break,
            }
        }
        text.truncate(ERROR_BODY_LIMIT);
        Err(StoreRejected {
            endpoint: self.endpoint.clone(),
            status,
            body: String::from_utf8_lossy(&text).trim().to_owned(),
        }
        .into())
    }
}

type Body = UnsyncBoxBody<Bytes, std::io::Error>;

fn body(
    stream: impl futures::Stream<Item = std::io::Result<Bytes>> + Send + 'static,
) -> Body {
    StreamBody::new(stream.map_ok(Frame::data)).boxed_unsync()
}

/// Writes an output to a temporary file without a name, which the system
/// removes once it is closed. Dropping the writer hands the file over, if
/// everything written to it was flushed.
struct Spool {
    file:    Option<BufWriter<AsyncFile>>,
    flushed: bool,
    done:    Option<tokio::sync::oneshot::Sender<AsyncFile>>,
}

impl Spool {
    fn new(
        file: AsyncFile,
    ) -> (Self, tokio::sync::oneshot::Receiver<AsyncFile>) {
        let (done, written) = tokio::sync::oneshot::channel();
        let file = Some(BufWriter::with_capacity(1 << 20, file));
        (
            Self { file, flushed: true, done: Some(done) },
            written,
        )
    }

    fn file(&mut self) -> Pin<&mut BufWriter<AsyncFile>> {
        Pin::new(self.file.as_mut().expect("present until dropped"))
    }
}

impl AsyncWrite for Spool {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.flushed = false;
        self.file().poll_write(cx, bytes)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        let flushed = std::task::ready!(self.file().poll_flush(cx));
        self.flushed = flushed.is_ok();
        Poll::Ready(flushed)
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        if let (true, Some(file), Some(done)) =
            (self.flushed, self.file.take(), self.done.take())
        {
            // Nobody waits for it when the run failed: the file is closed.
            let _ = done.send(file.into_inner());
        }
    }
}

/// An output on its way into a store.
pub struct GspUpload {
    writer: Option<Sink>,
    state:  UploadState,
}

enum UploadState {
    Buffered {
        target:       GspTarget,
        content_type: &'static str,
        spool:        tokio::sync::oneshot::Receiver<AsyncFile>,
    },
    Streamed {
        endpoint: GspEndpoint,
        finish:   tokio::sync::oneshot::Sender<bool>,
        task:     Request,
    },
}

/// The task that sends a streamed request. Dropping it cancels the request
/// and closes its connection, wherever the store has got to.
struct Request(tokio::task::JoinHandle<anyhow::Result<()>>);

impl Request {
    fn is_finished(&self) -> bool { self.0.is_finished() }

    /// The request's own result. Cancelling it, by [`Self::cancel`] or by
    /// dropping this, ends it with an error here.
    async fn finished(mut self) -> anyhow::Result<()> { (&mut self.0).await? }

    fn cancel(self) { self.0.abort(); }
}

impl Drop for Request {
    fn drop(&mut self) { self.0.abort(); }
}

impl GspUpload {
    pub async fn start(
        target: &GspTarget,
        content_type: &'static str,
    ) -> anyhow::Result<Self> {
        match target.delivery {
            GspDelivery::Buffered => {
                let file = AsyncFile::anonymous(std::env::temp_dir())
                    .await
                    .context("cannot create a temporary file for the store")?;
                let (writer, spool) = Spool::new(file);
                Ok(Self {
                    writer: Some(Box::pin(writer)),
                    state:  UploadState::Buffered {
                        target: target.clone(),
                        content_type,
                        spool,
                    },
                })
            },
            GspDelivery::Streamed => {
                let (writer, reader) = tokio::io::duplex(1 << 20);
                let (finish, finished) = tokio::sync::oneshot::channel();
                // End the body only if the run succeeded; otherwise fail
                // it, so the request is aborted, not completed.
                let tail = futures::stream::once(async move {
                    match finished.await {
                        Ok(true) => None,
                        _ => {
                            Some(Err(std::io::Error::other(
                                "the run failed; request aborted",
                            )))
                        },
                    }
                })
                .filter_map(std::future::ready);
                let stream =
                    ReaderStream::with_capacity(reader, 1 << 16).chain(tail);
                let owned = target.clone();
                let task = Request(tokio::spawn(async move {
                    owned.post(content_type, None, body(stream)).await
                }));
                Ok(Self {
                    writer: Some(Box::pin(writer)),
                    state:  UploadState::Streamed {
                        endpoint: target.endpoint.clone(),
                        finish,
                        task,
                    },
                })
            },
        }
    }

    /// The write side; take it once.
    pub fn writer(&mut self) -> Sink {
        self.writer.take().expect("GspUpload::writer taken twice")
    }

    /// Everything was written and the run succeeded: load it.
    pub async fn commit(self) -> anyhow::Result<()> {
        drop(self.writer);
        match self.state {
            UploadState::Buffered { target, content_type, spool } => {
                let mut file = spool
                    .await
                    .context("the output for the store was not completed")?;
                let length = file.metadata().await?.len();
                file.seek(SeekFrom::Start(0)).await?;
                let stream = ReaderStream::with_capacity(file, 1 << 16);
                target.post(content_type, Some(length), body(stream)).await
            },
            UploadState::Streamed { finish, task, .. } => {
                let _ = finish.send(true);
                // Dropped with the commit, which cancels the request.
                task.finished().await
            },
        }
    }

    /// The run or the writer failed. A buffered output was never sent; a
    /// streamed request is cancelled and its connection dropped, without
    /// waiting for the store. Returns the store's own error, if it gave one
    /// already, which explains a writer failure better than a broken pipe.
    pub async fn abort(self) -> Option<anyhow::Error> {
        drop(self.writer);
        match self.state {
            UploadState::Buffered { .. } => None,
            UploadState::Streamed { endpoint, finish, task } => {
                tracing::warn!(
                    "{endpoint}: the run failed while streaming; the store \
                     may hold part of the output if it does not load each \
                     request atomically"
                );
                // The request is over, or about to be, when it has its
                // result or hyper dropped the body (which closed `finish`):
                // then it does not wait for the store.
                if !task.is_finished() && !finish.is_closed() {
                    task.cancel();
                    tracing::debug!("{endpoint}: request cancelled");
                    return None;
                }
                match task.finished().await {
                    Err(e) if e.is::<StoreRejected>() => Some(e),
                    Err(e) => {
                        tracing::debug!("request aborted: {e:#}");
                        None
                    },
                    Ok(()) => None,
                }
            },
        }
    }
}

/// The store answered with a non-2xx status.
#[derive(Debug, thiserror::Error)]
#[error("{endpoint} answered {status}: {body}")]
pub struct StoreRejected {
    endpoint: GspEndpoint,
    status:   hyper::StatusCode,
    /// The first KiB of the response body.
    body:     String,
}

impl StoreRejected {
    pub fn status(&self) -> hyper::StatusCode { self.status }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints() {
        assert!(GspEndpoint::looks_like("HTTPS://store/x"));
        assert!(GspEndpoint::looks_like(
            "http://localhost:7878/store"
        ));
        assert!(!GspEndpoint::looks_like("s3://b/k.nq"));
        assert!(!GspEndpoint::looks_like("out.nq"));
        assert!("ftp://x/y".parse::<GspEndpoint>().is_err());
    }

    #[test]
    fn credentials_are_taken_out_of_the_url() {
        let e: GspEndpoint =
            "https://ad%40min:s%3Acret@db.example/ds".parse().unwrap();
        assert_eq!(e.to_string(), "https://db.example/ds");
        assert!(!format!("{e:?}").contains("cret"));
        let t = GspTarget::new(e, None, GspDelivery::Buffered, None).unwrap();
        let req = t
            .request(
                "application/n-quads",
                None,
                body(futures::stream::empty()),
            )
            .unwrap();
        // "ad@min:s:cret"
        assert_eq!(
            req.headers()[hyper::header::AUTHORIZATION],
            "Basic YWRAbWluOnM6Y3JldA=="
        );
        assert_eq!(req.uri(), "https://db.example/ds");
    }

    #[test]
    fn both_credentials_is_an_error() {
        let e: GspEndpoint = "http://u:p@h/ds".parse().unwrap();
        let token = BearerToken::new("t").unwrap();
        assert!(
            GspTarget::new(e, None, GspDelivery::Buffered, Some(token))
                .is_err()
        );
    }

    #[test]
    fn graph_parameter() {
        let e: GspEndpoint = "http://h/ds?x=1".parse().unwrap();
        let g: GspGraph = "urn:g:1".parse().unwrap();
        let t = GspTarget::new(e, Some(g.clone()), GspDelivery::Buffered, None)
            .unwrap();
        let req = t
            .request(
                "application/n-triples",
                None,
                body(futures::stream::empty()),
            )
            .unwrap();
        assert_eq!(req.uri(), "http://h/ds?x=1&graph=urn%3Ag%3A1");
        let e: GspEndpoint = "http://h/ds?default".parse().unwrap();
        assert!(
            GspTarget::new(e, Some(g), GspDelivery::Buffered, None).is_err()
        );
    }

    #[tokio::test]
    async fn a_spool_is_handed_over_only_when_it_is_complete() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let file = AsyncFile::anonymous(std::env::temp_dir()).await.unwrap();
        let (mut spool, written) = Spool::new(file);
        spool.write_all(b"quads").await.unwrap();
        spool.flush().await.unwrap();
        drop(spool);
        let mut file = written.await.unwrap();
        file.seek(SeekFrom::Start(0)).await.unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "quads");

        let file = AsyncFile::anonymous(std::env::temp_dir()).await.unwrap();
        let (mut spool, written) = Spool::new(file);
        spool.write_all(b"lost").await.unwrap();
        drop(spool);
        assert!(
            written.await.is_err(),
            "unflushed output is not posted"
        );
    }
}
