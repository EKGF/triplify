//! Loading the output into an RDF store over the Graph Store Protocol,
//! against a minimal in-process HTTP server that records every request.

#![cfg(feature = "standalone")]

mod support;

use {
    bytes::Bytes,
    http_body_util::{BodyExt, Full},
    oxrdf::{Dataset, GraphNameRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::{
        net::SocketAddr,
        path::Path,
        sync::{Arc, Mutex},
    },
    support::vocab::{dcat, spdx},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        gsp::{BearerToken, GspDelivery, GspGraph, GspTarget, StoreRejected},
        writer::Output,
    },
};

/// One complete request the store received.
#[derive(Debug, Clone)]
struct Recorded {
    method:        hyper::Method,
    uri:           String,
    content_type:  Option<String>,
    authorization: Option<String>,
    body:          Bytes,
}

/// A store that answers every request with one status.
struct FakeStore {
    addr:     SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl FakeStore {
    async fn start(status: hyper::StatusCode) -> Self {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let log = Arc::clone(&log);
                let service = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let log = Arc::clone(&log);
                        async move {
                            let (parts, body) = req.into_parts();
                            let header = |name| {
                                parts.headers.get(name).map(
                                    |v: &hyper::header::HeaderValue| {
                                        v.to_str().unwrap().to_owned()
                                    },
                                )
                            };
                            // An aborted body is never recorded.
                            let body = body.collect().await?.to_bytes();
                            log.lock().unwrap().push(Recorded {
                                method: parts.method.clone(),
                                uri: parts.uri.to_string(),
                                content_type: header(
                                    hyper::header::CONTENT_TYPE,
                                ),
                                authorization: header(
                                    hyper::header::AUTHORIZATION,
                                ),
                                body,
                            });
                            Ok::<_, hyper::Error>(
                                hyper::Response::builder()
                                    .status(status)
                                    .body(Full::new(Bytes::from_static(
                                        b"store says boom",
                                    )))
                                    .unwrap(),
                            )
                        }
                    },
                );
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            hyper_util::rt::TokioIo::new(stream),
                            service,
                        ),
                );
            }
        });
        Self { addr, requests }
    }

    fn url(&self, userinfo: &str, path: &str) -> String {
        format!("http://{userinfo}{}{path}", self.addr)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

fn target(
    url: &str,
    graph: Option<&str>,
    delivery: GspDelivery,
    token: Option<&str>,
) -> GspTarget {
    GspTarget::new(
        url.parse().unwrap(),
        graph.map(|g| g.parse::<GspGraph>().unwrap()),
        delivery,
        token.map(|t| BearerToken::new(t).unwrap()),
    )
    .unwrap()
}

async fn csv(dir: &Path) {
    support::write(
        dir.join("people.csv"),
        "id,name\n1,Alice\n2,Bob\n",
    )
    .await;
}

async fn bad_source(dir: &Path) {
    support::write(dir.join("broken.parquet"), b"not parquet at all").await;
}

fn parse(body: &[u8], format: RdfFormat) -> Dataset {
    RdfParser::from_format(format)
        .for_slice(body)
        .map(Result::unwrap)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn quads_are_posted_to_the_dataset_endpoint_after_the_run() {
    let store = FakeStore::start(hyper::StatusCode::NO_CONTENT).await;
    let dir = tempfile::tempdir().unwrap();
    csv(dir.path()).await;
    let output = Output::to_store(
        target(
            &store.url("admin:s3cret@", "/store"),
            None,
            GspDelivery::Buffered,
            None,
        ),
        false,
    )
    .with_requested_checksum(None)
    .unwrap();
    let summary = Triplify::new(vec![dir.path().to_owned()], output)
        .run()
        .await
        .unwrap();
    assert_eq!((summary.sources, summary.failed), (1, 0));

    let requests = store.requests();
    assert_eq!(requests.len(), 1);
    let r = &requests[0];
    assert_eq!(r.method, hyper::Method::POST);
    assert_eq!(r.uri, "/store");
    assert_eq!(
        r.content_type.as_deref(),
        Some("application/n-quads")
    );
    // "admin:s3cret"
    assert_eq!(
        r.authorization.as_deref(),
        Some("Basic YWRtaW46czNjcmV0")
    );
    let data = parse(&r.body, RdfFormat::NQuads);
    assert_eq!(data.len() as u64, summary.quads);
    let graphs: std::collections::HashSet<_> =
        data.iter().map(|q| q.graph_name.to_string()).collect();
    // The source's graph and the run's provenance graph.
    assert_eq!(graphs.len(), 2, "{graphs:?}");
    assert!(
        !data
            .iter()
            .any(|q| q.graph_name == GraphNameRef::DefaultGraph)
    );
    // Described by its endpoint, without credentials; no file, no trailer.
    let endpoint = store.url("", "/store");
    let access: Vec<_> = data
        .iter()
        .filter(|q| q.predicate == dcat::ACCESS_URL)
        .collect();
    assert_eq!(access.len(), 1);
    assert_eq!(
        access[0].object.to_string(),
        format!("<{endpoint}>")
    );
    let distribution = access[0].subject;
    assert!(!data.iter().any(|q| {
        q.subject == distribution && q.predicate == spdx::CHECKSUM
    }));
    assert!(!String::from_utf8_lossy(&r.body).contains("s3cret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn streamed_triples_go_into_one_graph_with_a_bearer_token() {
    let store = FakeStore::start(hyper::StatusCode::OK).await;
    let dir = tempfile::tempdir().unwrap();
    csv(dir.path()).await;
    let output = Output::to_store(
        target(
            &store.url("", "/ds"),
            Some("urn:example:raw"),
            GspDelivery::Streamed,
            Some("t0ken"),
        ),
        false,
    );
    let summary = Triplify::new(vec![dir.path().to_owned()], output)
        .run()
        .await
        .unwrap();
    let requests = store.requests();
    assert_eq!(requests.len(), 1);
    let r = &requests[0];
    assert_eq!(r.uri, "/ds?graph=urn%3Aexample%3Araw");
    assert_eq!(
        r.content_type.as_deref(),
        Some("application/n-triples")
    );
    assert_eq!(r.authorization.as_deref(), Some("Bearer t0ken"));
    let data = parse(&r.body, RdfFormat::NTriples);
    assert!(!data.is_empty());
    assert_eq!(data.len() as u64, summary.quads);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_source_posts_nothing() {
    for delivery in [GspDelivery::Buffered, GspDelivery::Streamed] {
        let store = FakeStore::start(hyper::StatusCode::NO_CONTENT).await;
        let dir = tempfile::tempdir().unwrap();
        csv(dir.path()).await;
        bad_source(dir.path()).await;
        let output = Output::to_store(
            target(&store.url("", "/store"), None, delivery, None),
            false,
        );
        let summary = Triplify::new(vec![dir.path().to_owned()], output)
            .run()
            .await
            .unwrap();
        assert_eq!((summary.sources, summary.failed), (1, 1));
        assert!(store.requests().is_empty(), "{delivery:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_status_fails_the_run() {
    for delivery in [GspDelivery::Buffered, GspDelivery::Streamed] {
        let store =
            FakeStore::start(hyper::StatusCode::INTERNAL_SERVER_ERROR).await;
        let dir = tempfile::tempdir().unwrap();
        csv(dir.path()).await;
        let output = Output::to_store(
            target(&store.url("", "/store"), None, delivery, None),
            false,
        );
        let err = Triplify::new(vec![dir.path().to_owned()], output)
            .run()
            .await
            .unwrap_err();
        let rejected = err.downcast_ref::<StoreRejected>().unwrap();
        assert_eq!(
            rejected.status(),
            hyper::StatusCode::INTERNAL_SERVER_ERROR
        );
        let message = err.to_string();
        assert!(message.contains("500"), "{message}");
        assert!(message.contains("store says boom"), "{message}");
    }
}

#[test]
fn a_checksum_trailer_needs_a_file() {
    let store = || {
        Output::to_store(
            target(
                "http://127.0.0.1:1/store",
                None,
                GspDelivery::Buffered,
                None,
            ),
            false,
        )
    };
    assert!(
        store()
            .with_requested_checksum(Some(ChecksumMode::Trailer))
            .is_err()
    );
    assert!(
        store()
            .with_requested_checksum(Some(ChecksumMode::None))
            .is_ok()
    );
}
