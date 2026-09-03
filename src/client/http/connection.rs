// Licensed to the Apache Software Foundation (ASF) under one
// or more contributor license agreements.  See the NOTICE file
// distributed with this work for additional information
// regarding copyright ownership.  The ASF licenses this file
// to you under the Apache License, Version 2.0 (the
// "License"); you may not use this file except in compliance
// with the License.  You may obtain a copy of the License at
//
//   http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing,
// software distributed under the License is distributed on an
// "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
// KIND, either express or implied.  See the License for the
// specific language governing permissions and limitations
// under the License.

use crate::ClientOptions;
#[cfg(all(
    feature = "reqwest",
    any(
        not(all(target_arch = "wasm32", target_os = "unknown")),
        feature = "web"
    )
))]
use crate::client::HttpResponseBody;
use crate::client::builder::{HttpRequestBuilder, RequestBuilderError};
use crate::client::{HttpRequest, HttpResponse};
use async_trait::async_trait;
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use bytes::Bytes;
#[cfg(any(
    test,
    all(
        feature = "reqwest",
        feature = "web",
        target_arch = "wasm32",
        target_os = "unknown"
    )
))]
use futures_util::future::AbortHandle;
use http::{Method, Uri};
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use http_body::{Body, SizeHint};
#[cfg(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
use http_body_util::BodyExt;
use std::error::Error;
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use std::pin::Pin;
use std::sync::Arc;
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use std::task::{Context, Poll};
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use std::time::Duration;
#[cfg(all(
    feature = "reqwest",
    feature = "tokio",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
use tokio::runtime::Handle;

/// An HTTP protocol error
///
/// Clients should return this when an HTTP request fails to be completed, e.g. because
/// of a connection issue. This does **not** include HTTP requests that are return
/// non 2xx Status Codes, as these should instead be returned as an [`HttpResponse`]
/// with the appropriate status code set.
#[derive(Debug, thiserror::Error)]
#[error("HTTP error: {source}")]
pub struct HttpError {
    kind: HttpErrorKind,
    #[source]
    source: Box<dyn Error + Send + Sync>,
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
#[derive(Debug, thiserror::Error)]
#[error("browser HTTP request failed: {source}")]
struct BrowserFetchError {
    source: reqwest::Error,
}

#[derive(Debug, Copy, Clone, thiserror::Error)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
enum BrowserTimeoutError {
    #[error("browser request exceeded the overall request timeout")]
    Overall,
    #[error("browser request did not receive response headers before the connect timeout")]
    Connect,
    #[error("browser response body made no progress before the read timeout")]
    Read,
}

#[derive(Debug)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
struct BrowserReqwestClient {
    client: reqwest::Client,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn browser_timeout_millis(timeout: Duration) -> u32 {
    timeout.as_millis().min(i32::MAX as u128) as u32
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
fn browser_phase_timeout(
    started: web_time::Instant,
    overall: Option<Duration>,
    phase: Option<(Duration, BrowserTimeoutError)>,
) -> Option<(Duration, BrowserTimeoutError)> {
    let overall = overall.map(|timeout| {
        (
            timeout.saturating_sub(started.elapsed()),
            BrowserTimeoutError::Overall,
        )
    });
    match (overall, phase) {
        (Some(overall), Some(phase)) => Some(if overall.0 <= phase.0 { overall } else { phase }),
        (Some(timeout), None) | (None, Some(timeout)) => Some(timeout),
        (None, None) => None,
    }
}

#[derive(Debug)]
#[cfg(any(
    test,
    all(
        feature = "reqwest",
        feature = "web",
        target_arch = "wasm32",
        target_os = "unknown"
    )
))]
struct AbortOnDrop(AbortHandle);

#[cfg(any(
    test,
    all(
        feature = "reqwest",
        feature = "web",
        target_arch = "wasm32",
        target_os = "unknown"
    )
))]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
struct AbortOnDropBody<B> {
    body: B,
    _abort: AbortOnDrop,
}

#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
impl<B> Body for AbortOnDropBody<B>
where
    B: Body<Data = Bytes, Error = HttpError> + Unpin,
{
    type Data = Bytes;
    type Error = HttpError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.get_mut().body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[derive(Debug, thiserror::Error)]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
#[error("browser Fetch bridge closed before response headers arrived")]
struct BrowserBridgeClosed;

/// Identifies the kind of [`HttpError`]
///
/// This is used, among other things, to determine if a request can be retried
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HttpErrorKind {
    /// An error occurred whilst connecting to the remote
    ///
    /// Will be automatically retried
    Connect,
    /// An error occurred whilst making the request
    ///
    /// Will be automatically retried
    Request,
    /// Request timed out
    ///
    /// Will be automatically retried if the request is idempotent
    Timeout,
    /// The request was aborted
    ///
    /// Will be automatically retried if the request is idempotent
    Interrupted,
    /// An error occurred whilst decoding the response
    ///
    /// Will not be automatically retried
    Decode,
    /// An unknown error occurred
    ///
    /// Will not be automatically retried
    Unknown,
    /// The browser Fetch API rejected the request without exposing a specific cause
    ///
    /// Will not be automatically retried
    OpaqueTransport,
}

impl HttpError {
    /// Create a new [`HttpError`] with the optional status code
    pub fn new<E>(kind: HttpErrorKind, e: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        Self::new_boxed(kind, Box::new(e))
    }

    #[inline]
    /// Create a new [`HttpError`] with provided `source` error
    pub fn new_boxed(kind: HttpErrorKind, source: Box<dyn Error + Send + Sync>) -> Self {
        Self { kind, source }
    }

    #[cfg(feature = "reqwest")]
    pub(crate) fn reqwest(e: reqwest::Error) -> Self {
        #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
        {
            let kind = if e.is_timeout() {
                HttpErrorKind::Timeout
            } else {
                HttpErrorKind::OpaqueTransport
            };
            Self {
                kind,
                source: Box::new(BrowserFetchError {
                    source: e.without_url(),
                }),
            }
        }

        #[cfg(not(all(feature = "web", target_arch = "wasm32", target_os = "unknown")))]
        {
            #[cfg(not(target_arch = "wasm32"))]
            let is_connect = || e.is_connect();
            #[cfg(target_arch = "wasm32")]
            let is_connect = || false;

            let mut kind = if e.is_timeout() {
                HttpErrorKind::Timeout
            } else if is_connect() {
                HttpErrorKind::Connect
            } else if e.is_decode() {
                HttpErrorKind::Decode
            } else {
                HttpErrorKind::Unknown
            };

            // Reqwest error variants aren't great, attempt to refine them
            let mut source = e.source();
            while kind == HttpErrorKind::Unknown {
                if let Some(e) = source {
                    #[cfg(all(
                        feature = "hyper",
                        not(all(target_arch = "wasm32", target_os = "unknown"))
                    ))]
                    if let Some(e) = e.downcast_ref::<hyper::Error>() {
                        if e.is_closed() || e.is_incomplete_message() || e.is_body_write_aborted() {
                            kind = HttpErrorKind::Request;
                        } else if e.is_timeout() {
                            kind = HttpErrorKind::Timeout;
                        }
                    }
                    if let Some(e) = e.downcast_ref::<std::io::Error>() {
                        match e.kind() {
                            std::io::ErrorKind::TimedOut => kind = HttpErrorKind::Timeout,
                            std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::BrokenPipe
                            | std::io::ErrorKind::UnexpectedEof => {
                                kind = HttpErrorKind::Interrupted
                            }
                            _ => {}
                        }
                    }
                    source = e.source();
                } else {
                    break;
                }
            }
            Self {
                kind,
                // We strip URL as it will be included by RetryError if not sensitive
                source: Box::new(e.without_url()),
            }
        }
    }

    /// Returns the [`HttpErrorKind`]
    pub fn kind(&self) -> HttpErrorKind {
        self.kind
    }

    pub(crate) fn has_source<E>(&self) -> bool
    where
        E: Error + 'static,
    {
        self.source.downcast_ref::<E>().is_some()
    }
}

/// An asynchronous function from a [`HttpRequest`] to a [`HttpResponse`].
#[async_trait]
pub trait HttpService: std::fmt::Debug + Send + Sync + 'static {
    /// Perform [`HttpRequest`] returning [`HttpResponse`]
    async fn call(&self, req: HttpRequest) -> Result<HttpResponse, HttpError>;
}

/// An HTTP client
#[derive(Debug, Clone)]
pub struct HttpClient(Arc<dyn HttpService>);

impl HttpClient {
    /// Create a new [`HttpClient`] from an [`HttpService`]
    pub fn new(service: impl HttpService + 'static) -> Self {
        Self(Arc::new(service))
    }

    /// Performs [`HttpRequest`] using this client
    pub async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.0.call(request).await
    }

    #[allow(unused)]
    pub(crate) fn get<U>(&self, url: U) -> HttpRequestBuilder
    where
        U: TryInto<Uri>,
        U::Error: Into<RequestBuilderError>,
    {
        self.request(Method::GET, url)
    }

    #[allow(unused)]
    pub(crate) fn post<U>(&self, url: U) -> HttpRequestBuilder
    where
        U: TryInto<Uri>,
        U::Error: Into<RequestBuilderError>,
    {
        self.request(Method::POST, url)
    }

    #[allow(unused)]
    pub(crate) fn put<U>(&self, url: U) -> HttpRequestBuilder
    where
        U: TryInto<Uri>,
        U::Error: Into<RequestBuilderError>,
    {
        self.request(Method::PUT, url)
    }

    #[allow(unused)]
    pub(crate) fn delete<U>(&self, url: U) -> HttpRequestBuilder
    where
        U: TryInto<Uri>,
        U::Error: Into<RequestBuilderError>,
    {
        self.request(Method::DELETE, url)
    }

    pub(crate) fn request<U>(&self, method: Method, url: U) -> HttpRequestBuilder
    where
        U: TryInto<Uri>,
        U::Error: Into<RequestBuilderError>,
    {
        HttpRequestBuilder::new(self.clone())
            .uri(url)
            .method(method)
    }
}

#[async_trait]
#[cfg(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
impl HttpService for reqwest::Client {
    async fn call(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
        let (parts, body) = req.into_parts();

        let url = parts.uri.to_string().parse().unwrap();
        let mut req = reqwest::Request::new(parts.method, url);
        *req.headers_mut() = parts.headers;
        *req.body_mut() = Some(body.into_reqwest());

        let r = self.execute(req).await.map_err(HttpError::reqwest)?;
        let res: http::Response<reqwest::Body> = r.into();
        let (parts, body) = res.into_parts();

        let body = HttpResponseBody::new(body.map_err(HttpError::reqwest));
        Ok(HttpResponse::from_parts(parts, body))
    }
}

#[async_trait]
#[cfg(all(
    feature = "reqwest",
    feature = "web",
    target_arch = "wasm32",
    target_os = "unknown"
))]
impl HttpService for BrowserReqwestClient {
    async fn call(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
        use futures_channel::{mpsc, oneshot};
        use futures_util::future::{Abortable, Either, select};
        use futures_util::{SinkExt, StreamExt, TryStreamExt};
        use gloo_timers::future::TimeoutFuture;
        use http_body_util::{Empty, StreamBody};
        use wasm_bindgen_futures::spawn_local;

        let (parts, body) = req.into_parts();
        let url = parts.uri.to_string().parse().unwrap();
        let mut req = reqwest::Request::new(parts.method, url);
        *req.headers_mut() = parts.headers;
        *req.body_mut() = Some(body.into_reqwest());

        let (mut tx, rx) = mpsc::channel(1);
        let (tx_parts, rx_parts) = oneshot::channel();
        let (abort_handle, abort_registration) = AbortHandle::new_pair();
        let abort_guard = AbortOnDrop(abort_handle);
        let res_fut = self.client.execute(req);
        let request_started = web_time::Instant::now();
        let timeout = self.timeout;
        let connect_timeout = self.connect_timeout;
        let read_timeout = self.read_timeout;

        spawn_local(async move {
            let bridge = async move {
                let response = match browser_phase_timeout(
                    request_started,
                    timeout,
                    connect_timeout.map(|timeout| (timeout, BrowserTimeoutError::Connect)),
                ) {
                    Some((timeout, timeout_error)) => {
                        let request = Box::pin(res_fut);
                        let deadline =
                            Box::pin(TimeoutFuture::new(browser_timeout_millis(timeout)));
                        match select(request, deadline).await {
                            Either::Left((response, _)) => response.map_err(HttpError::reqwest),
                            Either::Right(((), _)) => {
                                Err(HttpError::new(HttpErrorKind::Timeout, timeout_error))
                            }
                        }
                    }
                    None => res_fut.await.map_err(HttpError::reqwest),
                };

                match response {
                    Err(err) => {
                        let _ = tx_parts.send(Err(err));
                        drop(tx);
                    }
                    Ok(res) => {
                        let (mut parts, _) = http::Response::new(Empty::<()>::new()).into_parts();
                        parts.headers = res.headers().clone();
                        parts.status = res.status();
                        if tx_parts.send(Ok(parts)).is_err() {
                            return;
                        }
                        let mut stream = res.bytes_stream().map_err(HttpError::reqwest);
                        loop {
                            let next = match browser_phase_timeout(
                                request_started,
                                timeout,
                                read_timeout.map(|timeout| (timeout, BrowserTimeoutError::Read)),
                            ) {
                                Some((timeout, timeout_error)) => {
                                    let chunk = Box::pin(stream.next());
                                    let deadline = Box::pin(TimeoutFuture::new(
                                        browser_timeout_millis(timeout),
                                    ));
                                    match select(chunk, deadline).await {
                                        Either::Left((chunk, _)) => chunk,
                                        Either::Right(((), _)) => {
                                            let _ = tx
                                                .send(Err(HttpError::new(
                                                    HttpErrorKind::Timeout,
                                                    timeout_error,
                                                )))
                                                .await;
                                            return;
                                        }
                                    }
                                }
                                None => stream.next().await,
                            };
                            let Some(chunk) = next else {
                                break;
                            };
                            if tx.send(chunk).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            };
            let _ = Abortable::new(bridge, abort_registration).await;
        });

        let parts = rx_parts
            .await
            .map_err(|_| HttpError::new(HttpErrorKind::OpaqueTransport, BrowserBridgeClosed))??;
        let safe_stream = rx.map(|chunk| {
            let frame = http_body::Frame::data(chunk?);
            Ok(frame)
        });
        let body = HttpResponseBody::new(AbortOnDropBody {
            body: StreamBody::new(safe_stream),
            _abort: abort_guard,
        });

        Ok(HttpResponse::from_parts(parts, body))
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use futures_util::future::{Abortable, pending};

    #[test]
    fn dropping_guard_aborts_owned_task() {
        let (handle, registration) = AbortHandle::new_pair();
        let guard = AbortOnDrop(handle);
        drop(guard);

        let result = futures_executor::block_on(Abortable::new(pending::<()>(), registration));
        assert!(result.is_err());
    }
}

/// A factory for [`HttpClient`]
pub trait HttpConnector: std::fmt::Debug + Send + Sync + 'static {
    /// Create a new [`HttpClient`] with the provided [`ClientOptions`]
    fn connect(&self, options: &ClientOptions) -> crate::Result<HttpClient>;
}

/// [`HttpConnector`] using [`reqwest::Client`]
#[derive(Debug, Default)]
#[allow(missing_copy_implementations)]
#[cfg(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "wasi")),
    any(
        not(all(target_arch = "wasm32", target_os = "unknown")),
        feature = "web"
    )
))]
pub struct ReqwestConnector {}

#[cfg(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "wasi")),
    any(
        not(all(target_arch = "wasm32", target_os = "unknown")),
        feature = "web"
    )
))]
impl HttpConnector for ReqwestConnector {
    fn connect(&self, options: &ClientOptions) -> crate::Result<HttpClient> {
        #[cfg(all(feature = "web", target_arch = "wasm32", target_os = "unknown"))]
        {
            let client = BrowserReqwestClient {
                client: options.client()?,
                timeout: options.timeout.as_ref().map(|x| x.get()).transpose()?,
                connect_timeout: options
                    .connect_timeout
                    .as_ref()
                    .map(|x| x.get())
                    .transpose()?,
                read_timeout: options.read_timeout.as_ref().map(|x| x.get()).transpose()?,
            };
            Ok(HttpClient::new(client))
        }

        #[cfg(not(all(feature = "web", target_arch = "wasm32", target_os = "unknown")))]
        {
            let client = options.client()?;
            Ok(HttpClient::new(client))
        }
    }
}

/// [`reqwest::Client`] connector that performs all I/O on the provided tokio
/// [`Runtime`] (thread pool).
///
/// This adapter is most useful when you wish to segregate I/O from CPU bound
/// work that may be happening on the [`Runtime`].
///
/// [`Runtime`]: tokio::runtime::Runtime
///
/// # Example: Spawning requests on separate runtime
///
/// ```
/// # use std::sync::Arc;
/// # use tokio::runtime::Runtime;
/// # use object_store::azure::MicrosoftAzureBuilder;
/// # use object_store::client::SpawnedReqwestConnector;
/// # use object_store::ObjectStore;
/// # fn get_io_runtime() -> Runtime {
/// #   tokio::runtime::Builder::new_current_thread().build().unwrap()
/// # }
/// # fn main() -> Result<(), object_store::Error> {
/// // create a tokio runtime for I/O.
/// let io_runtime: Runtime = get_io_runtime();
/// // configure a store using the runtime.
/// let handle = io_runtime.handle().clone(); // get a handle to the same runtime
/// let store: Arc<dyn ObjectStore> = Arc::new(
///   MicrosoftAzureBuilder::new()
///     .with_http_connector(SpawnedReqwestConnector::new(handle))
///     .with_container_name("my_container")
///     .with_account("my_account")
///     .build()?
///  );
/// // any requests made using store will be spawned on the io_runtime
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[allow(missing_copy_implementations)]
#[cfg(all(
    feature = "reqwest",
    feature = "tokio",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
pub struct SpawnedReqwestConnector {
    runtime: Handle,
}

#[cfg(all(
    feature = "reqwest",
    feature = "tokio",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
impl SpawnedReqwestConnector {
    /// Create a new [`SpawnedReqwestConnector`] with the provided [`Handle`] to
    /// a tokio [`Runtime`]
    ///
    /// [`Runtime`]: tokio::runtime::Runtime
    pub fn new(runtime: Handle) -> Self {
        Self { runtime }
    }
}

#[cfg(all(
    feature = "reqwest",
    feature = "tokio",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
impl HttpConnector for SpawnedReqwestConnector {
    fn connect(&self, options: &ClientOptions) -> crate::Result<HttpClient> {
        let spawn_service = super::SpawnService::new(options.client()?, self.runtime.clone());
        Ok(HttpClient::new(spawn_service))
    }
}

#[cfg(not(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "wasi")),
    any(
        not(all(target_arch = "wasm32", target_os = "unknown")),
        feature = "web"
    )
)))]
pub(crate) fn http_connector(
    custom: Option<Arc<dyn HttpConnector>>,
) -> crate::Result<Arc<dyn HttpConnector>> {
    match custom {
        Some(x) => Ok(x),
        None => Err(crate::Error::NotSupported {
            source: "this HTTP profile must provide an HttpConnector or enable the built-in reqwest host capability"
                .to_string()
                .into(),
        }),
    }
}

#[cfg(all(
    feature = "reqwest",
    not(all(target_arch = "wasm32", target_os = "wasi")),
    any(
        not(all(target_arch = "wasm32", target_os = "unknown")),
        feature = "web"
    )
))]
pub(crate) fn http_connector(
    custom: Option<Arc<dyn HttpConnector>>,
) -> crate::Result<Arc<dyn HttpConnector>> {
    match custom {
        Some(x) => Ok(x),
        None => Ok(Arc::new(ReqwestConnector {})),
    }
}
